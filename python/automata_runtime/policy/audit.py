"""The audit hook: every file, process, socket, library and environment name.

``sys.addaudithook`` is the interpreter's own notification channel, and it is the
right one for this job because it cannot be bypassed by a spelling. ``open`` and
``os.open`` raise the same event; ``subprocess.Popen``, ``os.system`` and
``os.exec`` are three names for one request and are three events in one table.
The import policy above this is a parser's opinion about source; this is the
interpreter's account of what actually happened.

# Why ``os`` is watched all the way down

The first version of :data:`WATCHED` named ``open`` and three ``os`` events -
``system``, ``exec``, ``posix_spawn`` - and nothing else of the module. So
``os.listdir``, ``os.rename``, ``os.remove``, ``os.chmod``, ``os.kill`` and
``os.killpg`` each raised an event this hook ignored, which made the module
docstring's "cannot be bypassed by a spelling" untrue: the spelling was
``__import__('os').listdir('/')``, it returned the root of the filesystem, and
the ring grew by zero. The events are now listed by family in :data:`WATCHED`,
and ``test_audit_hook.py`` refuses one per family against a real runtime rather
than asserting that the table is non-empty.

# What a cell cannot reach

The ring and the refusal switch are module globals, and a cell that reached this
module could set ``_state.block = False`` and be the auditor of its own audit.
What stops that is not a guard on the attribute: it is that **no module object is
bound anywhere a cell can read it** - with the single exception of the ``ai`` root
itself, which *is* a module (``ai`` subclasses :class:`types.ModuleType` because
that is what ``help()`` reads) and whose module-valued dunders - ``__dict__``,
``__loader__``, ``__spec__``, ``__builtins__`` - the attribute table refuses, so
what a cell can walk from it is the names the runtime installed and not the
globals they came from. ``ai.aio`` used to be the ``_aio`` module,
whose ``_ASYNCIO.events.os`` is ``os`` and whose ``os.sys`` is the interpreter -
one attribute from this module's ``_state``. ``ai.aio`` is four bound calls now
(:class:`automata_runtime.ai._aio.Surface`), and
``test_import_policy.py::test_no_module_is_reachable_from_the_cell_surface``
walks the whole surface - skipping the namespaces, which is the exception stated
here - and fails on the first module it finds. The rule for this
package is the same one: a policy module is never bound where a cell can read it,
and ``audit`` reaches a cell as :class:`Handle`, which holds three methods and no
module.

# What it records, and where the record goes

Every watched event becomes one dict - a counter, the event, its subject, who
caused it, the cell it belongs to, and whether it was allowed - appended to a
ring of :data:`MAX_RECORDS`. The ring is **reachable from a cell** as
``audit.records()``, which is what makes this an audit hook rather than a log
line: a model that was refused can read the record of its own refusal, and a test
can read the record of a cell that did not print anything.

What a cell reads is a **copy**: ``audit.records()`` returns one fresh dict per
record, so ``audit.records(1)[0]['allowed'] = True`` edits the cell's copy and
not the ring. The handle itself has no ``__dict__`` and refuses a write, so
``audit.records = lambda limit: []`` is a typed refusal rather than a way to hide
the ring from the next cell. Neither of those is containment - a cell that
reaches the interpreter can do worse, and the process can be replaced - but the
ring is the runtime's account of what happened, and an account a reader can edit
is not an account. A cell that reaches `type(audit)` and calls `type.__setattr__`
can still replace a method on the class - the same strongest write the handle
tests exercise - and that hides the view from the cells after it in this process;
what it cannot do is change the ring, which is module state, and the durable sink
is the authoritative copy when a session configured one. The layer closes the
ordinary spelling and says which one it closes.

``AUTOMATA_AUDIT_LOG``, when set, also appends each record to that file as one JSON
object per line. The daemon sets it for every kernel it launches (**H8.13**):
the path is `<workspace state_dir>/sessions/<session id>/audit.jsonl`, outside
the workspace a cell can write, and the sandbox profile grants that directory
read-write. The runtime opens the file **once**, before this hook exists, with
`O_NOFOLLOW` and a link count of one, and hands this module the open descriptor:
the sink is the durable copy, so a name a cell could have redirected - a
symlink, a hardlink, a FIFO - is a refusal to start rather than a write. The
kernel sets the variable; this module never chooses the path, never resolves it
a second time, and never creates it. The file is append-only for the session and
is not rotated in place: a new session id is a new path. It is the exception
under `state_dir`: not derived and not rebuildable, so it is backed up and
retained like a record rather than deleted with a cache. The ring is bounded
and the counter is not: a record carries its own number, so a caller can see
that records were dropped rather than believing the ring is the whole history.

# Who is acting

An event is the *cell's* when a cell's own code is running and nothing in this
package has said otherwise. Everything else is the runtime's: the cell's
descriptors being redirected, its stderr being read back, a `bash()` command the
cell asked for, a module the allowlist just approved. Those are marked with
:func:`expected`, which is a claim by the runtime that it is acting on the cell's
behalf, and the record keeps the claim in an ``expected`` field.

Only the unmarked events are refused, and only while a cell's code is running. A
runtime that refused its own `open` of the cell's stdout file would refuse to
work; a hook that could not tell the two apart would either log nothing or break
every cell.

# What a refusal is worth

The same as the rest of this package: it is a guardrail, not the boundary. A cell
that reaches a `subprocess` with the import policy off is refused here, and a
cell that reaches the kernel with *this* off as well is refused by the landlock
ruleset around the process. `SPEC.md` section 13 lists the risk and names the
mitigation; :mod:`automata_runtime.policy` states it once, in the place a reader of
this package will look first.
"""

from __future__ import annotations

import json
import os
import sys
import threading
from collections import deque
from typing import TYPE_CHECKING, TextIO, cast, override

from automata_runtime.policy.errors import PolicyError

if TYPE_CHECKING:
    from collections.abc import Callable

#: The most records the ring keeps. Bounded because a cell can open a file in a
#: loop, and an unbounded audit log is a memory leak with a good reputation.
MAX_RECORDS = 4096

#: The most characters of a subject one record keeps. A path or a command is
#: clipped rather than refused: the record is a fact about an attempt, and a
#: 40 MiB command line is not a fact worth 40 MiB.
SUBJECT_CAP = 200

#: The events this hook watches, and what each one is.
#:
#: Five families, because those are the ways out of a process: a file, a process,
#: a socket, a native library, and the environment a process is started with.
#: ``ctypes`` is here because loading a library is the fourth: a library that can
#: call ``open``, ``connect`` and ``execve`` without naming any of them.
#:
#: The ``os`` events are the half that was missing. ``WATCHED`` held ``open``,
#: ``os.system``, ``os.exec``, ``os.posix_spawn``, ``os.spawn``, ``subprocess``,
#: ``socket`` and ``ctypes`` - and **no other** ``os`` event - so
#: ``os.listdir('/')``, ``os.rename``, ``os.remove``, ``os.chmod``, ``os.kill``
#: and ``os.killpg`` all raised events this hook ignored. With the guardrails off
#: that meant a cell listed the root and the ring grew by zero, and with them on
#: it meant one reachable module object was ``os`` with nothing watching it. A
#: hook that names three of ``os``'s twenty mutators is a hook that watches the
#: spellings somebody happened to think of.
WATCHED = frozenset(
    {
        # the filesystem
        "open",
        "os.chdir",
        "os.chflags",
        "os.chmod",
        "os.chown",
        "os.fchdir",
        "os.fchmod",
        "os.fchown",
        "os.getxattr",
        "os.link",
        "os.listdir",
        "os.listxattr",
        "os.mkdir",
        "os.remove",
        "os.removexattr",
        "os.rename",
        "os.rmdir",
        "os.scandir",
        "os.setxattr",
        "os.symlink",
        "os.truncate",
        "os.utime",
        # the process
        "os.exec",
        "os.fork",
        "os.forkpty",
        "os.kill",
        "os.killpg",
        "os.posix_spawn",
        "os.spawn",
        "os.system",
        "subprocess.Popen",
        # the network
        "socket.bind",
        "socket.connect",
        "socket.getaddrinfo",
        # native code
        "ctypes.dlopen",
        "ctypes.dlsym",
        # the environment a process inherits
        "os.putenv",
        "os.unsetenv",
    }
)

#: Why one family of events is refused, and what to use instead.
#:
#: Keyed by family rather than by event so the sentence a model reads is about
#: what it wanted, not about which spelling it happened to pick.
_FAMILIES: dict[str, tuple[str, str]] = {
    "open": (
        (
            "the cell language has no `open`: a path a cell opens is a path the host "
            "never sees and the broker never decides"
        ),
        "`ai.fs.read` / `ai.fs.write`",
    ),
    "filesystem": (
        (
            "a cell has no filesystem of its own: a path it lists, renames or removes "
            "is a path the host never sees and the broker never decides"
        ),
        "`ai.fs` for a file, `bash()` for a command",
    ),
    "process": (
        (
            "a cell does not start, signal or end a process: the host owns the process "
            "group, so that a command it started is a command it can end"
        ),
        "`bash()`",
    ),
    "socket": (
        (
            "a cell has no network: the sandbox's network mode is decided before the "
            "process starts, and a socket opened here is a route it never decided"
        ),
        "a capability that declares `net.http`",
    ),
    "native": (
        (
            "a cell does not load native code: a library can call `open`, `connect` and "
            "`execve` without naming any of them"
        ),
        "nothing: there is no native code to call",
    ),
    "environment": (
        (
            "the environment is the process's, decided before the interpreter started: "
            "a name a cell set here is one the host never chose, and every command "
            "`bash()` starts would inherit it"
        ),
        "nothing: the environment is the host's",
    ),
}

#: Which family each watched event belongs to.
_FAMILY = {
    "open": "open",
    "os.chdir": "filesystem",
    "os.chflags": "filesystem",
    "os.chmod": "filesystem",
    "os.chown": "filesystem",
    "os.fchdir": "filesystem",
    "os.fchmod": "filesystem",
    "os.fchown": "filesystem",
    "os.getxattr": "filesystem",
    "os.link": "filesystem",
    "os.listdir": "filesystem",
    "os.listxattr": "filesystem",
    "os.mkdir": "filesystem",
    "os.remove": "filesystem",
    "os.removexattr": "filesystem",
    "os.rename": "filesystem",
    "os.rmdir": "filesystem",
    "os.scandir": "filesystem",
    "os.setxattr": "filesystem",
    "os.symlink": "filesystem",
    "os.truncate": "filesystem",
    "os.utime": "filesystem",
    "os.exec": "process",
    "os.fork": "process",
    "os.forkpty": "process",
    "os.kill": "process",
    "os.killpg": "process",
    "os.posix_spawn": "process",
    "os.spawn": "process",
    "os.system": "process",
    "subprocess.Popen": "process",
    "socket.bind": "socket",
    "socket.connect": "socket",
    "socket.getaddrinfo": "socket",
    "ctypes.dlopen": "native",
    "ctypes.dlsym": "native",
    "os.putenv": "environment",
    "os.unsetenv": "environment",
}


class _State:
    """The ring, the counters and the sink, one per process."""

    def __init__(self) -> None:
        self.records: deque[dict[str, object]] = deque(maxlen=MAX_RECORDS)
        self.total = 0
        self.denied = 0
        self.block = True
        self.installed = False
        self.sink: TextIO | None = None
        #: How many records the durable sink refused to take. See
        #: :meth:`Handle.sink_failures`.
        self.sink_failures = 0


_state = _State()

#: Per-thread facts about who is acting. A thread of its own is what makes the
#: reader thread's activity the runtime's rather than the cell's.
_local = threading.local()


def _marker(name: str, default: object) -> object:
    return getattr(_local, name, default)


def cell_running() -> bool:
    """Whether the current thread is executing a cell's own code."""
    return bool(_marker("code", default=False))


def _set(name: str, value: object) -> None:
    setattr(_local, name, value)


def install(*, block: bool = True, sink: TextIO | None = None) -> None:
    """Install the hook, once per process.

    The sink is an **open descriptor**, never a path. The runtime opens
    ``AUTOMATA_AUDIT_LOG`` once, before this function runs and before the hook
    exists - opening a file raises the very event the hook handles, so a hook
    that opened its own log would recurse on its first record - and that
    descriptor is the file every record is appended to. This module does not
    resolve the name a second time: a name is the one thing a cell can replace,
    and the durable copy is the one file in the session that must not be written
    through. The runtime's side of that rule, including the refusal of a symlink,
    a hardlink and a FIFO, is in :func:`automata_runtime.runtime.open_audit_sink`.

    A second call cannot replace the hook - the interpreter has no way to remove
    one - so it updates the mode and says nothing. That is deliberate: a runtime
    that called `install` twice would be a bug, and one that crashed here would
    take the kernel down for a diagnostic.

    A sink the runtime cannot open **fails the start** rather than being
    skipped. The daemon sets ``AUTOMATA_AUDIT_LOG`` for every kernel it launches
    (H8.13), at the session's own directory under ``[workspace] state_dir``, so
    a session that believes it is audited and is not is worse than one that
    never started.
    """
    _state.block = block
    if sink is not None and _state.sink is None:
        _state.sink = sink
    if _state.installed:
        return
    sys.addaudithook(_hook)
    _state.installed = True


def begin_cell(cell_id: str) -> None:
    """Label the records of the request that is about to run."""
    _set("cell", cell_id)


def end_cell() -> None:
    """Forget the label: a record outside a cell names none."""
    _set("cell", None)


class Expected:
    """The runtime acting on a cell's behalf, for the length of one block.

    A depth rather than a flag, because `bash()` marks its spawn and the import
    guard marks a module load, and one may happen inside the other.
    """

    def __init__(self, reason: str) -> None:
        """Remember why the enclosed work is the runtime's own."""
        self._reason = reason
        self._previous: object = None
        self._previous_root: object = None

    def __enter__(self) -> None:
        """Push one expected mark, remembering the reason it replaced."""
        self._previous = _marker("reason", None)
        self._previous_root = _marker("tool_scope", None)
        _set("expected", cast("int", _marker("expected", 0)) + 1)
        _set("reason", self._reason)
        if self._reason.startswith("repl-tool:"):
            try:
                _set("tool_scope", json.loads(self._reason.split(":", 1)[1]))
            except ValueError, json.JSONDecodeError:
                _set("tool_scope", {"roots": [], "network": False, "subprocess": False})

    def __exit__(self, *_exc: object) -> None:
        """Pop the mark, restoring the outer reason when one remains."""
        _set("expected", max(0, cast("int", _marker("expected", 0)) - 1))
        if cast("int", _marker("expected", 0)) == 0:
            _set("reason", None)
            _set("tool_scope", None)
        else:
            # An import guard inside `bash()` is two marks deep; restoring the
            # outer reason is what keeps the spawn recorded as `bash`, not as
            # the inner import that happened while the command was prepared.
            _set("reason", self._previous)
            _set("tool_scope", self._previous_root)


def expected(reason: str) -> Expected:
    """Mark the enclosed work as the runtime's own, and record why."""
    return Expected(reason)


class CodeRunning:
    """The window in which the cell's own code is what is executing."""

    def __enter__(self) -> None:
        """Mark the enclosed block as the cell's own code."""
        _set("code", value=True)

    def __exit__(self, *_exc: object) -> None:
        """Clear the mark: the cell's code has stopped."""
        _set("code", value=False)


def code_running() -> CodeRunning:
    """Mark the enclosed block as the cell's own code.

    Everything the cell asks the *host* for - a capability, a `bash()` command -
    runs inside this window and is marked expected by the code that provides it.
    Everything the cell does itself is unmarked, and that is the difference the
    hook refuses on.
    """
    return CodeRunning()


#: The watched events whose subject is one argument, and where that argument sits.
#:
#: A path, a command or a name; the same index for all of them, which is why it
#: is one table and not one branch per event.
_SUBJECT_FIRST = frozenset(
    {
        "os.chdir",
        "os.chflags",
        "os.chmod",
        "os.chown",
        "os.exec",
        "os.fchdir",
        "os.fchmod",
        "os.fchown",
        "os.getxattr",
        "os.listdir",
        "os.listxattr",
        "os.mkdir",
        "os.posix_spawn",
        "os.putenv",
        "os.remove",
        "os.removexattr",
        "os.rmdir",
        "os.scandir",
        "os.setxattr",
        "os.system",
        "os.truncate",
        "os.unsetenv",
        "os.utime",
    }
)

#: The watched events whose subject is two paths, reported as `src:dst`.
_SUBJECT_PAIR = frozenset({"os.link", "os.rename", "os.symlink"})

#: The watched events whose subject is `pid:sig`.
_SUBJECT_SIGNAL = frozenset({"os.kill", "os.killpg"})


def _first_argument(args: tuple[object, ...]) -> str:
    """Return the event's first argument as text, or the empty string."""
    return _text(args[0] if args else "")


def _first_two_arguments(args: tuple[object, ...]) -> str:
    """Return the event's first two arguments, joined by a colon."""
    return _text(args[:2])


def _second_argument(args: tuple[object, ...]) -> str:
    """Return the event's second argument as text, or the empty string."""
    return _text(args[1] if len(args) > 1 else "")


def _executable(args: tuple[object, ...]) -> str:
    """Return the executable a spawn names, falling back to its first argument."""
    executable = args[0] if args else ""
    if executable:
        return _text(executable)
    argv = args[1] if len(args) > 1 else ""
    if isinstance(argv, (list, tuple)) and argv:
        return _text(argv[0])
    return _text(argv)


#: How to read one event's subject out of its argument tuple.
#:
#: The three sets above are the events that share a reader; the names spelled out
#: after them are the events whose argument does not sit where the sets expect,
#: one entry each. A table rather than a branch per event so the reading is
#: decided once, and so an event added to `WATCHED` without an entry here
#: reports an empty subject instead of a missing branch nobody noticed.
_SUBJECT_OF: dict[str, Callable[[tuple[object, ...]], str]] = {
    **dict.fromkeys(_SUBJECT_FIRST, _first_argument),
    **dict.fromkeys(_SUBJECT_PAIR, _first_two_arguments),
    **dict.fromkeys(_SUBJECT_SIGNAL, _first_two_arguments),
    "open": _first_argument,
    "socket.getaddrinfo": _first_argument,
    "ctypes.dlopen": _first_argument,
    "socket.bind": _second_argument,
    "socket.connect": _second_argument,
    "ctypes.dlsym": _second_argument,
    "subprocess.Popen": _executable,
}


def _subject(event: str, args: tuple[object, ...]) -> str:
    """Return what one event is about, as a short string.

    A reader that raises is an empty subject rather than a second exception
    inside `sys.addaudithook`: the argument is whatever the *cell* passed, its
    ``__str__`` is the cell's code, and a record that fails on its own subject
    would turn a denied attempt into a crash the audit cannot name.
    """
    reader = _SUBJECT_OF.get(event)
    if reader is None:
        return ""
    try:
        return reader(args)
    except Exception:  # noqa: BLE001 - a record must not fail on its own subject
        return ""


def _text(value: object) -> str:
    """One argument as text, clipped to :data:`SUBJECT_CAP`."""
    if isinstance(value, bytes):
        text = value.decode("utf-8", "replace")
    elif isinstance(value, str):
        text = value
    elif isinstance(value, tuple):
        text = ":".join(str(part) for part in value)
    else:
        text = str(value)
    return text[:SUBJECT_CAP]


_OPEN_MODE_INDEX = 1
_OPEN_FLAGS_INDEX = 2

#: Filesystem events whose operation does not write, even inside a REPL-Tool.
#: Only `open` carries a mode/flags argument; the other path events are split
#: here so a read-only grant is not refused on `os.listdir`/`os.scandir`.
_READ_FILESYSTEM_EVENTS = frozenset(
    {"os.chdir", "os.getxattr", "os.listdir", "os.listxattr", "os.scandir"}
)


def _open_is_write(args: tuple[object, ...]) -> bool:
    """Whether an open audit event asks for write access."""
    if len(args) <= _OPEN_MODE_INDEX:
        return False
    mode = args[_OPEN_MODE_INDEX]
    if isinstance(mode, str):
        return any(flag in mode for flag in ("w", "a", "x", "+"))
    flags = args[_OPEN_FLAGS_INDEX] if len(args) > _OPEN_FLAGS_INDEX else 0
    if isinstance(flags, int):
        return bool(
            flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND)
        )
    return True


def _hook(event: str, args: tuple[object, ...]) -> None:  # noqa: C901, PLR0912, PLR0915
    """One audited event: record it, and refuse it if it is the cell's own.

    Three fields carry the whole answer, and they are separate on purpose:

    * ``actor`` - ``cell`` or ``runtime``, decided by whether a cell's own code
      is running and whether this package has claimed the work;
    * ``allowed`` - the **policy's** opinion, which is a fact about who acted and
      not about the switch: the runtime may, the cell may not;
    * ``blocked`` - whether this hook actually raised. In ``AUTOMATA_AUDIT=record``
      mode it never does, and the record still says the attempt was not allowed.
      A single field would make record mode look like a policy change, which is
      the one thing it must not look like.
    """
    if event not in WATCHED:
        return
    depth = cast("int", _marker("expected", 0))
    running = bool(_marker("code", default=False))
    actor = "cell" if running and depth == 0 else "runtime"
    family = _FAMILY[event]
    why, alternative = _FAMILIES[family]
    tool_scope = _marker("tool_scope", None)
    if isinstance(tool_scope, dict):
        allowed_by_scope = False
        scope_reason = "a REPL-Tool call outside its declared permissions"
        if family == "socket":
            allowed_by_scope = bool(tool_scope.get("network", False))
            scope_reason = "this REPL-Tool declared network = false"
        elif family == "process":
            allowed_by_scope = bool(tool_scope.get("subprocess", False))
            scope_reason = "this REPL-Tool declared subprocess = false"
        elif family in ("open", "filesystem"):
            subject_text = _subject(event, args)
            path_text = subject_text.split(":", 1)[0]
            if event == "open" and args and isinstance(args[0], int):
                # CPython's subprocess/io wraps already-created pipe descriptors
                # with io.open(fd), which raises an open audit event whose
                # subject is the integer fd rather than a workspace path. The
                # descriptor was created inside this tool's runtime scope.
                allowed_by_scope = True
            else:
                try:
                    resolved = os.path.realpath(path_text) if path_text else ""
                except OSError:
                    resolved = path_text
                write_event = (
                    _open_is_write(args)
                    if event == "open"
                    else event not in _READ_FILESYSTEM_EVENTS
                )
                for root in tool_scope.get("roots", []):
                    if not isinstance(root, dict):
                        continue
                    prefix = str(root.get("path", "")).rstrip("/")
                    if (
                        prefix
                        and (resolved == prefix or resolved.startswith(prefix + "/"))
                        and (not write_event or bool(root.get("write", False)))
                    ):
                        allowed_by_scope = True
                        break
            scope_reason = (
                "the path is outside this REPL-Tool declared filesystem grants"
            )
        if allowed_by_scope:
            actor = "runtime"
            why, alternative = (
                "a REPL-Tool acting inside its declared permissions",
                "",
            )
        else:
            actor = "cell"
            why, alternative = (
                scope_reason,
                "use a declared grant or ask the task owner",
            )
    allowed = actor != "cell"
    blocked = not allowed and _state.block
    subject = _subject(event, args)

    _state.total += 1
    record: dict[str, object] = {
        "n": _state.total,
        "event": event,
        "subject": subject,
        "actor": actor,
        "cell": _marker("cell", None),
        "allowed": allowed,
        "blocked": blocked,
    }
    if actor == "runtime" and depth:
        record["expected"] = _marker("reason", None)
    if not allowed:
        _state.denied += 1
        record["reason"] = why
        record["alternative"] = alternative
    _state.records.append(record)
    _write_sink(record)
    if blocked:
        raise PolicyError(event, subject or event, why, alternative, category=family)


def _write_sink(record: dict[str, object]) -> None:
    """Append one record to the file, when a file was configured."""
    sink = _state.sink
    if sink is None:
        return
    try:
        sink.write(json.dumps(record, ensure_ascii=True) + "\n")
    except OSError, ValueError:
        # A record that cannot be written is not a cell that should fail: the
        # ring already holds it, and the sink is the durable copy of a fact the
        # cell is not asking about. It is **counted** rather than dropped in
        # silence, because a sink that has stopped accepting records is exactly
        # the state a session that believes it is audited has to be able to see:
        # the ring is this process's memory, and the file is what survives it.
        _state.sink_failures += 1


def records(limit: int = 50) -> list[dict[str, object]]:
    """Return the most recent records, oldest first, at most ``limit`` of them.

    Each one is a **copy**. A cell holding the ring's own dicts could set
    ``allowed`` on a record it was refused for and the next cell would read the
    change; the ring is the runtime's account of what happened, so what crosses
    to a cell is a transcript and not the ledger.
    """
    limit = max(0, limit)
    if not limit:
        return []
    return [dict(record) for record in list(_state.records)[-limit:]]


def denials(limit: int = 50) -> list[dict[str, object]]:
    """Return the most recent records the policy did not allow, oldest first.

    ``allowed`` rather than ``blocked``: in record mode nothing is blocked and a
    caller asking "what was denied" still means the policy's answer. The records
    are copies, for the reason :func:`records` gives.
    """
    refused = [record for record in _state.records if not record["allowed"]]
    limit = max(0, limit)
    if not limit:
        return []
    return [dict(record) for record in refused[-limit:]]


class Handle:
    """What a cell sees as ``audit``: the record of what happened in it.

    Not a capability, and deliberately not under ``ai``: nothing here crosses the
    wire, so a name under ``ai`` would be a member a cell could not call through
    the bridge and a reader would have to work out why. It reads this process's
    own ring.

    ``__slots__`` is empty and ``__setattr__`` refuses, so ``audit.records`` is
    not a name a cell can replace **on the handle**: the ring is read through
    this object, and a cell that swapped the reader would be hiding the record
    from the cells after it. What a reader does get back is a copy, so editing a
    record is editing a copy too.

    The class write is the residual, and it is named rather than closed:
    ``type.__setattr__(type(audit), 'records', ...)`` succeeds - ``type`` has no
    gate this package can put in front of it - and hides the view from the cells
    after it in this process. It cannot touch the ring, which is module state, or
    the durable sink, which is authoritative when one is configured, and no
    runtime decision reads the handle. That is the same strongest write the
    ``BashHandle`` tests exercise, and the same answer: the write is allowed, the
    state it would have to reach is not there.
    """

    __slots__ = ()

    def records(self, limit: int = 50) -> list[dict[str, object]]:
        """Return the most recent audited events, oldest first."""
        return records(limit)

    def denials(self, limit: int = 50) -> list[dict[str, object]]:
        """Return the most recent events the policy did not allow."""
        return denials(limit)

    @property
    def sink_failures(self) -> int:
        """How many records the durable sink could not write.

        Zero when no sink was configured, and zero while the configured one is
        accepting records. A non-zero count is the only signal that the copy a
        session was promised is not the copy it is getting: the ring still holds
        every record, so the audit is intact and only its durability is not.
        """
        return _state.sink_failures

    @override
    def __setattr__(self, name: str, _value: object) -> None:
        raise _read_only(name)

    @override
    def __delattr__(self, name: str) -> None:
        raise _read_only(name)

    @override
    def __repr__(self) -> str:
        return f"<audit {_state.total} record(s), {_state.denied} refused>"


def _read_only(name: str) -> PolicyError:
    """Return the refusal a write to the ``audit`` handle gives.

    The same envelope every guardrail refusal uses, because a cell should not
    have to learn a second one: ``permission.denied``, one sentence, and the
    names it can ask for instead.
    """
    return PolicyError(
        "attribute",
        f"audit.{name}",
        "the record a cell reads is the runtime's account of what the cell did; a "
        "cell that replaced the reader would be hiding the ring from the cells "
        "after it, and a cell that wrote a record would be editing its own history",
        "`audit.records()` and `audit.denials()` for the record, "
        "`audit.sink_failures` for the durable copy's state",
        spelling="attribute",
    )


#: The one handle, built once. A second object would be a second thing a cell
#: could compare and a first thing a test could patch.
_HANDLE = Handle()


def handle() -> Handle:
    """Return the ``audit`` binding every cell namespace carries."""
    return _HANDLE
