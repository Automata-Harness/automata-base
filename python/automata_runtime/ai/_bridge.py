"""The Python half of the bridge: one frame out, one frame back, one route.

A capability call is a round trip that happens *inside* a cell. The cell blocks,
the runtime writes a ``call`` event, the host runs the capability through
``CapabilityRegistry::invoke``, and the answer comes back as a ``return`` request
on the same stream. This module is that round trip and nothing else.

# One route, and it is this function

Every capability a cell can reach goes through :func:`call`. The generated stubs
call it, the dynamic namespace fallback calls it, and nothing else in the
``automata_runtime.ai`` package writes a frame. A stub that computed something locally
would be a capability that skipped the registry's two-run determinism proof, so
the Python suite parses every module of this package and refuses a function whose
body is not exactly one :func:`call`.

# Three details that are load-bearing

* **The call id is the correlation id.** ``call-<n>`` names the frame and the
  refusal's ``correlation_id``. A refusal carries no artifact handle: where a
  wider ``ErrorReport`` wrote the full detail to a file, it names it in its
  ``artifact`` field, and the rendered text names the path. One identifier for
  one call, so a log line and a refusal agree.
* **A cell that stops waiting says so.** An interrupt reaches this thread as an
  exception, so the ``except`` below tells the host the call is abandoned before
  the cell's ``done`` frame is written. The host counts it; an answer nobody read
  is a fact about the run, not a fault in it.
* **The wait has no timeout.** A capability is bounded by the cell's deadline,
  which the host enforces by tearing the kernel down. A second bound here would
  be a policy in the wrong process, and it would report a slow capability as a
  dead one.
"""

from __future__ import annotations

import contextlib
import queue
import threading
from typing import NoReturn, TypeVar, cast, override

from automata_runtime import wire
from automata_runtime.ai._errors import CapabilityError

#: The result a caller's annotation says the capability returns. The host is the
#: authority on the value (the schema and the return frame are the contract), so
#: the bridge casts at the one door rather than every stub restating the check.
_Result = TypeVar("_Result")

#: What a waiter receives when the stream closed before an answer arrived.
_CLOSED = None


class _Job:
    """A deferred capability call: one id, and one way to collect its value.

    The object a cell gets when it passes ``background=True``. Ending the cell
    leaves the job registered on the host; a later cell calls :meth:`wait`,
    which writes one ``wait`` frame and blocks on the socket exactly as a
    synchronous call does. There is no poll loop, and no thread is started in
    Python: the bridge and the host own the wait.

    The class is private: a cell receives an instance and does not construct one.
    A job names live host state, so a snapshot cannot carry it; ``__reduce__``
    refuses rather than making a handle that points at nothing in the next
    interpreter.
    """

    __slots__ = ("_call",)

    def __init__(self, call: str) -> None:
        """Remember the call id the host registered."""
        self._call = call

    @property
    def id(self) -> str:
        """The host's call id, ``call-<n>``."""
        return self._call

    def wait(self) -> object:
        """Wait for the job's value, or raise the typed refusal it produced."""
        return _WIRE.wait(self._call)

    @override
    def __repr__(self) -> str:
        """Name the handle without pretending it holds the value."""
        return f"<job {self._call}>"

    @override
    def __reduce__(self) -> NoReturn:
        """Refuse to snapshot a handle to a live host job."""
        message = "a job handle is not a snapshot binding; it names live host state"
        raise TypeError(message)


class _Wire:
    """The frame stream, from the bridge's side."""

    def __init__(self) -> None:
        self._write_fd: int | None = None
        self._lock = threading.Lock()
        self._waiting: dict[str, queue.Queue[dict[str, object] | None]] = {}
        self._calls = 0
        self._cell: str | None = None

    # ------------------------------------------------------------ lifecycle

    def attach(self, write_fd: int) -> None:
        """Take the descriptor frames are written to.

        The runtime duplicates fd 1 before a cell can redirect it, so the bridge
        writes to the same descriptor every other frame goes to.
        """
        self._write_fd = write_fd

    def begin_cell(self, cell: str) -> None:
        """Name the cell a call belongs to, before it runs."""
        self._cell = cell

    def end_cell(self) -> None:
        """Forget the cell: the next call outside one is a wiring bug."""
        self._cell = None

    def current_cell(self) -> str | None:
        """Return the cell that is running, or ``None`` between cells.

        Read by :mod:`automata_runtime.ui` rather than tracked a second time: the
        runtime has one notion of "the cell in flight" and two copies of it
        would be two things to forget to update.
        """
        return self._cell

    def close(self) -> None:
        """Fail every waiter: the stream is gone, so no answer is coming."""
        with self._lock:
            waiting = self._waiting
            self._waiting = {}
        for answer in waiting.values():
            answer.put(_CLOSED)

    # ---------------------------------------------------------------- calls

    def call(
        self, capability: str, arguments: dict[str, object], *, background: bool = False
    ) -> object:
        """Ask the host for one capability and return its value, or raise.

        ``background`` asks for a job: the host registers the call under the id
        it would have answered, returns ``{"job": id}`` immediately, and hands
        back a :class:`_Job` the cell may keep across the cell boundary. The
        capability's descriptor is what decides whether the class permits it.
        """
        if self._write_fd is None:
            raise CapabilityError(
                code="internal.unexpected",
                message="the runtime has no frame stream to call a capability on",
                details={"capability": capability},
            )
        cell = self._cell
        if cell is None:
            raise CapabilityError(
                code="internal.unexpected",
                message=f"`{capability}` was called outside a cell",
                details={"capability": capability},
            )
        with self._lock:
            self._calls += 1
            call_id = f"call-{self._calls}"
            answer: queue.Queue[dict[str, object] | None] = queue.Queue()
            self._waiting[call_id] = answer
        frame_out: dict[str, object] = {
            "event": "call",
            "id": cell,
            "call": call_id,
            "capability": capability,
            "arguments": arguments,
        }
        if background:
            frame_out["background"] = True
        frame = self._request(frame_out, answer, call_id)
        return self._answer(frame, capability, call_id, background=background)

    def _request(
        self,
        frame_out: dict[str, object],
        answer: queue.Queue[dict[str, object] | None],
        call_id: str,
    ) -> dict[str, object] | None:
        """Write one call frame and block for its answer, abandoning on unwind."""
        write_fd = self._write_fd
        if write_fd is None:
            raise CapabilityError(
                code="internal.unexpected",
                message="the runtime has no frame stream to call a capability on",
                details={"call": call_id},
            )
        started = False

        def mark_started() -> None:
            nonlocal started
            started = True

        try:
            wire.write_frame(write_fd, frame_out, on_write=mark_started)
            # In the same guard as the write: a cancellation delivered between
            # the complete frame and this line must still abandon, and the
            # `started` flag is what tells it from one delivered in the walk.
            return answer.get()
        except wire.FramingError:
            # The writer refused the frame before it touched the stream: the
            # host never saw a call, and an `abandon` for one it never answered
            # is itself refused. The refusal is the cell's error.
            self._forget(call_id)
            raise
        except BaseException:
            # The walk and the encoder run before the first byte, so an
            # exception there - a cancellation included - leaves nothing on the
            # wire and needs no `abandon`. `on_write` fires only when the
            # complete frame is out, so once it has the host may parse a call
            # and is told before the exception continues. A partial write fires
            # nothing and abandons nothing; a closed stream makes the `abandon`
            # a no-op. This runs before the cell's `done` frame, which the same
            # thread writes.
            self._forget(call_id)
            if started:
                self._abandon(call_id)
            raise

    def _answer(
        self,
        frame: dict[str, object] | None,
        capability: str,
        call_id: str,
        *,
        background: bool,
    ) -> object:
        """Return the value, the job, or the typed refusal a `return` carried."""
        if frame is _CLOSED:
            raise CapabilityError(
                code="kernel.crashed",
                message="the kernel closed the frame stream before answering",
                details={"capability": capability},
                correlation_id=call_id,
            )
        if frame.get("status") != "ok":
            raise CapabilityError.from_frame(frame.get("error"), call_id)
        result = frame.get("result")
        if not background:
            return result
        job = result.get("job") if isinstance(result, dict) else None
        if not isinstance(job, str):
            raise CapabilityError(
                code="internal.unexpected",
                message="the host accepted a deferred call but named no job",
                details={"capability": capability},
                correlation_id=call_id,
            )
        return _Job(job)

    def wait(self, job: str) -> object:
        """Write one ``wait`` frame and block until the job's answer arrives.

        The wait has no timeout of its own: the host bounds it with the cell's
        deadline, which is the same rule a synchronous call follows. An
        interrupt that lands while the cell is waiting unwinds the cell; the
        late `return` is dropped by :meth:`deliver`, and no `abandon` is sent
        because the host has not answered the wait yet. A wait that gave up does
        not cancel the job; stopping it from the wait is ``R2.26d``'s hook.
        """
        if self._write_fd is None:
            raise CapabilityError(
                code="internal.unexpected",
                message="the runtime has no frame stream to wait on",
                details={"job": job},
            )
        if self._cell is None:
            raise CapabilityError(
                code="internal.unexpected",
                message=f"`{job}` was waited for outside a cell",
                details={"job": job},
            )
        with self._lock:
            if job in self._waiting:
                raise CapabilityError(
                    code="internal.unexpected",
                    message=f"`{job}` is already being waited for",
                    details={"job": job},
                )
            answer: queue.Queue[dict[str, object] | None] = queue.Queue()
            self._waiting[job] = answer
        try:
            wire.write_frame(self._write_fd, {"event": "wait", "call": job})
            frame = answer.get()
        except wire.FramingError:
            self._forget(job)
            raise
        except BaseException:
            self._forget(job)
            raise
        if frame is _CLOSED:
            raise CapabilityError(
                code="kernel.crashed",
                message="the kernel closed the frame stream before the job settled",
                details={"job": job},
                correlation_id=job,
            )
        if frame.get("status") == "ok":
            return frame.get("result")
        raise CapabilityError.from_frame(frame.get("error"), job)

    def deliver(self, frame: dict[str, object]) -> bool:
        """Hand one `return` frame to the call waiting for it.

        Called from the reader thread. A frame for a call nobody is waiting for is
        dropped and reported: the cell was interrupted after the host had already
        started the handler, which is a race the runtime cannot lose by raising.
        """
        call_id = frame.get("call")
        if not isinstance(call_id, str):
            return False
        with self._lock:
            answer = self._waiting.pop(call_id, None)
        if answer is None:
            return False
        answer.put(frame)
        return True

    # ------------------------------------------------------------ internals

    def _forget(self, call_id: str) -> None:
        with self._lock:
            self._waiting.pop(call_id, None)

    def _abandon(self, call_id: str) -> None:
        if self._write_fd is None:
            return
        # The host is gone, so there is nobody left to tell, and the cell is
        # already unwinding: raising here would replace its exception with this
        # one.
        with contextlib.suppress(OSError, wire.WireClosedError, wire.FramingError):
            wire.write_frame(self._write_fd, {"event": "abandon", "call": call_id})


#: The interpreter's bridge. One per process, because a process is one kernel.
_WIRE = _Wire()


def attach(write_fd: int) -> None:
    """Point the bridge at the frame stream."""
    _WIRE.attach(write_fd)


def begin_cell(cell: str) -> None:
    """Name the cell that is about to run."""
    _WIRE.begin_cell(cell)


def end_cell() -> None:
    """Forget the cell that just finished."""
    _WIRE.end_cell()


def current_cell() -> str | None:
    """Return the cell that is running, or ``None`` between cells."""
    return _WIRE.current_cell()


def close() -> None:
    """Fail every pending call: the stream is closing."""
    _WIRE.close()


def deliver(frame: dict[str, object]) -> bool:
    """Deliver a `return` frame to the call waiting for it."""
    return _WIRE.deliver(frame)


def call(
    capability: str,
    arguments: dict[str, object] | None = None,
    *,
    background: bool = False,
) -> _Result:
    """Call one capability, and return its value.

    ``background`` asks for a job: the return is a handle whose ``wait()``
    collects the value in a later cell. The result type is the caller's: every
    generated stub declares what its capability returns, and the host's schema
    is what makes the declaration true. A deferred call's result is the
    :class:`_Job` handle, and the stub's annotation keeps the foreground value;
    the two are distinct at the one door and the cast is what says so.

    Raises:
        CapabilityError: the host refused, with the code that says why.

    """
    return cast(
        "_Result",
        _WIRE.call(
            capability,
            {} if arguments is None else arguments,
            background=background,
        ),
    )
