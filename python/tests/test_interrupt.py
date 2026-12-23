"""The interrupt machinery as a unit: the deadline, the retry, the fd restore.

The process-level properties live in `test_runtime.py`; these tests reach into
`automata_runtime.interrupt` and `automata_runtime.namespace` directly because what they
assert is a bounded wait and a retried operation, not a frame crossing a pipe.
Each one injects the condition it is about - a swallowed signal, a cancellation
landing in a store or in a restore - so a future edit that drops a retry is red
here rather than one-in-ten on a loaded machine.

Two of them are process-level and are here anyway: the descriptor count after a
storm of cancels, and a cancellation sent while the setup is masked. Both are
R2.2b's evidence, and both are properties of the setup path this module is about,
so they belong beside the assertions about that path rather than a file away.
"""

from __future__ import annotations

import json
import os
import signal
import threading
import time
from pathlib import Path

import pytest
from automata_runtime import bash as bash_module
from automata_runtime import interrupt as interrupt_module
from automata_runtime.interrupt import INTERRUPT_SIGNAL, CellInterrupted, Interrupts
from automata_runtime.namespace import Redirect
from automata_runtime.runtime import Runtime
from driver import FRAME_TIMEOUT, RuntimeProcess


def test_delivery_gives_up_at_the_deadline_with_the_window_still_open(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A cell that swallows every signal costs the deadline, then the loop stops.

    `_signal` is stubbed to a no-op, which is the worst case a cell that catches
    `CellInterrupted` in a loop produces: no attempt can land. The loop must
    return at `DELIVERY_TIMEOUT` - not spin forever - and it must leave the
    window open, because the cell it was written for is still running.
    """
    monkeypatch.setattr(interrupt_module, "DELIVERY_TIMEOUT", 0.05)
    monkeypatch.setattr(interrupt_module, "DELIVERY_INTERVAL", 0.005)
    interrupts = Interrupts()
    attempts: list[int] = []
    monkeypatch.setattr(interrupts, "_signal", lambda: attempts.append(1))
    assert interrupts.begin("cell-1") is False

    started = time.monotonic()
    returned = threading.Event()

    def deliver() -> None:
        interrupts._deliver("cell-1")
        returned.set()

    threading.Thread(target=deliver, daemon=True).start()
    assert returned.wait(timeout=FRAME_TIMEOUT), (
        "_deliver did not give up at the deadline"
    )
    elapsed = time.monotonic() - started
    assert interrupts._running == "cell-1", (
        "the window closed although the cell still runs"
    )
    assert elapsed >= interrupt_module.DELIVERY_TIMEOUT * 0.9
    assert len(attempts) >= 2, f"the loop signalled {len(attempts)} time(s)"
    interrupts.end()


def test_end_absorbs_a_cancellation_and_closes_the_window(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A cancellation that lands in `end` is the verdict the frame carries.

    The store happens first, so a handler entered after it finds no cell and does
    not raise; one entered before it raises into this frame. That raise must not
    unwind the frame loop, so `end` retries and the window still closes.
    """
    interrupts = Interrupts()
    assert interrupts.begin("cell-1") is False
    notify_all = interrupts._cond.notify_all
    attempts: list[int] = []

    def notify_then_cancel() -> None:
        attempts.append(1)
        if len(attempts) == 1:
            raise CellInterrupted("interrupted by the host")
        notify_all()

    monkeypatch.setattr(interrupts._cond, "notify_all", notify_then_cancel)
    interrupts.end()
    assert interrupts._running is None, "the window stayed open after end"
    assert len(attempts) == 2, f"end did not retry: {len(attempts)} attempt(s)"


@pytest.mark.parametrize("interrupt_at", [1, 2])
def test_the_fd_restore_survives_a_cancellation(
    monkeypatch: pytest.MonkeyPatch,
    runtime_root: Path,
    interrupt_at: int,
) -> None:
    """A signal landing between the two `dup2` calls must not abort the restore.

    This is the reproduction: the cell's interrupt window is still open while
    `Redirect.__exit__` runs, so the handler can raise between the two `dup2`
    calls. An aborted restore leaves fd 1 on the cell's file and leaks the saved
    descriptors, which compounds per interrupted cell. The restore is retried,
    so both descriptors come back.
    """
    stdout_path = runtime_root / "stdout.txt"
    stderr_path = runtime_root / "stderr.txt"
    stdout_path.write_bytes(b"")
    stderr_path.write_bytes(b"")

    before = (
        Path("/proc/self/fd/1").readlink(),
        Path("/proc/self/fd/2").readlink(),
    )

    redirect = Redirect(str(stdout_path), str(stderr_path))
    redirect.__enter__()
    saved = redirect._saved
    assert saved is not None

    real_dup2 = os.dup2
    calls = {"count": 0}

    def interrupting_dup2(src: int, dst: int, *, inheritable: bool = True) -> None:
        calls["count"] += 1
        if calls["count"] == interrupt_at:
            raise CellInterrupted("interrupted by the host")
        real_dup2(src, dst, inheritable)

    monkeypatch.setattr(os, "dup2", interrupting_dup2)
    try:
        redirect.__exit__(None, None, None)
    finally:
        monkeypatch.setattr(os, "dup2", real_dup2)
        # Never leave this process's own descriptors on a fixture file, even when
        # the assertion below is about to fail.
        for fd, path in ((1, stdout_path), (2, stderr_path)):
            if Path(f"/proc/self/fd/{fd}").readlink() == path:
                real_dup2(saved[fd - 1], fd)

    after = (
        Path("/proc/self/fd/1").readlink(),
        Path("/proc/self/fd/2").readlink(),
    )
    assert after == before, (after, before)
    # The cancellation cost one attempt and the retry completed the pair.
    assert calls["count"] == interrupt_at + 2, (
        f"the restore did not retry after the cancellation: {calls['count']} dup2 calls"
    )
    for fd in saved:
        with pytest.raises(OSError, match="Bad file descriptor"):
            os.fstat(fd)


def test_enter_and_begin_a_cancellation_inside_the_redirect_leaves_nothing_open(
    monkeypatch: pytest.MonkeyPatch,
    runtime_root: Path,
) -> None:
    """A cancellation inside `__enter__` after the first `dup2` leaks nothing.

    This is the leak R2.2's review measured. A ``with`` does not call ``__exit__``
    when ``__enter__`` raises, so the half-installed redirect stayed installed: fd
    1 on the cell's file, the saved pair open, and every later cell saving and
    restoring the stale descriptor. Three descriptors per event, monotonic, which
    is an ``EMFILE`` path for a long-lived daemon.

    The setup is masked now, so a *signal* cannot land here; the exception is
    injected directly, which is the stronger claim. ``__enter__`` undoes its own
    half of the install rather than trusting the mask to make the failure
    unreachable - an ``os.open`` that fails is the same code path.
    """
    stdout_path = runtime_root / "stdout.txt"
    stderr_path = runtime_root / "stderr.txt"
    stdout_path.write_bytes(b"")
    stderr_path.write_bytes(b"")

    before_count = _descriptor_count(os.getpid())
    before = (
        Path("/proc/self/fd/1").readlink(),
        Path("/proc/self/fd/2").readlink(),
    )
    # This process's own descriptors, so a failing assertion below cannot leave
    # the test run writing into the fixture.
    guard = (os.dup(1), os.dup(2))

    real_dup2 = os.dup2
    calls = {"count": 0}

    def cancelling_dup2(src: int, dst: int, *, inheritable: bool = True) -> None:
        calls["count"] += 1
        if calls["count"] == 1:
            raise CellInterrupted("interrupted by the host")
        real_dup2(src, dst, inheritable)

    redirect = Redirect(str(stdout_path), str(stderr_path))
    monkeypatch.setattr(os, "dup2", cancelling_dup2)
    try:
        with pytest.raises(CellInterrupted):
            redirect.__enter__()
    finally:
        monkeypatch.setattr(os, "dup2", real_dup2)
        real_dup2(guard[0], 1)
        real_dup2(guard[1], 2)
        for fd in guard:
            os.close(fd)

    after = (
        Path("/proc/self/fd/1").readlink(),
        Path("/proc/self/fd/2").readlink(),
    )
    assert after == before, (after, before)
    assert redirect._saved is None, "a failed setup kept the saved pair"
    assert _descriptor_count(os.getpid()) == before_count, (
        "a failed setup leaked a descriptor"
    )


def test_enter_and_begin_a_cancellation_inside_begin_still_answers_done(
    monkeypatch: pytest.MonkeyPatch,
    runtime_root: Path,
) -> None:
    """A raise after `begin`'s store answers `interrupted` instead of killing the process.

    The exception used to escape `_serve_execute` and `serve`'s loop: no `done`
    frame, `_running` still set, and the process gone with the namespace it held.
    It is inside the guard now, so the frame is written and the window is closed in
    a `finally` either way.
    """
    sentinel = runtime_root / "ran"
    frames = _Frames()
    masked: list[bool] = []
    real_begin = frames.runtime._interrupts.begin

    def begin_then_cancel(cell: str) -> bool:
        masked.append(_signal_is_masked())
        real_begin(cell)
        raise CellInterrupted("interrupted by the host")

    monkeypatch.setattr(frames.runtime._interrupts, "begin", begin_then_cancel)
    try:
        done = frames.execute(runtime_root, f"open({str(sentinel)!r}, 'w').write('x')")[
            -1
        ]
        running = frames.runtime._interrupts._running
    finally:
        frames.close()

    assert masked == [True], "`begin` ran with the signal unblocked"
    assert done["event"] == "done", done
    assert done["status"] == "interrupted", done
    assert not sentinel.exists(), "the cell ran a line after being cancelled"
    assert running is None, "the window stayed open after the frame was written"


def test_enter_and_begin_a_cancellation_sent_while_masked_still_lands(
    monkeypatch: pytest.MonkeyPatch,
    runtime_root: Path,
) -> None:
    """The mask delays a cancellation by one statement; it does not swallow it.

    The signal is sent from inside ``Redirect.__enter__``, which is provably
    inside the masked stretch, and it must still end the cell: it stays pending
    until the mask is lifted, and the handler raises there - with the descriptors
    installed and the window open, so the frame is a correct ``interrupted`` and
    the descriptors come back.
    """
    sentinel = runtime_root / "ran"
    frames = _Frames()
    masked: list[bool] = []
    real_enter = Redirect.__enter__

    def enter_then_signal(self: Redirect) -> Redirect:
        installed = real_enter(self)
        masked.append(_signal_is_masked())
        signal.pthread_kill(threading.get_ident(), INTERRUPT_SIGNAL)
        return installed

    previous_handler = signal.getsignal(INTERRUPT_SIGNAL)
    frames.runtime._interrupts.arm()
    monkeypatch.setattr(Redirect, "__enter__", enter_then_signal)
    try:
        done = frames.execute(runtime_root, f"open({str(sentinel)!r}, 'w').write('x')")[
            -1
        ]
        running = frames.runtime._interrupts._running
    finally:
        signal.signal(INTERRUPT_SIGNAL, previous_handler)
        frames.close()

    assert masked == [True], "the setup ran with the signal unblocked"
    assert done["status"] == "interrupted", done
    assert not sentinel.exists(), "the cell ran a line it was cancelled before"
    assert running is None, "the window stayed open after the frame was written"
    assert not _signal_is_masked(), "the mask outlived the setup"


#: How many execute-then-interrupt storms the descriptor assertion covers.
#:
#: R2.2's reviewer measured the leak at one round in 120 on a quiet machine and
#: six in 31 on a loaded one, three descriptors each. Every round is checked
#: rather than sampled, because the count is compared with itself.
STORM_ROUNDS = 120


def test_120_storms_leave_the_descriptor_count_unchanged(runtime_root: Path) -> None:
    """Execute and interrupt back to back, then count the child's descriptors.

    This is the assertion that would have caught the leak: a setup cancelled
    after its first ``dup2`` left fd 1 on the cell's file and the saved pair
    open, so the count grew by three per event. Both counts are taken at the same
    point in a cell's life - just after a ``done`` frame, when the runtime is back
    in its loop and nothing is being opened - so the number is a property of the
    process rather than of when the test happened to look.

    Back to back, as the item specifies, is also the shape where the reader thread
    usually wins the race and the request is held before ``begin``: it covers the
    end-to-end frame, not the setup window. The test below hits the window every
    round.
    """
    runtime = RuntimeProcess(runtime_root).start()
    before = 0
    after = 0
    try:
        # A cell first, so a descriptor opened once on the first execute is in the
        # baseline rather than counted as a leak.
        assert runtime.execute("1 + 1")["result"] == "2"
        before = _descriptor_count(runtime.pid)
        for storm in range(STORM_ROUNDS):
            stdout, stderr, cell_id = runtime.cell_paths()
            runtime.send(
                {
                    "type": "execute",
                    "id": cell_id,
                    "code": "import time\ntime.sleep(30)",
                    "stdout": str(stdout),
                    "stderr": str(stderr),
                }
            )
            runtime.send({"type": "interrupt"})
            done = runtime.expect_done(cell_id)
            assert done["status"] == "interrupted", (storm, done)
        # And a cell that runs to completion, so the count is taken at the same
        # point in the cycle as the baseline.
        assert runtime.execute("2 + 2")["result"] == "4"
        after = _descriptor_count(runtime.pid)
    finally:
        runtime.close()
    assert after == before, (
        f"{after - before} descriptor(s) leaked over {STORM_ROUNDS} storms"
    )


def test_the_cell_directory_is_closed_before_the_done_frame_is_written(
    monkeypatch: pytest.MonkeyPatch,
    runtime_root: Path,
) -> None:
    """The ``done`` frame leaves only after its pinned directory is closed.

    The storm above is the end-to-end detector, but it is a race: the host can
    read ``done`` before or after ``redirect.close`` and only one of those
    counts sees the leak. This test removes the scheduler from the claim. The
    redirect is recorded when it is installed, and ``_write`` is wrapped: at
    the moment the ``done`` frame is handed to the wire, the recorded redirect
    must already have dropped its directory. Reversing the close order fails
    here every run.
    """
    frames = _Frames()
    installed: list[Redirect] = []
    real_enter = Redirect.__enter__
    real_write = frames.runtime._write

    def record_enter(self: Redirect) -> Redirect:
        entered = real_enter(self)
        assert self._directory is not None, "the redirect installed no directory"
        installed.append(self)
        return entered

    def write_watching(frame: dict[str, object]) -> None:
        if frame.get("event") == "done":
            assert installed, "a `done` frame arrived without a redirect"
            assert installed[-1]._directory is None, (
                "the pinned cell directory was still open when `done` was written"
            )
        real_write(frame)

    monkeypatch.setattr(Redirect, "__enter__", record_enter)
    monkeypatch.setattr(frames.runtime, "_write", write_watching)
    try:
        done = frames.execute(runtime_root, "1")[-1]
    finally:
        frames.close()
    assert done["event"] == "done", done
    assert done["status"] == "ok", done


def test_120_storms_through_the_setup_leave_the_descriptor_count_unchanged(
    monkeypatch: pytest.MonkeyPatch,
    runtime_root: Path,
) -> None:
    """120 cancellations that all land inside the setup, and the count does not move.

    The storm above is the item's shape, and on a machine whose reader thread wins
    the race it never enters the redirect at all. This one hits the window every
    round: the signal is sent from inside ``Redirect.__enter__``, which is exactly
    where the leak was measured, so the descriptor assertion does not depend on a
    one-in-a-hundred interleaving. Run against the setup before R2.2b it grows by
    two descriptors per round and never comes back down.
    """
    sentinel = runtime_root / "ran"
    frames = _Frames()
    real_enter = Redirect.__enter__
    # The group registry `CellWindow` pins is opened by the first cell and kept
    # for the runtime's life; the warm-up puts that one-time descriptor in the
    # baseline, as the child-process test above does with its first cell.
    # `_Frames.close` drops it so the next test starts clean.
    assert frames.execute(runtime_root, "1")[-1]["status"] == "ok"

    def enter_then_signal(self: Redirect) -> Redirect:
        installed = real_enter(self)
        signal.pthread_kill(threading.get_ident(), INTERRUPT_SIGNAL)
        return installed

    previous_handler = signal.getsignal(INTERRUPT_SIGNAL)
    frames.runtime._interrupts.arm()
    monkeypatch.setattr(Redirect, "__enter__", enter_then_signal)
    before = _descriptor_count(os.getpid())
    after = before
    try:
        for storm in range(STORM_ROUNDS):
            done = frames.execute(
                runtime_root, f"open({str(sentinel)!r}, 'w').write('x')"
            )[-1]
            assert done["status"] == "interrupted", (storm, done)
        after = _descriptor_count(os.getpid())
    finally:
        signal.signal(INTERRUPT_SIGNAL, previous_handler)
        frames.close()

    assert after == before, (
        f"{after - before} descriptor(s) leaked over {STORM_ROUNDS} storms"
    )
    assert not sentinel.exists(), "a cell ran a line it was cancelled before"
    assert not _signal_is_masked(), "the mask outlived the setup"


def _descriptor_count(pid: int) -> int:
    """How many descriptors a process has open, from its own `/proc` entry.

    Cheap and exact, which is why it is the assertion rather than a number of
    `dup` calls: it counts what the process actually holds, including the
    descriptors a failed setup forgot to close.
    """
    return len(list(Path(f"/proc/{pid}/fd").iterdir()))


def _signal_is_masked() -> bool:
    """Whether the interrupt signal is blocked on this thread right now.

    ``SIG_BLOCK`` with an empty set changes nothing and returns the current mask,
    so this reads the mask rather than setting one.
    """
    return INTERRUPT_SIGNAL in signal.pthread_sigmask(signal.SIG_BLOCK, set())


class _Frames:
    """One `Runtime` driven in this process, with its frame stream in a pipe.

    The setup path is reachable from a test only by calling `_serve_execute`
    directly, because what is under test is what happens between `begin` and the
    cell's first line - not a frame crossing a pipe. The pipe is a real
    descriptor, so the frames are read the way the host reads them.
    """

    def __init__(self) -> None:
        self._read, self._write = os.pipe()
        self.runtime = Runtime(self._write)

    def execute(self, root: Path, code: str) -> list[dict[str, object]]:
        """Serve one `execute` and return the frames it wrote."""
        stdout_path = root / "stdout.txt"
        stderr_path = root / "stderr.txt"
        stdout_path.write_bytes(b"")
        stderr_path.write_bytes(b"")
        self.runtime._serve_execute(
            {
                "id": "cell-1",
                "code": code,
                "stdout": str(stdout_path),
                "stderr": str(stderr_path),
            }
        )
        data = os.read(self._read, 65536)
        return [json.loads(line) for line in data.splitlines() if line.strip()]

    def close(self) -> None:
        # A cell that used `bash()` pins the group registry in this module, and
        # this interpreter outlives the `_Frames`: closing the registry here is
        # what keeps a descriptor count in the next test a property of that
        # test rather than of the one before it.
        bash_module.close_registry()
        os.close(self._write)
        os.close(self._read)
