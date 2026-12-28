"""The runtime: one interpreter, one namespace, one frame stream.

`python -m automata_runtime` starts this. The process serves the kernel protocol
(`crates/automata-kernel/PROTOCOL.md`) until its standard input ends or a `shutdown`
arrives, and everything it owns is one agent run's working memory.

# Threads, and why there are two

The main thread executes cells and is the only writer of frames. A second thread
reads standard input and does nothing else, because an `interrupt` is written
from the host while a cell is running and a request that queued behind the cell it
cancels would make cancellation a race. The reader hands `execute` and `shutdown`
to the main thread through a queue, hands `interrupt` to
:mod:`automata_runtime.interrupt`, which reaches into the main thread directly, and
hands `return` to :mod:`automata_runtime.ai._bridge`, because the cell blocked inside
a capability call is the only thing that can consume it.

One writer means a frame can never interleave with another, which is the whole of
the framing rule.

# What a cell leaves behind

A cell's fd 1 and fd 2 are files, and they are restored in a `finally`: a cell
that raised, or was interrupted halfway, still gives the interpreter its own
descriptors back. The install is masked against the interrupt signal, so a
cancellation cannot land between the two `dup2` calls either - see
:class:`automata_runtime.interrupt.MaskedInterrupts`. What it bound before it stopped
stays bound - undoing it would be a second interpreter - and the snapshot names
what is there.

A `bash()` command started by the cell is not a frame either: its output is a
file under the cell's directory and the cell holds a handle
(:mod:`automata_runtime.bash`). The command outlives the cell that started it, which
is the point of a background command, and the kernel's teardown ends it.

# What a cell says about the namespace

Every `done` frame carries one bounded report of what the cell did to the
namespace: the names it added (each with the kind of the binding that survived),
the earlier names it read, and how many names the caps hid
(:mod:`automata_runtime.delta`). It is a diff of the live namespace taken before and
after the cell, plus the `Name` loads of the AST the cell was compiled from, so
a cell that raised still reports what it bound and no cell is ever run twice.
The report carries no value, no `repr` and no source line: the names are the
model's, and a constant can hold a secret.

# Startup
Measured on this tree, `python3 -m automata_runtime` answers `ready` in **27-32 ms**
(CPython 3.14.10, x86_64 Linux, eight runs, `PATH`/`HOME`/`PYTHONPATH` only in the
environment). `python/tests/test_runtime.py` measures the same interval and fails
when it regresses past its budget.

Two imports are deliberately not on that path. `traceback` costs about 24 ms of
the original 60 because it pulls in `inspect`, `dataclasses` and `re`; it is
loaded before the first cell runs, together with `dill`, so a cell cannot shadow
either name and so a snapshot that arrives before any cell still has its
serializer. What is left before `ready` is `json`, `queue`, `threading` and this
package.
"""

from __future__ import annotations

import contextlib
import json
import os
import queue
import stat
import sys
import threading
import time
from contextlib import ExitStack
from pathlib import Path
from typing import TYPE_CHECKING, TextIO, cast, override

from automata_runtime import delta, protocol, skill_paths, snapshot, ui, wire
from automata_runtime.ai import _bridge
from automata_runtime.bash import CellWindow
from automata_runtime.interrupt import CellInterrupted, Interrupts, MaskedInterrupts
from automata_runtime.namespace import (
    Redirect,
    execute,
    format_traceback,
    new_namespace,
    result_text,
)
from automata_runtime.policy import audit as policy_audit
from automata_runtime.policy import audit_blocking, guarded
from automata_runtime.policy import imports as policy_imports

if TYPE_CHECKING:
    from automata_runtime.automata_api import AutomataContext

#: The runtime package's version, reported in `ready`.
RUNTIME_VERSION = "0.4.0"

#: The environment variable that names a file the audit hook appends to.
#:
#: The ring is the record a cell can read; this is the durable copy, one JSON
#: object per line. It is opened **once**, here, before the hook exists and
#: before any cell: the descriptor is what every record is written through, and
#: the name is never resolved a second time. It must also live outside the
#: workspace, because a plain file there is one the cell can append to by name.
#: The kernel does not set it yet - the daemon's audit log is a later item - so a
#: session that does not set it has a ring and no file, which is the honest state
#: and is what `docs/permissions.md` means by "the audit log records that a
#: credential was used": a log that exists somewhere, not a claim that this
#: process writes one.
AUDIT_LOG_ENV = "AUTOMATA_AUDIT_LOG"

#: The most stderr text one notice carries. The file keeps every byte; the notice
#: is what the model reads inline.
STDERR_NOTICE_CAP = protocol.TEXT_CAP_CHARS


class StartupFailureError(Exception):
    """The runtime will not serve, and says why before it writes `ready`.

    A failure here has no frame. `ready` is the first thing the runtime writes,
    and a process that never wrote it has only its exit code and its stderr for
    the host to read; the kernel already attributes a launcher's refusal that
    way, and this is the same shape one program over. The alternative - serving
    with a guardrail silently missing - is the state these refusals exist to
    prevent.
    """


def _workspace() -> str:
    """Return the directory the cell can write: the one this process started in."""
    try:
        return os.path.realpath(Path.cwd())
    except OSError:
        return os.sep


def _installation() -> tuple[str, ...]:
    """Return the interpreter's own roots, the exemption `PYTHONPATH` already has.

    `sys.prefix` is a venv inside the checkout in a self-hosted run, and
    `sys.base_prefix` is the interpreter the venv was built from. `sys.path`'s
    filter keeps both for the same reason: removing them would break the runtime
    rather than close anything, because the interpreter is already executing out
    of them.
    """
    roots = []
    for root in (sys.prefix, sys.base_prefix):
        try:
            roots.append(os.path.realpath(root))
        except OSError:
            continue
    return tuple(roots)


def _within(path: str, root: str) -> bool:
    """Whether `path` is `root` or something under it."""
    return path == root or path.startswith(root + os.sep)


def _check_path(entries: str, *, workspace: str, installation: tuple[str, ...]) -> None:
    """Refuse a `PATH` entry the cell can write, naming it.

    **This is the second layer.** The host is the boundary: `Kernel::spawn`
    resolves the program through the effective `PATH` and refuses a workspace
    interpreter with `KernelError::CellWritableRuntime` before the process
    exists, because the search for `python3` happens before any line of this
    package runs - a `bin/python3` the cell wrote is executed by the parent, so a
    check in here could only be reached by a filter the process had already
    survived. What remains for this function is defense in depth for the other
    direction: the `PATH` this process hands to every `bash()` child, which is
    the environment it was started with, and a runtime a test or a wrapper
    started without the kernel's check in front of it.

    `PYTHONPATH` has had the same rule since R2.9: the kernel refuses to start a
    runtime whose `PYTHONPATH` names a directory inside the workspace, and
    `_drop_writable_cwd` removes those entries from `sys.path` for a runtime
    started some other way. `PATH` had none. The shell a cell starts resolves
    `python3`, `git` and `cc` through it, so a directory the cell can write
    chooses the program a later command runs - the same defect as a writable
    `PYTHONPATH`, one lookup over.

    The entry is refused rather than dropped: a session whose `PATH` means
    something other than what its operator wrote is a session whose commands
    cannot be reasoned about, and a silent removal would make the first
    "command not found" the only report. The refusal names the directory and the
    workspace, and `main` writes it to stderr with exit 2.

    The interpreter's own installation is exempt, exactly as it is for
    `sys.path`. A self-hosted run has its venv inside the checkout and its
    `bin` on `PATH`; refusing that would refuse to start every such session, and
    no in-process check can protect a runtime from the installation it is
    already executing out of. That residual belongs to the host resolving the
    interpreter outside the workspace - which `Kernel::spawn` now does - and it
    is stated rather than hidden.
    """
    if not entries:
        return
    for entry in entries.split(os.pathsep):
        resolved = os.path.realpath(entry or os.curdir)
        if not _within(resolved, workspace):
            continue
        if any(_within(resolved, root) for root in installation):
            continue
        message = (
            f"PATH names {resolved}, a directory the cell can write (the "
            f"workspace is {workspace}): the commands a cell starts would resolve "
            "an executable the cell can replace; remove it from PATH, or start "
            "the runtime outside the workspace"
        )
        raise StartupFailureError(message)


def open_audit_sink(path: str | None, *, workspace: str) -> TextIO | None:
    """Open the durable audit sink once, by descriptor, before the hook exists.

    Opening a file raises the event the audit hook handles, so the sink has to
    be open before the hook is installed; and because it is the durable copy of
    the record, the open is where a cell's pre-created name would redirect it.
    The three plants a name can carry are each refused by a different fact:

    * a symlink is refused by `O_NOFOLLOW` - the final name must be the file
      itself;
    * a hardlink is refused by the link count. It is the one plant `O_NOFOLLOW`
      cannot see, and an inode with a second name has a second reader and a
      second writer, so it is not this runtime's copy;
    * a FIFO is refused by `S_ISREG`, and `O_NONBLOCK` is what keeps the open
      from waiting for a reader before that check can run.

    A *plain* file inside the workspace is refused too, and that is the plant
    the three above cannot see: the cell can write it through the same name with
    no link at all, appending to or truncating the durable copy between two
    records. The sink must be a file the cell cannot name, so the workspace is
    refused by name before anything is created.

    `O_APPEND` is the write mode, so two processes configured with the same log
    interleave lines rather than overwriting each other. The descriptor is
    turned into a line-buffered ASCII stream here and handed to
    :func:`automata_runtime.policy.audit.install`, which never resolves the name.
    """
    if not bool(path):
        return None
    resolved = os.path.realpath(path)
    if _within(resolved, workspace):
        message = (
            f"the audit sink {path!r} is inside the workspace {workspace}, which "
            "the cell can write: a plain file there is a durable copy the cell can "
            "append to by name, so name a path outside the workspace"
        )
        raise StartupFailureError(message)
    try:
        descriptor = os.open(
            path,
            os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK,
            0o600,
        )
    except OSError as failure:
        message = (
            f"the audit sink {path!r} cannot be opened: {failure}; a session that "
            "believes it is audited and is not must not start"
        )
        raise StartupFailureError(message) from failure
    try:
        return _audit_stream(path, descriptor)
    except BaseException:
        os.close(descriptor)
        raise


def _audit_stream(path: str, descriptor: int) -> TextIO:
    """Turn the open sink's descriptor into the stream the hook appends through.

    The plants a *name* can carry were refused before the open; what is left is
    what the opened inode says about itself. A FIFO or a directory is not a
    regular file, and an inode with a second name has a second reader and a
    second writer, so it is not this runtime's copy.
    """
    info = os.fstat(descriptor)
    if not stat.S_ISREG(info.st_mode):
        message = (
            f"the audit sink {path!r} is not a regular file: a FIFO or a "
            "directory cannot hold the record, and a name that is one is a "
            "name the cell chose"
        )
        raise StartupFailureError(message)
    if info.st_nlink != 1:
        message = (
            f"the audit sink {path!r} has {info.st_nlink} names: a hardlink "
            "is a second reader and a second writer for the durable copy, so "
            "the sink must be the only name for its inode"
        )
        raise StartupFailureError(message)
    return os.fdopen(descriptor, "a", encoding="ascii", buffering=1)


def _restore_identity(request: dict[str, object], path: str) -> str:
    """Return the identity a restore names, or refuse with the reason it must.

    A restore names the file the host recorded, not the name between two
    requests: without the pair this runtime would read whatever the path means
    now, which is the cell's choice. `Kernel::restore` refuses before sending
    this, so reaching the refusal is a host that did not record the snapshot.
    """
    identity = request.get("identity")
    if isinstance(identity, str) and bool(identity):
        return identity
    kind = "unreadable"
    message = (
        f"the restore of {path} names no identity: a restore reads "
        "the file a snapshot reported, not whatever the name means "
        "now; snapshot it again with a host that records the reply"
    )
    raise snapshot.SnapshotFailureError(kind, message)


class Runtime:
    """One interpreter serving one frame stream."""

    def __init__(self, write_fd: int, *, env: dict[str, str] | None = None) -> None:
        """Prepare one interpreter's guardrails, sink, namespace and queue.

        No frame is written and no cell runs here; :meth:`serve` writes `ready`
        once everything the first request needs exists. ``write_fd`` is the
        duplicate of fd 1 that :func:`main` took before a cell could redirect
        the original, and ``env`` is the environment the switches are read from.
        """
        self._write_fd = write_fd
        #: The environment the guardrail switches are read from, once. The kernel
        #: passes a handful of variables and none of them is a switch -
        #: `EnvPolicy` in `crates/automata-kernel/src/process.rs` is an allowlist and
        #: it is cleared before it is applied - so a cell cannot set one.
        environment = dict(os.environ if env is None else env)
        #: Whether the cell language keeps its allowlists. Off only when
        #: ``AUTOMATA_GUARDRAILS=off`` was set, which the kernel never does: the switch
        #: exists so a test can attempt an escape and show what stops it.
        self._guardrails = guarded(environment)
        #: Whether the audit hook refuses, or only records.
        self._audit_blocks = audit_blocking(environment)
        # `PATH` is where a cell's command finds its program, and the workspace
        # is a directory the cell can write. A writable entry is refused by name
        # before this process serves, for the reason `PYTHONPATH` is refused: a
        # program a cell can replace must not be what a later command runs.
        _check_path(
            environment.get("PATH", ""),
            workspace=_workspace(),
            installation=_installation(),
        )
        #: The open descriptor the audit hook appends through, when one was
        #: named. Opened here, before the hook is installed and before any cell
        #: exists, and never resolved again: `audit.install` adopts this object
        #: rather than a path.
        self._audit_sink = open_audit_sink(
            environment.get(AUDIT_LOG_ENV), workspace=_workspace()
        )
        # The workspace is the directory this process was started in, and the
        # cell's `bash()` can write everything under it. A `PYTHONPATH` entry
        # there is removed before any cell, snapshot or restore can ask for a
        # lazy module; the kernel also refuses to start with one, because a
        # `types.py` at such a path runs before this line exists.
        policy_imports.prepare_sys_path()
        # The kernel's private skill roots are the only non-install paths a cell
        # may import from. The policy's allowlist learns the module names and
        # the audit hook checks every import and exec against the roots.
        self._skills = skill_paths.install(environment)
        self._namespace: dict[str, object] = new_namespace(guardrails=self._guardrails)
        if environment.get("AUTOMATA_KERNEL_TEST_BASH") == "1":
            # Kernel artifact fixtures predate the terminal-first cell surface;
            # enable the retired handle only for those explicit test runs.
            from automata_runtime.bash import bash as _test_bash  # noqa: PLC0415

            self._namespace["bash"] = _test_bash
        self._interrupts = Interrupts()
        self._queue: queue.Queue[object] = queue.Queue()
        self._eof = object()
        self._symbol_meta: dict[str, dict[str, object]] = {}

    # -------------------------------------------------------------- the loop

    def serve(self) -> int:
        """Serve requests until the stream ends or a shutdown is served."""
        # `ready` is a deadline, so the runtime's own lazy modules are loaded
        # after it: `traceback` and `dill` cost about 65 ms together, which is
        # most of the published 27-32 ms. They are loaded **before the hook is
        # installed and before the reader thread starts**, so their imports are
        # neither records in a ring about what the cell did nor a load that can
        # consult a path a cell wrote. No request can be served until the hook is
        # installed: the pipe buffers anything that arrives in this window.
        self._write(
            {
                "event": "ready",
                "protocol": protocol.KERNEL_PROTOCOL,
                "runtime": RUNTIME_VERSION,
                "python": ".".join(str(part) for part in sys.version_info[:3]),
            }
        )
        policy_imports.preload_runtime()
        # The hook is installed before the first cell and never removed - the
        # interpreter has no way to - so it is installed here, once, with the
        # sink it was configured with. A cell that opens a file, starts a process
        # or opens a socket is then recorded whether or not the import policy
        # refused it first, which is what makes the record an audit rather than a
        # second opinion about the source. The sink is the descriptor
        # `Runtime.__init__` opened; this call does not resolve its name.
        policy_audit.install(block=self._audit_blocks, sink=self._audit_sink)
        self._interrupts.arm()
        reader = threading.Thread(
            target=self._read_forever, name="automata-wire", daemon=True
        )
        reader.start()
        while True:
            item = self._queue.get()
            if item is self._eof:
                return 0
            if not isinstance(item, dict):
                continue
            kind = item.get("type")
            if kind == "execute":
                self._serve_execute(item)
            elif kind == "snapshot":
                self._serve_snapshot(item)
            elif kind == "restore":
                self._serve_restore(item)
            elif kind == "shutdown":
                self._write({"event": "exit", "status": "ok"})
                return 0
            elif kind == "__malformed__":
                self._write(
                    {
                        "event": "protocol_error",
                        "id": item.get("id"),
                        "message": str(item.get("message", "unreadable request")),
                    }
                )
            else:
                self._write(
                    {
                        "event": "protocol_error",
                        "id": item.get("id"),
                        "message": f"unknown request type {kind!r}",
                    }
                )

    def _read_forever(self) -> None:
        """Own standard input: queue requests, and answer interrupts directly."""
        while True:
            try:
                request = wire.read_frame()
            except json.JSONDecodeError as error:
                self._queue.put(
                    {
                        "type": "__malformed__",
                        "message": f"unreadable request: {error.msg}",
                    }
                )
                continue
            if request is None:
                self._queue.put(self._eof)
                return
            if request.get("type") == "interrupt":
                # Not queued: the point of the frame is that it does not wait
                # behind the cell it interrupts. A frame that names a cell holds
                # the request for that cell; the unnamed form means whatever is
                # running.
                target = request.get("id")
                self._interrupts.request(str(target) if target is not None else None)
                continue
            if request.get("type") == "return":
                # The answer to a capability call. It goes to the cell's own
                # thread rather than to the queue: the cell is blocked inside the
                # call, so a `return` on the queue would be read only after the
                # cell that is waiting for it had finished.
                _bridge.deliver(request)
                continue
            self._queue.put(request)

    # ------------------------------------------------------------- the cells

    def _emit_symbol_facts(
        self, cell_id: str, code: str, before: frozenset[str]
    ) -> None:
        """Emit per-cell symbol metadata for the main and sibling terminals."""
        import time  # noqa: PLC0415

        from automata_runtime import symbols, ui  # noqa: PLC0415

        report = symbols.report(
            self._namespace,
            code,
            before,
            self._symbol_meta,
            cell=cell_id,
            timestamp_ms=int(time.time() * 1000),
        )
        report["terminal"] = "main"
        if report["symbols"] or report["removed"]:
            ui.emit("symbols", report)
        context = getattr(self, "_automata_context", None)
        transport = getattr(context, "transport", None)
        drain = getattr(transport, "drain_symbols", None)
        if callable(drain):
            for item in drain():
                if isinstance(item, dict):
                    ui.emit("symbols", item)

    def _serve_execute(  # noqa: PLR0915
        self, request: dict[str, object]
    ) -> None:
        started = time.monotonic()
        try:
            cell_id = str(request["id"])
            stdout_path = str(request["stdout"])
            stderr_path = str(request["stderr"])
            code = str(request["code"])
        except KeyError as missing:
            self._write(
                {
                    "event": "protocol_error",
                    "id": request.get("id"),
                    "message": f"an execute frame is missing {missing}",
                }
            )
            return

        value = None
        error: BaseException | None = None
        interrupted = False
        # The namespace before the cell, and the names the cell's own statements
        # load. Both are the halves of the delta the `done` frame reports, and
        # both are taken here rather than inside `execute` so a cell that never
        # runs - one a held interrupt answers without a line - still reports an
        # empty delta instead of no report at all. The read half is syntactic,
        # and `_loads_at_run` names its omissions.
        before = delta.bound_names(self._namespace)
        reads: list[str] = []
        _bridge.begin_cell(cell_id)
        policy_audit.begin_cell(cell_id)
        # The cell's own resources, owned by an `ExitStack` rather than by a
        # `with` inside the guard: the mask has to end between the setup and the
        # cell's first line, which is a point no `with` can express, and whatever
        # was installed before that point must still be undone if the setup stops
        # there.
        redirect = Redirect(
            stdout_path, stderr_path, STDERR_NOTICE_CAP, keep_directory=True
        )
        stack = ExitStack()
        try:
            # The window covers the setup and nothing else. `begin` opens it and
            # the redirect installs the cell's descriptors, and neither may be
            # unwound halfway: a `with` does not call `__exit__` when `__enter__`
            # raises, so a cancellation in this stretch would leave fd 1 on the
            # cell's file and the saved pair open, permanently. `CellWindow` is
            # entered with them: it is what a `bash()` call reads to learn which
            # cell's directory its output belongs to.
            with MaskedInterrupts():
                if self._interrupts.begin(cell_id):
                    # A held request matched this cell, so it is answered without
                    # running a line. The window is never opened, which is why a
                    # signal delivered at the end of the mask cannot raise here.
                    interrupted = True
                else:
                    stack.enter_context(redirect)
                    stack.enter_context(CellWindow(stdout_path))
            # The mask ends here, so a cancellation that arrived during the setup
            # is delivered at this statement - with the descriptors installed and
            # the stack holding their restore - and unwinds into the guard below
            # rather than out of it. `execute` opens the two audit windows itself:
            # the compile is the runtime's work and the run is the cell's, and
            # the hook refuses only the second.
            if not interrupted:
                from automata_runtime.automata_api import bind_context  # noqa: PLC0415

                context = self._context()
                with bind_context(context):
                    value = self._run_cell(code, reads)
        except CellInterrupted:
            # A cancellation is not a raise: the frame's `status` says so and the
            # error kind has to agree with it. Reached from the cell, from the
            # restore in `stack.close`, from `begin` and from the end of the mask.
            interrupted = True
        except BaseException as raised:  # noqa: BLE001 - a cell may raise anything
            error = raised
        finally:
            # The restore runs before the window closes, so a signal that lands
            # while the descriptors are going back is still retried rather than
            # left half-applied - and the window closes before the bridge is
            # tidied up, so the reader's re-signalling loop stops as soon as the
            # cell has stopped. The bridge forgets the cell for the same reason: a
            # capability call from outside a cell is a bug, and it is refused by
            # name rather than sent with no cell to attribute it to. `ui` reads
            # that same cell rather than keeping a second copy, so it has nothing
            # to clear; the audit ring forgets the label with the bridge.
            #
            # Nested rather than sequential: `end` is the statement that closes
            # the window, and a restore that failed must not leave the window open
            # and the process to die with a cell still in flight.
            try:
                stack.close()
            finally:
                with contextlib.suppress(Exception):
                    self._emit_symbol_facts(cell_id, code, before)
                self._interrupts.end()
                _bridge.end_cell()
                policy_audit.end_cell()

        # The pinned directory is closed as soon as the frame is built and
        # before the frame is written. It is needed only by `write_result`,
        # which runs inside `_done`; leaving it open across `_write` made the
        # descriptor count race the host: a test that counted after reading
        # `done` sometimes saw the directory still open and sometimes not.
        try:
            frame = self._done(
                cell_id,
                redirect,
                started,
                value=value,
                error=error,
                interrupted=interrupted,
                namespace=delta.report(before, self._namespace, reads),
            )
        finally:
            redirect.close()
        self._write(frame)

    def _done(  # noqa: PLR0913 - the arguments are the fields of the frame it builds
        self,
        cell_id: str,
        redirect: Redirect,
        started: float,
        *,
        value: object = None,
        error: BaseException | None = None,
        interrupted: bool = False,
        namespace: dict[str, object],
    ) -> dict[str, object]:
        """Build the `done` frame for one cell, after reporting its stderr.

        Every byte count and every stderr byte comes from the descriptors
        :class:`~automata_runtime.namespace.Redirect` held across the cell, never
        from the paths the frame names. The host created those files and the cell
        can point the names anywhere; the descriptor is the file that was written.

        ``namespace`` is :func:`automata_runtime.delta.report`'s answer for this cell:
        the names it added, the earlier names it read and how many the caps hid.
        It carries no value and no source, because a constant can hold a secret
        and the report outlives the cell.
        """
        frame: dict[str, object] = {
            "event": "done",
            "id": cell_id,
            "status": "ok",
            "stdout": {"path": redirect.stdout_path, "bytes": redirect.stdout_bytes},
            "stderr": {"path": redirect.stderr_path, "bytes": redirect.stderr_bytes},
            "namespace": namespace,
            "duration_ms": max(1, int((time.monotonic() - started) * 1000)),
        }
        self._report_stderr(cell_id, redirect.stderr_text)
        if interrupted:
            frame["status"] = "interrupted"
            frame["error"] = {
                "kind": "interrupted",
                "message": "interrupted by the host",
            }
            return frame
        if error is not None:
            frame["status"] = "error"
            frame["error"] = self._error_payload(error)
            return frame
        try:
            text = result_text(value)
        except BaseException:  # noqa: BLE001 - a __repr__ may raise anything
            # `result_text` catches `Exception`; a `__repr__` that raises a
            # `BaseException` is the same kill path one level up, and this is
            # the frame-building layer that must not end the runtime.
            text = f"<unrepresentable {wire.type_name(value)}>"
        if text is None:
            return frame
        # The value becomes a frame only below `RESULT_INLINE_CAP_CHARS`; past
        # it, it becomes `result.txt` first. That write and the byte count are
        # not the frame writer, so the escaping rule is applied here as well -
        # a `repr` a cell wrote can return a lone surrogate, and an
        # `encoding="utf-8"` write of it raises before any frame exists.
        text = wire.carriable(text)
        # The base `str` length: a `str` subclass can override `__len__` to
        # raise (no frame at all) or to return zero (a result far past the cap
        # travelling inline, refused by the writer, and no `done` for the
        # kernel). The decision is about the characters, not the method.
        if str.__len__(text) <= protocol.RESULT_INLINE_CAP_CHARS:
            frame["result"] = text
            return frame
        # Too large for a frame: it becomes a file beside the cell's own output,
        # and the frame names it. The path is in the directory the cell can
        # write, so the write is not an open of whatever the name means: the
        # redirect pinned the directory before the cell ran, and the entry is
        # removed and recreated `O_EXCL | O_NOFOLLOW` relative to that
        # descriptor. A cell that renamed `out/<n>` and left a symlink at the
        # old name, or left a symlink at `result.txt` itself, gets the file in
        # the directory the host created or a typed error - never a write
        # through the cell's name.
        try:
            result_path = redirect.write_result(text)
        except OSError as failure:
            frame["status"] = "error"
            frame["error"] = {
                "kind": "internal",
                "message": f"cannot write the result artifact: {failure}",
            }
            return frame
        frame["result_artifact"] = {
            "path": result_path,
            "bytes": len(str.encode(text, "utf-8")),
        }
        return frame

    def _error_payload(self, error: BaseException) -> dict[str, object]:
        """Render a raise as the protocol's typed error object.

        The message and the traceback are strings the done frame carries; a
        lone surrogate in either is escaped by ``wire.write_frame``, the one
        place a frame is escaped. What matters here is that formatting them
        cannot end the runtime: a cell's ``__str__`` may raise anything,
        including a ``BaseException`` the ``Exception`` catch would miss, and a
        cell that raises must get a frame rather than a dead process.

        The type name is read once, inside its own guard, and the fallback is
        built from that binding. A cell's metaclass can make
        ``__getattribute__("__name__")`` raise; a second read in the fallback
        would run the same failing step outside the guard and exit with no
        frame. ``os._exit`` remains the cell's own choice, because no handler
        can see it.
        """
        described = wire.describe(error)
        text, _truncated = protocol.truncate(described)
        payload: dict[str, object] = {"kind": "cell_error", "message": text}
        try:
            raw_traceback = format_traceback(error)
            traceback_text, _ = protocol.truncate(raw_traceback)
        except BaseException:  # noqa: BLE001 - a cell's frame may raise anything
            traceback_text = ""
        if traceback_text:
            payload["traceback"] = traceback_text
        return payload

    def _report_stderr(self, cell_id: str, text: str) -> None:
        """Report the cell's stderr inline, capped, before the `done` frame.

        ``text`` was read from the descriptor the cell's fd 2 wrote, before that
        descriptor closed. Reopening the path here was the door: a cell that
        replaced ``out/<n>/stderr.txt`` with a symlink to a secret had the
        runtime reopen it **after the cell**, so the secret travelled as a stderr
        notice recorded as the runtime's own. The file's whole bytes stay in the
        file the frame names; this is only what the model reads inline.
        """
        if not text:
            return
        text, truncated = protocol.truncate(text)
        self._write(
            {"event": "stderr", "id": cell_id, "text": text, "truncated": truncated}
        )

    # -------------------------------------------------- snapshots and restores

    def _context(self) -> AutomataContext:
        """Return the canonical context, attaching the kernel namespace once."""
        from automata_runtime.legacy_automata import legacy_context  # noqa: PLC0415

        if not hasattr(self, "_automata_context"):
            context = legacy_context()
            attach = getattr(context.transport, "attach_namespace", None)
            if callable(attach):
                attach(self._namespace)
            self._automata_context = context
        return self._automata_context

    def _run_cell(self, code: str, reads: list[str]) -> object:
        """Run one cell in the main worker when enabled, else in this process."""
        import os  # noqa: PLC0415

        if os.environ.get("AUTOMATA_REPL_WORKER", "").lower() in {"1", "true", "yes"}:
            transport = getattr(self._context(), "transport", None)
            run_cell = getattr(transport, "run_main_cell", None)
            if callable(run_cell):
                result = cast("dict[str, object]", run_cell(code, self._guardrails))
                reads.extend(
                    str(item)
                    for item in cast("list[object]", result.get("reads") or [])
                )
                error = result.get("error")
                if isinstance(error, str) and error:
                    if error.startswith("CapabilityError: "):
                        from automata_runtime.ai._errors import (  # noqa: PLC0415
                            CapabilityError,
                        )

                        code, _, message = error.removeprefix(
                            "CapabilityError: "
                        ).partition(": ")
                        raise CapabilityError(code, message or error)
                    raise _RemoteCellError(error)
                value_text = result.get("value")
                if value_text is None:
                    return None
                return _RemoteValue(str(value_text))
        return execute(self._namespace, code, guardrails=self._guardrails, reads=reads)

    def _serve_snapshot(self, request: dict[str, object]) -> None:
        """Write the namespace and report what travelled."""
        self._serve_namespace(request, "snapshot")

    def _serve_restore(self, request: dict[str, object]) -> None:
        """Read a namespace back and report what came back."""
        self._serve_namespace(request, "restored")

    def _serve_namespace(
        self,
        request: dict[str, object],
        event: str,
    ) -> None:
        started = time.monotonic()
        request_id = str(request.get("id", ""))
        path = str(request.get("path", ""))
        # The report's fields are added below the operation; the one annotation
        # keeps the three shapes (success, refusal, fallback) one dict type.
        report: dict[str, object]
        try:
            if event == "snapshot":
                report = snapshot.write(self._namespace, path, self._skills.names)
            else:
                identity = _restore_identity(request, path)
                report = snapshot.read(
                    self._namespace, path, self._skills.names, identity=identity
                )
        except snapshot.SnapshotFailureError as failure:
            report = {
                "status": "error",
                "path": path,
                "bytes": 0,
                # The serializer this runtime would have used: a failed snapshot
                # still names one, and naming another would be a small lie in a
                # report whose whole job is to be exact.
                "backend": snapshot.backend_name(),
                "bindings": [],
                "omitted": [],
                "skills": [],
                "missing_skills": [],
                "error": {"kind": failure.kind, "message": failure.message},
            }
        except BaseException as failure:  # noqa: BLE001 - a cell's value; see below
            # Anything a cell left in the namespace may raise while it is
            # serialized: a `__reduce__` with `SystemExit`, or a key whose
            # comparison raises through a metaclass that hides `__name__`. The
            # host snapshot is a normal operation, and a cell must not end the
            # runtime - or lose the namespace - over one value. `wire.describe`
            # reads the type once and guards the text.
            report = {
                "status": "error",
                "path": path,
                "bytes": 0,
                "backend": snapshot.backend_name(),
                "bindings": [],
                "omitted": [],
                "skills": [],
                "missing_skills": [],
                "error": {
                    "kind": "internal",
                    "message": wire.describe(failure),
                },
            }
        if event == "restored" and report.get("status") == "ok":
            transport = getattr(self._context(), "transport", None)
            sync = getattr(transport, "sync_main_worker", None)
            if callable(sync):
                with contextlib.suppress(Exception):
                    sync()
        duration_ms = max(1, int((time.monotonic() - started) * 1000))
        report["event"] = event
        report["id"] = request_id
        report["duration_ms"] = duration_ms
        try:
            self._write(report)
        except SystemExit:
            raise
        except BaseException as failure:  # noqa: BLE001 - the comment below
            # `_write` settles a frame the writer refuses and turns a non-JSON
            # frame into that refusal. What is left is a report the builder
            # cannot make into a frame; the host is waiting for this event, so
            # answer once with a report built only from plain strings. A writer
            # failure must not escape `serve`.
            fallback: dict[str, object] = {
                "event": event,
                "id": request_id,
                "status": "error",
                "path": path,
                "bytes": 0,
                "backend": snapshot.backend_name(),
                "bindings": [],
                "omitted": [],
                "error": {"kind": "internal", "message": wire.describe(failure)},
                "duration_ms": duration_ms,
            }
            try:
                self._write(fallback)
            except SystemExit:
                raise
            except BaseException:  # noqa: BLE001 - no channel is left to carry it
                # No channel left that can carry the answer.
                return

    # -------------------------------------------------------------- the wire

    def _write(self, frame: dict[str, object]) -> None:
        try:
            wire.write_frame(self._write_fd, frame)
        except wire.WireClosedError:
            # The host is gone; nothing left to say and nowhere to say it.
            raise SystemExit(0) from None
        except wire.FramingError as failure:
            # A frame the writer refuses. Every honest frame is far under the
            # cap - the inline result is bounded and the error strings are
            # truncated - so this is a host-sized backstop for a frame a future
            # producer could build, not a cell's path. Letting it escape
            # `serve` would end the runtime over a frame the host never saw; a
            # `done` is what the kernel is waiting for, so it is settled rather
            # than replaced by a lone repair event.
            self._refuse_frame(frame, failure)

    def _refuse_frame(
        self, frame: dict[str, object], failure: wire.FramingError
    ) -> None:
        """Answer for a frame the writer refused, without ending the runtime.

        A `done` is settled with the smallest frame the protocol accepts for
        the request, because a `protocol_error` alone leaves the kernel waiting
        out its cell deadline. Anything else answers on the repair channel.
        """
        event = frame.get("event")
        event = event if isinstance(event, str) else "unknown"
        if str.__eq__(event, "done"):
            settled: dict[str, object] = {
                "event": "done",
                "id": frame.get("id"),
                "status": "error",
                "error": {
                    "kind": "internal",
                    "message": f"the runtime could not write this done frame: {failure}",
                },
                "stdout": frame.get("stdout") or {"path": "", "bytes": 0},
                "stderr": frame.get("stderr") or {"path": "", "bytes": 0},
                "duration_ms": frame.get("duration_ms") or 1,
            }
            try:
                wire.write_frame(self._write_fd, settled)
            except wire.WireClosedError:
                raise SystemExit(0) from None
            except wire.FramingError:
                # The smallest frame was refused too; fall through to the
                # repair channel, which carries no request id at all.
                pass
            else:
                return
        message, _ = protocol.truncate(
            f"the runtime could not write its {event} frame: {failure}", 4096
        )
        try:
            wire.write_frame(
                self._write_fd, {"event": "protocol_error", "message": message}
            )
        except wire.WireClosedError:
            raise SystemExit(0) from None


class _RemoteValue:
    """A cell value produced in a worker, rendered by its original repr."""

    def __init__(self, text: str) -> None:
        """Keep the worker's repr text."""
        self._text = text

    @override
    def __repr__(self) -> str:
        """Return the worker's repr unchanged."""
        return self._text


class _RemoteCellError(Exception):
    """A cell error produced in a worker, carrying its rendered traceback."""


def main() -> int:
    """Run the runtime until its stream ends."""
    # fd 1 is the wire now, and a cell will redirect it. The duplicate is the
    # only handle on the stream that survives that, so it is taken first - and it
    # is the descriptor the bridge writes its `call` frames to, because a
    # capability call is a frame like any other and there is one writer.
    sys.stdout.flush()
    write_fd = os.dup(1)
    _bridge.attach(write_fd)
    ui.attach(write_fd)
    from automata_runtime.legacy_automata import attach_frame_fd  # noqa: PLC0415

    attach_frame_fd(write_fd)
    try:
        runtime = Runtime(write_fd)
    except StartupFailureError as refusal:
        # No frame: `ready` is what says this runtime serves, and this one will
        # not. The exit code and one line on stderr are the whole report the host
        # gets, which is why the sentence names the path or the directory that
        # made the decision - `automata-sandbox-exec`'s refusals travel the same way
        # and the kernel reads both.
        sys.stderr.write(f"automata_runtime: refused to start: {refusal}\n")
        sys.stderr.flush()
        return 2
    try:
        return runtime.serve()
    finally:
        # A pending call is told the stream is gone rather than waiting for an
        # answer that is never written.
        _bridge.close()
