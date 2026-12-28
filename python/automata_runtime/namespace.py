"""The namespace: one dict of names, executed cell by cell.

A cell is Python source, and the namespace is the only thing that persists
between cells. Three decisions live here.

* **The namespace is a plain dict, not ``__main__``.** A cell that binds ``sys``
  or ``main`` must not be able to shadow the runtime's own globals, and the
  runtime's functions close over its module's dict. So a cell gets a dict of its
  own, with ``__builtins__`` in it, plus the names this package installs
  (:data:`RUNTIME_NAMES`, which is ``ai``, ``bash``, ``audit`` and ``ui``) and
  nothing else. None is imported: ``ai`` is the one capability surface, ``bash``
  is the background-command handle, ``audit`` is the record of what the cell did
  and ``ui`` is the display channel, all bound rather than imported because R2.9
  takes ``import`` out of the cell language, and a surface a cell has to find is
  a surface it can fail to find.
* **The cell language is an allowlist, and it is checked twice.** The AST walk in
  :mod:`automata_runtime.policy.ast_check` refuses a module, a name or an attribute
  before the cell compiles; the ``__builtins__`` dict comes from
  :mod:`automata_runtime.policy.builtins` and holds no ``open``, ``eval`` or
  ``exec``; the audit hook records and refuses what both missed. Those are
  guardrails - `docs/permissions.md` says what the boundary is - and the cell
  language being small is a fact about this dict and not a claim about
  containment.
* **The last expression is the cell's value.** ``exec`` alone returns nothing, so
  a trailing expression statement is compiled on its own and evaluated, which is
  what every REPL does and what makes ``1 + 1`` answer ``2`` instead of silence.
* **A cell's file descriptors are files.** ``execute`` frame carries the two
  paths; the cell's fd 1 and fd 2 are redirected onto them for the duration and
  restored afterwards, so a cell's bytes never travel on the wire. The restore is
  in a ``finally``: a cell that raises or is interrupted still gives the
  interpreter its own descriptors back.
"""

from __future__ import annotations

import os
import sys
from contextlib import suppress
from pathlib import Path
from typing import TYPE_CHECKING, Self, cast, override

from automata_runtime import policy, wire
from automata_runtime.ai import install as _install_ai
from automata_runtime.interrupt import CellInterrupted
from automata_runtime.show import ContextOptions, Diff, Table, Target, Tree, show
from automata_runtime.ui import install as _install_ui

if TYPE_CHECKING:
    import ast
    from types import CodeType

#: The filename every cell is compiled under, so a traceback says `<cell>`.
CELL_FILENAME = "<cell>"

#: Names the runtime installs in every cell namespace.
#:
#: They are the runtime's, not the model's: a snapshot neither carries them nor
#: reports them as omitted, because "the model bound this and it could not
#: travel" is a different fact from "the runtime provides this". A restore leaves
#: them in place for the same reason a restore leaves ``__builtins__`` in place.
#:
#: All four are bound rather than imported, and all four are handles on live
#: state: ``ai`` on this process's frame stream, ``bash`` on a process group,
#: ``audit`` on the record of what this cell did, and ``ui`` on the same frame
#: stream through a different frame. A snapshot that carried any of them would
#: carry a dead file descriptor or a dead pid into the next interpreter, and
#: ``audit`` would carry a ring that is the old process's.
RUNTIME_NAMES = (
    "ai",
    "automata",
    "audit",
    "ui",
    "show",
    "Target",
    "ContextOptions",
    "Diff",
    "Table",
    "Tree",
)


class _AutomataProxy:
    """Lazy cell binding for the canonical pre-bound `automata` package."""

    __slots__ = ()

    def __getattr__(self, name: str) -> object:
        from automata_runtime.automata_api import get_root  # noqa: PLC0415
        from automata_runtime.policy import audit  # noqa: PLC0415

        with audit.expected("import"):
            return getattr(get_root(), name)

    @override
    def __dir__(self) -> list[str]:
        from automata_runtime.automata_api import get_root  # noqa: PLC0415
        from automata_runtime.policy import audit  # noqa: PLC0415

        with audit.expected("import"):
            return dir(get_root())

    @override
    def __repr__(self) -> str:
        return "<automata pre-bound namespace>"


_AUTOMATA = _AutomataProxy()

#: The package directory, used to strip the runtime's own frames from a
#: traceback: a model reading one wants the line in the cell, not in here.
_PACKAGE_DIR = Path(__file__).resolve().parent

#: The names the runtime itself puts in every cell namespace.
#:
#: One set, derived from :data:`RUNTIME_NAMES` rather than restated: two lists of
#: "names the runtime installs" would be two things to forget to update, and the
#: merge that produced this file had exactly that bug. All three are handles on
#: live state - the frame stream, a process group, a record ring - so a snapshot
#: that carried one would carry a dead descriptor into the next interpreter, and
#: one that cleared it on restore would leave a cell with no way to call anything.
RUNTIME_BINDINGS = frozenset(RUNTIME_NAMES)


def new_namespace(*, guardrails: bool = True) -> dict[str, object]:
    """Build a fresh cell namespace.

    ``__builtins__`` is a **dict**, not the ``builtins`` module, and that is the
    mechanism the cell language rests on: a name the dict does not hold does not
    exist in the cell, whatever the interpreter has. The dict comes from
    :func:`automata_runtime.policy.cell_builtins`, which builds it from a written list
    and refuses the rest with a sentence naming what to use instead.

    ``guardrails=False`` is the diagnostic switch
    :mod:`automata_runtime.policy` documents: the interpreter's own builtins, so a
    test can attempt the escape the policy would refuse and show what stops it.
    It changes what the cell may *write*, never what the process may *reach* -
    the landlock ruleset around this process is unaffected by it, which is the
    one thing that switch exists to demonstrate.
    """
    table = policy.cell_builtins() if guardrails else policy.raw_builtins()
    return {
        "__name__": "__cell__",
        "__doc__": None,
        "__builtins__": table,
        "ai": _install_ai(),
        "automata": _AUTOMATA,
        "audit": policy.handle(),
        "ui": _install_ui(),
        "show": show,
        "Target": Target,
        "ContextOptions": ContextOptions,
        "Diff": Diff,
        "Table": Table,
        "Tree": Tree,
    }


def is_internal(name: str) -> bool:
    """Whether ``name`` belongs to the interpreter rather than to the model.

    Dunder entries are the interpreter's bookkeeping, and the names in
    :data:`RUNTIME_BINDINGS` are its own surface. A snapshot neither writes them
    nor clears them, which is why a restore leaves ``__builtins__``, ``ai``,
    ``bash`` and ``audit`` alone.
    """
    return name in RUNTIME_BINDINGS or (name.startswith("__") and name.endswith("__"))


def is_runtime_name(name: str) -> bool:
    """Whether ``name`` is one the runtime installs, such as ``bash``."""
    return name in RUNTIME_NAMES


def is_carried(name: str) -> bool:
    """Whether ``name`` is the model's, and therefore travels in a snapshot.

    Two things are not the model's: the interpreter's dunders and the names this
    package installs. Both stay out of the payload and out of the ``omitted``
    list, because the list is a report about what the *model* would lose.
    """
    return not is_internal(name) and not is_runtime_name(name)


def _loads_at_run(tree: ast.Module) -> tuple[str, ...]:
    """Return the names the cell's own statements load, sorted and unique.

    The read half of the namespace delta (:mod:`automata_runtime.delta`), read from
    the AST :func:`compile_cell` has already parsed so it costs no second parse.

    This is not ``ast.walk``, because a name is not read by being mentioned. A
    `def`, a `lambda` and a generator expression's body are **deferred**: they
    run when something calls or iterates them, so a name that appears only there
    is not in this set. What the definition itself runs *is* in it - the
    decorators, the default values, the annotations and the iterable a generator
    expression is built from - which is why the walk skips one field of a node
    rather than the whole node.

    **This set is syntactic, and it is a known under-approximation.** A name on
    a branch that never executed is still in it, because it is a load in the
    source; a name loaded by a deferred body is not in it even when this same
    cell calls or iterates that body. ``total = sum(helper() for _ in range(1))``
    loads ``helper`` while the cell runs and reports nothing. Telling those two
    apart needs a call graph, and the delta promises none, so the omission is
    named in ``crates/automata-kernel/PROTOCOL.md`` rather than guessed at here. An
    augmented assignment is not a load either: ``x += 1`` compiles to a
    ``Store`` target, so an earlier ``x`` is not reported.
    """
    import ast  # noqa: PLC0415 - the ready path pays for no parser

    found: set[str] = set()
    pending: list[ast.AST] = [tree]
    while pending:
        node = pending.pop()
        if isinstance(node, ast.Name):
            if isinstance(node.ctx, ast.Load):
                found.add(node.id)
            continue
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
            # Every field but `body` runs at the definition.
            pending.extend(
                child
                for field, value in ast.iter_fields(node)
                if field != "body"
                for child in (value if isinstance(value, list) else [value])
                if isinstance(child, ast.AST)
            )
            continue
        if isinstance(node, ast.GeneratorExp):
            # The outermost iterable is evaluated when the generator is created;
            # the element, the filters and the later iterables are not.
            if node.generators:
                pending.append(node.generators[0].iter)
            continue
        pending.extend(ast.iter_child_nodes(node))
    return tuple(sorted(found))


def compile_cell(
    code: str, *, guardrails: bool = True
) -> tuple[CodeType | None, CodeType | None, tuple[str, ...]]:
    """Split a cell into the statements to run and the expression to evaluate.

    Returns ``(body, expression, loads)``, either code object of which may be
    ``None``. ``loads`` is the names the cell's own statements load, once each
    and sorted: it is the read half of the namespace delta
    (:mod:`automata_runtime.delta`), and it is taken from the AST this function has
    already parsed rather than by parsing the source a second time. It is a
    **syntactic** set rather than a record of what ran - a name on a branch that
    never executed is in it, and a deferred body this cell runs is not - and
    :func:`_loads_at_run` names both omissions. It is collected before the
    trailing expression is split off, so the value a cell ends with counts as
    something it loads.

    The AST check runs here, between the parse and the compile, so a cell that
    names a refused module, a refused builtin or a refused attribute runs no line
    at all: the refusal is raised from this function with the line number, and
    the caller turns it into the cell's `done` frame the same way it turns a
    raise into one.

    ``ast`` and :mod:`automata_runtime.policy.ast_check` are imported here rather than
    at module scope because both are on the runtime's startup path otherwise, and
    the startup path ends at `ready`: a session that has not run a cell has no use
    for a parser.

    ``guardrails=False`` skips the check. It is the diagnostic switch
    :mod:`automata_runtime.policy` documents, and it is here rather than in a caller
    so that the two halves of one decision - what the cell may say, and what it
    may reach - are made in one place.
    """
    import ast  # noqa: PLC0415 - the ready path pays for no parser

    tree = ast.parse(code, filename=CELL_FILENAME, mode="exec")
    if guardrails:
        from automata_runtime.policy import ast_check  # noqa: PLC0415 - see above

        ast_check.validate(tree)
    # Every name the cell's own statements load, before the trailing expression
    # is split off, so a cell whose last line is `helper(x)` loads both. `Store`
    # is the other half of the delta and is read from the namespace, not here.
    loads = _loads_at_run(tree)
    expression = None
    if tree.body and isinstance(tree.body[-1], ast.Expr):
        last = cast("ast.Expr", tree.body.pop())
        wrapper = ast.Expression(body=last.value)
        ast.fix_missing_locations(wrapper)
        expression = compile(wrapper, CELL_FILENAME, "eval")
    body = compile(tree, CELL_FILENAME, "exec") if tree.body else None
    return body, expression, loads


def execute(
    namespace: dict[str, object],
    code: str,
    *,
    guardrails: bool = True,
    reads: list[str] | None = None,
) -> object | None:
    """Run one cell in ``namespace`` and return its value, if it had one.

    Raises whatever the cell raised: the caller turns an exception into a typed
    ``done`` frame, and a bare error string never travels. A guardrail refusal is
    one of those exceptions, and it is a ``CapabilityError`` so the caller's
    existing path carries it unchanged.

    ``reads`` is the collector the caller owns. The cell's value is this
    function's return, so the names the cell loaded come back through the list
    the caller passed rather than as a second return value - a tuple return
    would make every caller that only wants the value unwrap one.

    # The two windows, and why they are here

    The compile is the **runtime's** work: it parses, it walks the AST, and it
    imports the modules that do both - on the first cell, so a session that never
    runs one never pays for a parser. The audit hook would otherwise record the
    module file being opened as the cell's own ``open``, which is the one thing
    the hook must not do: a guardrail that refuses its own bookkeeping is a
    guardrail that refuses every cell.

    The run is the **cell's** work, and that is the window the hook refuses on.
    Everything the cell asks the host for is marked expected by the code that
    provides it - ``bash()`` for a command, the import guard for a module - so an
    unmarked event here is the cell's own and nothing else's.
    """
    # Every allowlisted module is loaded here, on the first cell path, before
    # any cell line runs. The import policy decides on a name; the import system
    # decides on a path, and the path includes the directory a cell's own
    # `bash()` can write. Loading the list once makes a cell's import of one a
    # `sys.modules` lookup. It is not on the `ready` path because the list costs
    # about a hundred milliseconds, and `ready` is a deadline. The runtime's own
    # lazy modules are loaded in the same window for the same reason: a cell
    # must not be able to replace `traceback` or `dill` by writing a file.
    with policy.audit.expected("import"):
        policy.imports.preload()
        policy.imports.preload_runtime()
    with policy.audit.expected("compile"):
        body, expression, loaded = compile_cell(code, guardrails=guardrails)
    if reads is not None:
        reads.extend(loaded)
    with policy.audit.code_running():
        if body is not None:
            exec(body, namespace)  # noqa: S102 - running the cell is the runtime
        if expression is None:
            return None
        return eval(expression, namespace)  # noqa: S307 - compiled by compile_cell


def result_text(value: object) -> str | None:
    """Render the value as the frame carries it, or ``None`` when there is nothing.

    ``repr`` rather than ``str``: a cell that ends in ``'x'`` should answer
    ``'x'``, which is what tells a reader it was a string and not the name of
    one.
    """
    if value is None:
        return None
    try:
        return repr(value)
    except Exception:  # noqa: BLE001 - a repr must not fail the cell
        return f"<unrepresentable {wire.type_name(value)}>"


def format_traceback(error: BaseException) -> str:
    """Format the cell's traceback, with the runtime's own frames removed.

    The interpreter calls ``execute``, so an unfiltered traceback would open with
    two frames of this package. Those say nothing about the cell and push the
    line the model needs off the top of the text.

    ``traceback`` is imported here rather than at module scope: it pulls in
    ``inspect``, ``dataclasses`` and ``re``, and a runtime that has not raised
    anything has no use for any of them.
    """
    import traceback  # noqa: PLC0415 - a runtime that has not raised has no use

    tb = error.__traceback__
    while tb is not None and _is_runtime_frame(tb.tb_frame.f_code.co_filename):
        tb = tb.tb_next
    return "".join(traceback.format_exception(type(error), error, tb))


def _is_runtime_frame(filename: str) -> bool:
    return Path(filename).resolve().is_relative_to(_PACKAGE_DIR)


class UnpinnedDirectoryError(RuntimeError):
    """The cell directory was already dropped, so there is no fd to report.

    A ``RuntimeError`` still, because that is what this raise has always been:
    the caller asked for a descriptor after the redirect was unwound, which is a
    bug in the caller rather than a condition of the workspace.
    """

    def __init__(self) -> None:
        """Carry the one message, so the raise site does not spell it."""
        super().__init__("the cell directory is not pinned")


class Redirect:
    """fd 1 and fd 2 pointed at two files, for the length of one cell.

    Entered with the interrupt signal masked (see
    :class:`automata_runtime.interrupt.MaskedInterrupts`), because a raise between the
    two ``dup2`` calls would leave the interpreter's own descriptors behind
    without a ``with`` to restore them. :meth:`__enter__` undoes its own half of
    the setup anyway, so a failure that is not a cancellation leaks nothing.

    The two descriptors **stay open until the cell is over**, and the byte count
    and stderr text the ``done`` frame reports are read from them, not from the
    paths. A path read after a cell is a read of whatever the cell left there: a
    cell that replaced ``out/<n>/stderr.txt`` with a symlink to a secret had the
    runtime reopen it and send the target's bytes as a notice under the
    runtime's name. The descriptor is the file the host created; the path is a
    name the cell owns.

    The **cell directory** is pinned the same way, at install time. A cell owns
    ``out/<n>`` itself: it can rename the directory and leave a symlink at the
    old name, and a ``result.txt`` path derived from ``stdout_path`` after the
    cell would then be written through the link. The directory descriptor is
    opened before the cell's first line and kept until the ``done`` frame has
    been built, and :meth:`Redirect.write_result` creates the file relative to
    it, so the write lands beside the descriptors whatever the name now means.

    **The install window is a residual.** The parent path is opened by name
    here, before the cell's first line, so a background command a *previous*
    cell left running can rename ``out/<n>`` and leave a link at the name
    between the host's create and this open. The descriptors then point at
    whatever the link names. Under the kernel profile an outside target is
    refused by landlock, and the host reads its own pinned files for the
    report, so the consequence is a cell whose output files are not the ones
    it reports - a self-DoS - rather than a write outside the workspace.
    Closing it needs the host's descriptor passed over the wire, which this
    protocol does not carry.
    """

    def __init__(
        self,
        stdout_path: str,
        stderr_path: str,
        notice_cap: int = 4096,
        *,
        keep_directory: bool = False,
    ) -> None:
        """Hold the two paths and leave every descriptor unopened until entry."""
        self._stdout_path = stdout_path
        self._stderr_path = stderr_path
        self._notice_cap = notice_cap
        #: Whether the directory outlives `__exit__`. `_serve_execute` sets it
        #: because the `done` frame is built after the redirect is unwound;
        #: every other user gets the directory closed with the handles.
        self._keep_directory = keep_directory
        self._saved: tuple[int, int] | None = None
        #: The two descriptors the cell's fd 1 and fd 2 were pointed at, held
        #: until :meth:`__exit__` has read what they hold.
        self._handles: tuple[int, int] | None = None
        #: The cell directory, held open until :meth:`close` so the result file
        #: is created through the inode rather than the name the cell can move.
        self._directory: int | None = None
        #: What the files held, read from the descriptors before they closed.
        self.stdout_bytes = 0
        self.stderr_bytes = 0
        self.stderr_text = ""

    @property
    def stdout_path(self) -> str:
        """The path the host named for this cell's fd 1."""
        return self._stdout_path

    @property
    def stderr_path(self) -> str:
        """The path the host named for this cell's fd 2."""
        return self._stderr_path

    def __enter__(self) -> Self:
        """Point fd 1 and fd 2 at the cell's files, and pin the cell directory."""
        _flush_standard_streams()
        saved_one = os.dup(1)
        try:
            saved_two = os.dup(2)
        except BaseException:
            os.close(saved_one)
            raise
        self._saved = (saved_one, saved_two)
        handles: list[int] = []
        try:
            self._directory = os.open(
                str(Path(self._stdout_path).parent),
                os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC,
            )
            for fd, path in ((1, self._stdout_path), (2, self._stderr_path)):
                handle = os.open(
                    path, os.O_RDWR | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o644
                )
                handles.append(handle)
                os.dup2(handle, fd)
        except BaseException:
            # A `with` does not call `__exit__` when `__enter__` raises, so a
            # setup that stopped halfway is undone here or nowhere: fd 1 would
            # stay on the cell's file and the saved pair would stay open, and
            # every later cell would save and restore the stale descriptor.
            # The signal is masked around this call (see
            # `automata_runtime.interrupt.MaskedInterrupts`), so the raise is a
            # failure rather than a cancellation - and it is undone anyway.
            for handle in handles:
                with suppress(OSError):
                    # Already closed by the dup2 that failed, or never opened.
                    os.close(handle)
            self.__exit__(None, None, None)
            self.close()
            raise
        self._handles = (handles[0], handles[1])
        return self

    @property
    def directory_fd(self) -> int:
        """The cell directory pinned before the cell ran."""
        if self._directory is None:
            raise UnpinnedDirectoryError
        return self._directory

    def result_path(self, name: str = "result.txt") -> str:
        """Where ``name`` beside the cell's output is, as the frame reports it.

        The path is read back from the pinned descriptor, so a cell that renamed
        its directory gets a truthful path to where the bytes landed. A
        directory that no longer has a name reports the name it had: the host
        then refuses the claim, which is the honest answer for a cell that
        destroyed its own artifact tree.
        """
        try:
            directory = str(Path(f"/proc/self/fd/{self.directory_fd}").readlink())
        except OSError:
            directory = str(Path(self._stdout_path).parent)
        deleted = " (deleted)"
        directory = directory.removesuffix(deleted)
        return str(Path(directory) / name)

    def write_result(self, text: str, name: str = "result.txt") -> str:
        """Create ``name`` in the pinned directory and write ``text`` to it.

        ``dir_fd`` is the whole fix: the entry is unlinked relative to the
        directory the host created, and recreated ``O_EXCL | O_NOFOLLOW``
        relative to it too, so a symlink or hardlink the cell leaves at the name
        loses the entry rather than the target, and a directory the cell renames
        does not re-aim the write.
        """
        with suppress(FileNotFoundError):
            os.unlink(name, dir_fd=self.directory_fd)
        fd = os.open(
            name,
            os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
            0o600,
            dir_fd=self.directory_fd,
        )
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(text)
        return self.result_path(name)

    def close(self) -> None:
        """Drop the pinned directory, after the ``done`` frame has been built."""
        directory, self._directory = self._directory, None
        if directory is not None:
            with suppress(OSError):
                os.close(directory)

    def __exit__(self, *_exc: object) -> None:
        """Read what the cell wrote and put fd 1 and fd 2 back."""
        saved, self._saved = self._saved, None
        if saved is None:
            return
        try:
            _restore_standard_fds(saved)
        finally:
            handles, self._handles = self._handles, None
            if handles is not None:
                self.stdout_bytes = _descriptor_size(handles[0])
                self.stderr_bytes = _descriptor_size(handles[1])
                self.stderr_text = _descriptor_text(handles[1], self._notice_cap + 1)
                for handle in handles:
                    with suppress(OSError):
                        os.close(handle)
        if not self._keep_directory:
            self.close()


def _flush_standard_streams() -> None:
    for stream in (sys.stdout, sys.stderr):
        with suppress(ValueError, OSError):
            # A stream whose fd was replaced underneath it may refuse to flush.
            # The bytes are the cell's, and losing them here is better than
            # losing the frame that reports the cell.
            stream.flush()


def _restore_standard_fds(saved: tuple[int, int]) -> None:
    """Put fd 1 and fd 2 back, completing the restore past a cancellation.

    The cell's interrupt window is still open while this runs - it is closed by
    the caller after this context manager exits - so the handler can raise
    :class:`CellInterrupted` between any two statements here. An aborted restore
    is worse than a slow one: fd 1 left on the cell's file leaks a descriptor per
    interrupted cell and sends the interpreter's own output into a cell
    directory. So the restore is one operation retried until it completes, the
    same way :meth:`automata_runtime.interrupt.Interrupts.end` retries its store.

    ``dup2`` from a saved descriptor is idempotent, so the pair is simply redone.
    A ``close`` is not: the attempt a cancellation cut short may already have
    closed the descriptor, and the retry then gets ``EBADF`` - the state this is
    reaching for, not a failure to report.
    """
    restored = False
    released = False
    while not released:
        try:
            if not restored:
                _flush_standard_streams()
                os.dup2(saved[0], 1)
                os.dup2(saved[1], 2)
                restored = True
                continue
            for fd in saved:
                with suppress(OSError):
                    # Already closed by the attempt a cancellation interrupted.
                    os.close(fd)
            released = True
        except CellInterrupted:
            continue


def _descriptor_size(fd: int) -> int:
    """How many bytes the open file holds, or 0 when it cannot be read."""
    try:
        return os.fstat(fd).st_size
    except OSError:
        return 0


def _descriptor_text(fd: int, cap: int) -> str:
    """At most ``cap`` bytes from the start of the open file, as text.

    ``pread`` rather than a path open: the descriptor is the file the host
    created, and the path is a name the cell can point somewhere else.
    """
    try:
        data = os.pread(fd, cap, 0)
    except OSError:
        return ""
    return data.decode("utf-8", "replace")
