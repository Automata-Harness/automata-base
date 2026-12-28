"""Stopping a cell: a signal into the interpreter, and the rule behind it.

An interrupt is a frame, not a signal, and the host writes it from another thread
while a cell runs (``crates/automata-kernel/PROTOCOL.md``). So the runtime has a
reader thread that owns standard input, and that thread does one thing this
module provides: it asks the *main* thread - the thread executing the cell - to
stop.

# Why a signal and not a trace hook

A trace hook sees line events, so it can raise inside a Python loop. It cannot
see anything at all inside a blocking C call: a cell that is in ``time.sleep(60)``
or blocked on a read runs no bytecode, and a hook that is never called cannot
stop it. ``signal.pthread_kill`` targets the main thread directly, the handler
runs at the next opportunity, and a blocking syscall is interrupted rather than
waited out. One mechanism, and it covers both cases.

# Why one signal is not enough

A signal is not a delivery, it is a request to run the handler at the main
thread's next bytecode boundary, and the handler's ``raise`` lands wherever that
boundary is. Some of those places swallow an exception rather than propagate it:
CPython finalises a temporary object with ``__del__``-style unraisable handling,
prints ``Exception ignored while finalizing file ... carrying CellInterrupted``,
and drops it. A cell whose first line is ``open(path, 'w').write('x')`` builds
exactly such a temporary, and an interrupt that arrives while that file object is
being finalised is eaten. The cell then runs to completion, and the host waits
for a `done` frame that never comes.

So the reader does not trust one signal. :meth:`Interrupts.request` re-signals
for as long as the cell's window is open, which is a fact it observes under the
lock rather than a delay it hopes is long enough: the loop wakes on the condition
:meth:`Interrupts.end` notifies, so the happy path costs one signal and a
microsecond, and only a swallowed attempt costs the retry interval. The bound is
:data:`DELIVERY_TIMEOUT`, not an attempt count, because the interval is the part
that may be tuned.

# The three rules an interrupt obeys

* **A cell in flight is stopped.** The reader sets the flag and signals the main
  thread; the handler raises :class:`CellInterrupted`; the cell's frame is
  unwound and the runtime answers `status: interrupted`.
* **An interrupt with no cell in flight applies to the next cell.** The request
  is held and the next `execute` is answered before it runs a line. A caller that
  cancels a cell it has just asked for means to cancel that cell, and the host
  cannot order its own two writes against the runtime's read of them; a runtime
  that dropped the frame would make cancellation a race.
* **An interrupt that names a cell applies to that cell.** `interrupt` carries an
  optional `id`; when it is present and names a cell that is not the one running,
  the request is held for *that* cell and the running one is left alone. The
  unnamed form is the "whatever is running" spelling and matches any cell.

The handler refuses to raise outside a cell. Without that guard a signal that
landed while the runtime was writing a frame would unwind *the writer* and leave
a half-written line on the wire, which is the one failure the framing rules exist
to prevent. The window is explicit: :meth:`Interrupts.begin` opens it and
:meth:`Interrupts.end` closes it, and a cell cancelled before it started never
opens it at all.

# The setup between `begin` and the cell is masked

The window has to cover the cell and nothing else. Between :meth:`Interrupts.begin`
and the cell's first line the runtime installs the cell's own descriptors
(:class:`automata_runtime.namespace.Redirect`), and a raise in that stretch is not a
cancellation: a ``with`` does not call ``__exit__`` when ``__enter__`` raises, so
fd 1 would stay on the cell's file, the saved pair would stay open, and every
later cell would save and restore the stale descriptor - three descriptors per
cancelled cell, monotonic, which is an ``EMFILE`` path for a long-lived daemon.

So :class:`MaskedInterrupts` blocks :data:`INTERRUPT_SIGNAL` on the calling thread
across that setup. ``pthread_sigmask`` is per-thread and the interrupt is
delivered to the thread executing the cell, so the mask covers the only thread
that can raise. A signal that arrives while it is held stays pending and is
delivered the moment the mask is lifted, inside the guard that restores the
descriptors: a cancellation sent in that window is not swallowed, it is one
moment late and in a place it can be raised.

The masked stretch is syscalls rather than work - a flush of two streams the
previous cell's restore already drained, two ``dup`` calls, two ``open`` calls and
two ``dup2`` calls - so nothing in it waits on the host and the delay is bounded by
the kernel rather than by a policy here.
"""

from __future__ import annotations

import signal
import threading
import time
from contextlib import suppress

#: The signal used to reach the main thread. `SIGUSR1` because it is the
#: conventional "wake up" signal on Linux and nothing else in a kernel claims it.
INTERRUPT_SIGNAL = signal.SIGUSR1

#: The most requests that may be held for cells that have not run yet.
#:
#: A held request is a frame the host wrote; a host that wrote thousands would be
#: a bug, but a runtime must not be the place where that becomes unbounded
#: memory. Past the cap the oldest is dropped, which is the one a caller has
#: waited longest for and least likely still wants.
MAX_HELD = 64

#: How long one request keeps re-signalling a cell that is still in flight.
#:
#: A cell that is blocked in a syscall answers a signal at the next bytecode
#: boundary, and the handler runs there. One attempt is usually enough; the
#: deadline exists because an attempt can be swallowed (see the module docstring)
#: and a runtime that gave up would leave the host waiting for a frame forever.
#:
#: This bounds the runtime's patience, not the host's, and it assumes the host's
#: cell deadline is the longer of the two: the supervisor's default is ten
#: minutes (`DEFAULT_CELL_TIMEOUT`) and the caller supplies the value, so the
#: runtime stops re-signalling long before the host stops waiting. If a caller
#: passes a cell deadline shorter than this, that deadline expires first and the
#: supervisor does not report a slow cell: it tears the kernel down
#: (`kill_and_reap` signals the process group) and returns a typed `Deadline`,
#: and the namespace and every binding in it go with the process.
DELIVERY_TIMEOUT = 2.0

#: The longest the reader waits between two attempts.
#:
#: This is not a delay on the happy path: the reader blocks on the condition
#: that `end` notifies, so a delivered signal wakes it immediately. It bounds
#: only how long a swallowed attempt costs before the next one.
DELIVERY_INTERVAL = 0.02


class CellInterrupted(BaseException):
    """Raised in a cell's frame when the host cancels it.

    A ``BaseException`` rather than an ``Exception``, for the same reason
    ``KeyboardInterrupt`` is one: a cell's ``except Exception`` must not be able
    to swallow its own cancellation.
    """

    def __init__(self, message: str = "interrupted by the host") -> None:
        """Carry the one message the handler raises, so the raise sites do not."""
        super().__init__(message)


class MaskedInterrupts:
    """The interrupt signal, blocked on the calling thread for one block.

    Used around the setup that has to complete before a cell can be cancelled
    safely: :meth:`Interrupts.begin` and the redirect's own ``__enter__``. See the
    module docstring for why that stretch is a leak rather than a cancellation.

    A signal that arrives while the block is held is not dropped and not queued
    here: it stays pending in the kernel, and the ``SIG_SETMASK`` below delivers
    it. That delivery happens *inside* this ``__exit__``, so the raise lands at
    the end of the ``with`` statement - after the setup has completed and inside
    whatever guard the caller wrapped around it. The mask is restored before the
    handler runs, which is why a cancellation in the window still lands and a
    second one is not silently held.

    Not a wait: there is no interval and no retry, and the block ends when the
    ``with`` does.
    """

    def __init__(self) -> None:
        """Start with no mask saved; :meth:`__enter__` records the previous one."""
        # `pthread_sigmask` reports the mask as `set[_SIGNUM]`, where a signum
        # is an int or the enum; keeping both spellings accepts what it returns
        # and what `SIG_SETMASK` takes back.
        self._previous: set[int | signal.Signals] | None = None

    def __enter__(self) -> None:
        """Block :data:`INTERRUPT_SIGNAL` on this thread, remembering what was blocked."""
        self._previous = signal.pthread_sigmask(signal.SIG_BLOCK, {INTERRUPT_SIGNAL})

    def __exit__(self, *_exc: object) -> None:
        """Restore the mask, which delivers a signal that arrived meanwhile."""
        previous, self._previous = self._previous, None
        if previous is not None:
            # The kernel applies this mask before it delivers a pending signal,
            # so a cancellation raised from here leaves the thread unblocked
            # rather than masked for the rest of the process's life.
            signal.pthread_sigmask(signal.SIG_SETMASK, previous)


class Interrupts:
    """The cancellation state shared by the reader thread and the cell."""

    def __init__(self) -> None:
        """Start idle: no cell in flight, nothing held, and no handler installed."""
        # Reentrant: the handler runs on the main thread, so a signal that lands
        # while the main thread is inside `begin` or `end` re-enters the lock
        # rather than deadlocking on itself.
        self._lock = threading.RLock()
        self._cond = threading.Condition(self._lock)
        self._running: str | None = None
        self._held: list[str | None] = []
        self._main_thread = threading.main_thread().ident
        self._armed = False

    def arm(self) -> None:
        """Install the handler. Called once, on the main thread, at startup."""
        signal.signal(INTERRUPT_SIGNAL, self._handle)
        self._armed = True

    def request(self, cell: str | None = None) -> bool:
        """Ask for a stop, from any thread, and keep asking until it lands.

        Returns whether a cell was in flight and therefore signalled. A request
        for a cell that is not running is held rather than dropped, and a request
        that arrives between two cells is held for the next one.

        A signalled request is delivered by :meth:`_deliver`, which re-signals
        while that cell's window stays open. The caller is the reader thread, so
        this blocks - and because that is the same thread that reads `return` and
        `shutdown`, either of those written while a delivery is in progress waits
        behind it, for at most :data:`DELIVERY_TIMEOUT`. A delivery that cannot
        land gives up at that deadline rather than waiting forever; the cell then
        runs on and answers normally, unless the host's own cell deadline passes
        first, in which case the kernel is killed and the namespace lost. A
        request that gives up is dropped rather than held: the cell it was
        written for is still the one running, and holding it would cancel the
        cell after it.
        """
        with self._lock:
            running = self._running
            if running is not None and (cell is None or cell == running):
                target = running
            else:
                target = None
                self._hold(cell)
        if target is None:
            return False
        self._deliver(target)
        return True

    def begin(self, cell: str) -> bool:
        """Open the in-flight window for ``cell``, or say it is already cancelled.

        ``True`` means a held request matched this cell, so the caller must answer
        it without running a line. In that case the window is never opened: a
        signal that arrived meanwhile must not unwind the frame that reports the
        cancellation.

        Called inside :class:`MaskedInterrupts`, because a raise between the store
        below and the cell's first line has nowhere to be raised from safely: the
        caller's ``with`` has not installed the cell's descriptors yet. A
        cancellation that arrives while the mask is held is delivered at the end
        of the setup, when the window is open and the descriptors are in place.
        """
        with self._lock:
            if self._take_held(cell):
                return True
            self._running = cell
            return False

    def end(self) -> None:
        """Close the in-flight window.

        Called on the main thread once the cell has stopped, from a `finally`. A
        cancellation can arrive in the handful of instructions between the cell's
        last bytecode and the store below; the handler still sees an open window
        and raises into this frame. That cancellation is the verdict the frame
        already carries, so it is absorbed here rather than allowed to unwind the
        frame loop - the one failure the framing rules exist to prevent. The
        store is the first statement, so the retry is bounded at one: a handler
        entered after it finds no cell to stop and does not raise.
        """
        while True:
            try:
                with self._cond:
                    self._running = None
                    self._cond.notify_all()
            except CellInterrupted:
                continue
            else:
                return

    def _hold(self, cell: str | None) -> None:
        self._held.append(cell)
        if len(self._held) > MAX_HELD:
            del self._held[0]

    def _take_held(self, cell: str) -> bool:
        """Consume a held request that applies to ``cell``, if there is one."""
        for index, held in enumerate(self._held):
            if held is None or held == cell:
                del self._held[index]
                return True
        return False

    def _deliver(self, cell: str) -> None:
        """Signal ``cell`` until its window closes, or the deadline passes.

        The condition is the cell's own window: :meth:`end` notifies it, so a
        signal that landed wakes this loop instead of leaving it to wait out the
        interval. A swallowed attempt changes nothing observable - the window is
        still open - which is exactly the case the retry exists for.
        """
        deadline = time.monotonic() + DELIVERY_TIMEOUT
        while True:
            self._signal()
            with self._cond:
                if self._running != cell:
                    return
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return
                self._cond.wait(min(remaining, DELIVERY_INTERVAL))

    def _signal(self) -> None:
        if not self._armed or self._main_thread is None:
            return
        with suppress(ValueError, OSError):
            # A main thread that has already gone is not an error worth raising
            # from a reader thread; the process is leaving anyway.
            signal.pthread_kill(self._main_thread, INTERRUPT_SIGNAL)

    def _handle(self, _signum: int, _frame: object) -> None:
        with self._lock:
            in_flight = self._running is not None
        if in_flight:
            raise CellInterrupted
