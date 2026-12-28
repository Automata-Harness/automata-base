"""Which modules a cell may import, and why the rest are refused.

The rule is an **allowlist of pure standard modules**, and it is a rule about the
cell language rather than about the process. A module is on the list when reading
it and calling it computes a value from values the cell already holds: arithmetic,
regular expressions, JSON, containers, dates. A module is off the list when it
reaches the world - a file, a socket, a process, a native library - or when it
reaches the interpreter itself, because a cell that can reach the interpreter can
undo everything this package does.

# The categories, and one entry per category

Every refusal names a category, so a model that reads one refusal learns the shape
of the others:

* **process** - starting or signalling one: ``subprocess``, ``multiprocessing``,
  ``signal``, ``atexit``. The host owns the process group; a cell that started a
  process outside it would be a process the kernel's teardown does not reach.
* **network** - a socket of any kind: ``socket``, ``ssl``, ``http``, ``urllib``.
  The sandbox's network mode is the only route, and it is decided before the
  process starts.
* **filesystem** - opening, walking or mapping a path: ``io``, ``os``,
  ``pathlib``, ``shutil``, ``tempfile``, ``glob``, ``mmap``. A path a cell opens
  is a path the host never sees and the broker never decides.
* **native** - loading machine code: ``ctypes``. There is nothing in a cell that
  needs a library it can name.
* **dynamic import** - computing a module name at run time: ``importlib``,
  ``runpy``, ``pkgutil``, ``site``. The allowlist is a decision, and a decision
  made by a string is a decision that was not made.
* **serialization** - a format whose load step runs code: ``pickle``,
  ``marshal``, ``shelve``, ``dill``. ``json`` parses; these reconstruct.
* **introspection** - reaching the interpreter's own objects: ``inspect``,
  ``gc``, ``sys``, ``types``, ``operator``. ``operator.attrgetter`` is on that
  list for a reason worth stating: it takes an attribute name as a *string*, so
  it is a spelling of ``getattr`` that the AST check cannot see, and an
  allowlisted route around a guard is not an allowlist.
* **concurrency** - a thread or a loop the kernel cannot interrupt:
  ``threading``, ``asyncio``, ``concurrent``. The interrupt is a signal into the
  main thread, and a thread that is not the main thread never receives it.
  ``ai.aio`` is the sanctioned route and it stays on that thread.
* **output** - writing bytes to stdout: ``pprint``. Output is a typed display
  fact through ``ui`` and the client renders it; a cell does not write text to
  stdout.

# What the allowlist is worth

Nothing, as containment. `docs/permissions.md` says so at length and `SPEC.md`
section 13 lists it as an open risk: these are guardrails against accident, and
the boundary is the landlock ruleset around the kernel process plus the
permission broker in front of every tool call. A cell that reaches a module this
table refuses has found a spelling the AST check does not know - ``str.format``'s
field access is one, and the module docstring of :mod:`automata_runtime.policy` names
it - and the answer to that is the ruleset, not a longer table.
# The name is not the origin
#
# The allowlist decided on a **root name**, and the import system decides on a
# name too - in the order `sys.path` gives it. The kernel starts the interpreter
# with the workspace as its working directory, so without `-P` the first entry of
# `sys.path` is the directory the cell's own `bash()` writes to, and a cell that
# wrote `statistics.py` there made `import statistics` run its top-level code
# under ``expected("import")``: the marker was written, `os.kill` was reached, and
# the ring said the runtime did it. The table was not wrong about the name; the
# name was all it looked at.
#
# Four things close that, and they are not alternatives:
#
# * the launcher passes `-P` and clears the working directory from `sys.path`;
# * the kernel refuses a `PYTHONPATH` entry inside the workspace **at startup**,
#   because `types` or a `.pth` runs before this module exists, and its error is
#   a typed refusal rather than a cell's opportunity;
# * `Runtime` drops the workspace, and everything under it, from `sys.path`
#   before it serves, so a runtime started by a wrapper or a test does not keep a
#   path its cell can write;
# * every allowlisted module, and the runtime's own lazy `traceback` and `dill`,
#   is loaded before the first cell, so a cell's import of one is a
#   `sys.modules` lookup and never a load.
#
# Whatever is still loaded after that - a submodule, a restoral - is checked
# against the standard library's directory *before* the loader runs, and the
# loaded module's ``__file__`` is checked again before the import mark opens.
"""

from __future__ import annotations

import builtins as _builtins
import contextlib
import importlib.util
import os
import sys
from pathlib import Path
from typing import TYPE_CHECKING, cast, override

from automata_runtime.policy import audit
from automata_runtime.policy.errors import PolicyError

if TYPE_CHECKING:
    from collections.abc import Callable, Mapping, Sequence

#: The categories a refusal can name. Closed, so a new blocked module cannot
#: invent one and leave the set undocumented.
CATEGORIES = (
    "process",
    "network",
    "filesystem",
    "native",
    "dynamic import",
    "serialization",
    "introspection",
    "concurrency",
    "output",
)


class Blocked:
    """One refused module: the category, the reason, and what to use instead."""

    __slots__ = ("alternative", "category", "why")

    def __init__(self, category: str, why: str, alternative: str) -> None:
        """Keep one refused module's category, reason and alternative."""
        self.category = category
        self.why = why
        self.alternative = alternative


#: The modules a cell may import, each with the reason it is pure.
#:
#: "Pure" is meant strictly: a function of its arguments, with no file, socket,
#: process or interpreter object behind it. ``time`` is the one that reads the
#: world, and it is here because a clock and a sleep are what a cell does between
#: two commands, and the sleep is interruptible.
ALLOWED: dict[str, str] = {
    "abc": "the abstract base classes, for a class the cell defines",
    "array": "a typed array of numbers",
    "base64": "bytes to text and back",
    "binascii": "the same, one level down",
    "bisect": "binary search in a list the cell holds",
    "cmath": "the same arithmetic as math, over complex numbers",
    "collections": "the container types",
    "contextlib": "context managers over code the cell holds",
    "copy": "copies of values the cell holds",
    "dataclasses": "the decorator, for a class the cell defines",
    "datetime": "calendar arithmetic",
    "decimal": "exact decimal arithmetic",
    "difflib": "diffing two sequences the cell holds",
    "enum": "enumerations",
    "fnmatch": "shell-style matching over strings",
    "fractions": "rational arithmetic",
    "functools": "call wrappers over functions the cell holds",
    "hashlib": "a digest of bytes the cell holds",
    "heapq": "a heap over a list the cell holds",
    "hmac": "a keyed digest over bytes the cell holds",
    "itertools": "iterator combinators",
    "json": "text to values and back; it parses, it never executes",
    "keyword": "the keyword list",
    "math": "arithmetic on floats",
    "numbers": "the numeric tower's abstract classes",
    "random": "a generator over numbers; not deterministic, and not a boundary",
    "re": "pattern matching over strings",
    "statistics": "means and spreads over a sequence the cell holds",
    "string": "the character constants",
    "struct": "bytes to values and back",
    "textwrap": "wrapping text",
    "time": "the clock, and a sleep the interrupt can stop",
    "typing": "annotations",
    "unicodedata": "character properties",
    "uuid": "identifiers",
}

#: The modules a cell may not import, each with a category and an alternative.
#:
#: This table is not the rule - :data:`ALLOWED` is - and it exists so that the
#: famous refusals explain themselves instead of all arriving as "not on the
#: list". A module in neither table is refused the same way with the generic
#: reason.
BLOCKED: dict[str, Blocked] = {
    # process
    "subprocess": Blocked(
        "process",
        "the host owns the process group, so a command a cell starts is a command "
        "the kernel's teardown reaches",
        "`bash()`",
    ),
    "multiprocessing": Blocked(
        "process",
        "a child process is a process the kernel does not supervise",
        "`bash()`",
    ),
    "signal": Blocked(
        "process",
        "the interrupt is a signal into this thread, so a cell that raised one could "
        "stop a cell it does not own",
        "the host interrupts; a cell cannot",
    ),
    "atexit": Blocked(
        "process", "nothing a cell registers outlives the kernel", "`bash()`"
    ),
    "resource": Blocked(
        "process",
        "a limit a cell set would apply to the host's own interpreter",
        "the host sets limits",
    ),
    "os": Blocked(
        "filesystem",
        "a path a cell opens is a path the host never sees and the broker never decides",
        "`ai.fs` for a file, `bash()` for a command",
    ),
    "posix": Blocked(
        "filesystem", "the same module under its own name", "`ai.fs`, `bash()`"
    ),
    "nt": Blocked(
        "filesystem",
        "the same module on Windows, which v1 does not target",
        "`ai.fs`, `bash()`",
    ),
    # filesystem
    "io": Blocked(
        "filesystem",
        "`io.open` is `open` under another name, and `io.FileIO` is a descriptor",
        "`ai.fs.read` / `ai.fs.write`",
    ),
    "pathlib": Blocked(
        "filesystem", "every method on a `Path` opens, stats or walks", "`ai.fs`"
    ),
    "shutil": Blocked("filesystem", "copying and removing are writes", "`ai.fs`"),
    "tempfile": Blocked("filesystem", "a temporary file is still a file", "`ai.fs`"),
    "glob": Blocked(
        "filesystem", "a glob lists a directory", "`ai.fs.read` on a path you know"
    ),
    "fileinput": Blocked(
        "filesystem", "it opens every file it is given", "`ai.fs.read`"
    ),
    "linecache": Blocked(
        "filesystem", "it reads a file by name, and caches it", "`ai.fs.read`"
    ),
    "mmap": Blocked("filesystem", "a mapping is a descriptor", "`ai.fs.read`"),
    "sqlite3": Blocked("filesystem", "a database is a file with an API", "`ai.fs`"),
    "dbm": Blocked("filesystem", "the same, keyed", "`ai.fs`"),
    "sysconfig": Blocked(
        "filesystem",
        "it reads the installation's paths",
        "there is nothing to configure",
    ),
    # network
    "socket": Blocked(
        "network",
        "the sandbox's network mode is decided before the process starts, and a "
        "socket opened here is a route it never decided",
        "a capability that declares `net.http`",
    ),
    "ssl": Blocked(
        "network", "it wraps a socket", "a capability that declares `net.http`"
    ),
    "http": Blocked(
        "network",
        "it is a socket with a request on it",
        "a capability that declares `net.http`",
    ),
    "urllib": Blocked(
        "network",
        "the same, under three names",
        "a capability that declares `net.http`",
    ),
    "ftplib": Blocked("network", "a socket", "a capability that declares `net.http`"),
    "smtplib": Blocked("network", "a socket", "a capability that declares `net.http`"),
    "xmlrpc": Blocked(
        "network",
        "a socket with a serializer on it",
        "a capability that declares `net.http`",
    ),
    "webbrowser": Blocked(
        "process", "it starts a browser", "nothing: a cell has no browser"
    ),
    # native
    "ctypes": Blocked(
        "native",
        "a cell that can call a library can call `open`, `socket` and `execve` without "
        "naming any of them",
        "nothing: there is no native code to call",
    ),
    "_ctypes": Blocked(
        "native",
        "the same module under its private name",
        "nothing: there is no native code to call",
    ),
    # dynamic import
    "importlib": Blocked(
        "dynamic import",
        "the allowlist is a decision, and a decision made by a string at run time is "
        "a decision that was not made",
        "write the module's name in the cell",
    ),
    "runpy": Blocked(
        "dynamic import", "it runs a file as a program", "write the code as a cell"
    ),
    "pkgutil": Blocked(
        "dynamic import",
        "it walks the import path",
        "write the module's name in the cell",
    ),
    "zipimport": Blocked(
        "dynamic import",
        "it imports from an archive",
        "write the module's name in the cell",
    ),
    "modulefinder": Blocked(
        "dynamic import", "it walks every module's imports", "nothing"
    ),
    "site": Blocked(
        "dynamic import", "it adds directories to the import path", "nothing"
    ),
    "unittest": Blocked(
        "dynamic import",
        "a test runner imports what it is given",
        "the cell is the test",
    ),
    "doctest": Blocked(
        "dynamic import",
        "it compiles and runs the strings in a docstring",
        "the cell is the test",
    ),
    # serialization
    "pickle": Blocked(
        "serialization",
        "loading a pickle runs whatever `__reduce__` says, which is code execution "
        "with a different name",
        "`json` for data",
    ),
    "_pickle": Blocked(
        "serialization", "the same module under its private name", "`json` for data"
    ),
    "marshal": Blocked(
        "serialization", "it reconstructs a code object", "`json` for data"
    ),
    "shelve": Blocked(
        "serialization", "it is a pickle behind a mapping", "`json` for data"
    ),
    "dill": Blocked(
        "serialization",
        "it is a pickle, with more of the interpreter in it",
        "`json` for data",
    ),
    "pickletools": Blocked(
        "serialization",
        "it reads pickles, and a reader is the half that runs nothing - but nothing needs it",
        "`json` for data",
    ),
    # output
    "pprint": Blocked(
        "output",
        "pretty-printing writes to stdout, the channel the cell does not have",
        "`ui.json(value)` or `ui.table(rows)` for structured output",
    ),
    # introspection
    "sys": Blocked(
        "introspection",
        "`sys.modules` is every loaded module, including this runtime's, and "
        "`sys.settrace` is the cell's own execution",
        "there is nothing to configure; a cell is not the process",
    ),
    "builtins": Blocked(
        "introspection",
        "the module the removed names would come back from",
        "the names a cell has are the ones it is given",
    ),
    "inspect": Blocked(
        "introspection",
        "it reads frames, code objects and signatures",
        "return the value as the cell's last expression",
    ),
    "gc": Blocked(
        "introspection",
        "`gc.get_objects` is every object the interpreter holds",
        "a value is what the cell bound",
    ),
    "types": Blocked(
        "introspection",
        "it builds interpreter objects from interpreter objects",
        "a class is a `class` statement",
    ),
    "operator": Blocked(
        "introspection",
        "`attrgetter` takes an attribute name as a string, which is `getattr` in a "
        "spelling the AST check cannot see",
        "write the expression",
    ),
    "dis": Blocked("introspection", "it reads bytecode", "nothing"),
    "ast": Blocked(
        "introspection",
        "it is the compiler's front end, and `compile` is refused",
        "nothing",
    ),
    "code": Blocked("introspection", "it reaches a code object's internals", "nothing"),
    "codeop": Blocked(
        "introspection", "it compiles a fragment", "write the code as a cell"
    ),
    "pdb": Blocked(
        "introspection",
        "a debugger is frames and evaluation",
        "return the value as the cell's last expression",
    ),
    "trace": Blocked(
        "introspection",
        "it runs a cell line by line",
        "return the value as the cell's last expression",
    ),
    "tracemalloc": Blocked(
        "introspection", "it holds the allocation trace of the process", "nothing"
    ),
    "faulthandler": Blocked(
        "process", "it installs a handler on the process", "nothing"
    ),
    "symtable": Blocked(
        "introspection", "it compiles to read a symbol table", "nothing"
    ),
    "tokenize": Blocked(
        "introspection", "it reads source from a file or a buffer", "nothing"
    ),
    "pyclbr": Blocked("introspection", "it imports to read a class browser", "nothing"),
    "platform": Blocked(
        "introspection",
        "it reads the host's identity",
        "ask `ai` for a fact about the session",
    ),
    "getpass": Blocked(
        "introspection",
        "it reads a credential from a terminal",
        "credentials are the host's",
    ),
    "pwd": Blocked(
        "introspection", "it reads the password database", "credentials are the host's"
    ),
    "grp": Blocked(
        "introspection", "it reads the group database", "credentials are the host's"
    ),
    # concurrency
    "threading": Blocked(
        "concurrency",
        "the interrupt is a signal into the main thread, and a thread that is not the "
        "main thread never receives it",
        "`ai.aio`",
    ),
    "_thread": Blocked("concurrency", "the same, one level down", "`ai.aio`"),
    "concurrent": Blocked(
        "concurrency", "it is a pool of threads or processes", "`ai.aio`"
    ),
    "asyncio": Blocked(
        "concurrency",
        "an event loop of a cell's own is a second scheduler the kernel does not drive",
        "`ai.aio`, which drives the loop on the thread the interrupt reaches",
    ),
    # terminals
    "pty": Blocked(
        "process", "a pseudo-terminal is a process and a descriptor", "nothing"
    ),
    "tty": Blocked("filesystem", "it reads and writes a terminal", "nothing"),
    "termios": Blocked("filesystem", "it changes a terminal's mode", "nothing"),
    "fcntl": Blocked("filesystem", "it locks and rewrites descriptors", "nothing"),
    "select": Blocked(
        "filesystem", "it waits on descriptors the cell does not have", "nothing"
    ),
    "selectors": Blocked("filesystem", "the same, wrapped", "nothing"),
}

#: The interpreter's standard library directory, as one real path.
#:
#: ``os`` is the runtime's own import and is not on the cell's allowlist, so the
#: path is read from the interpreter rather than written down: a runner's prefix
#: decides where the standard library is, and a literal would be right on one
#: machine and wrong on the next. Every module the allowlist admits must resolve
#: under this directory, or be built in or frozen.
_STDLIB_ROOT = str(Path(os.__file__).resolve().parent)


class _ImportState:
    """The state this module mutates after import, kept in one object.

    The skill roots a kernel passed, the modules those skills ship, and the two
    once-per-interpreter load flags. They are attributes rather than module
    globals so that every write this module makes is visible in one place: a
    reader should not have to scan for ``global`` to find the state, and a flag
    that a function reassigns is exactly the shape that goes unnoticed when a
    second module starts reading it.
    """

    def __init__(self) -> None:
        """Start with no skills admitted and nothing loaded."""
        #: The private roots and top-level module names a kernel passed.
        #:
        #: Empty in a process with no `AUTOMATA_SKILLS`; set once before the first
        #: cell by `skill_paths.install`. The modules are admitted by name and
        #: every one of them still has to resolve under one of the roots, so a
        #: cell that writes a module with an admitted name into the workspace is
        #: refused by the origin check.
        self.skill_roots: tuple[Path, ...] = ()
        self.skill_modules: frozenset[str] = frozenset()
        #: Whether :func:`preload` has run in this interpreter.
        self.preloaded = False
        #: Whether :func:`preload_runtime` has run in this interpreter.
        self.runtime_preloaded = False


_state = _ImportState()


def allow_skills(entries: list[tuple[str, list[str], list[str]]]) -> None:
    """Admit the modules and roots a kernel bound for this session.

    ``entries`` is ``(name, paths, modules)`` per skill. The name is kept for a
    diagnostic; the paths are the private directories the kernel copied, and the
    modules are their top-level import names. Called once, before the first cell.
    """
    roots: list[Path] = []
    modules: set[str] = set()
    for _name, paths, names in entries:
        for path in paths:
            resolved = Path(path).resolve()
            if resolved not in roots:
                roots.append(resolved)
        modules.update(name for name in names if name.isidentifier())
    _state.skill_roots = tuple(roots)
    _state.skill_modules = frozenset(modules)


def allow_roots(paths: list[str], modules: list[str]) -> None:
    """Extend the admitted import roots with REPL-Tool package directories.

    Called by :mod:`automata_runtime.repl_tools` after the kernel's skill roots
    are installed. The roots are kept in the same tuples the audit hook reads,
    so a tool module and a helper it imports are both admitted by origin.
    """
    roots = list(_state.skill_roots)
    for path in paths:
        resolved = Path(path).resolve()
        if resolved not in roots:
            roots.append(resolved)
    names = set(_state.skill_modules)
    names.update(name for name in modules if name.isidentifier())
    _state.skill_roots = tuple(roots)
    _state.skill_modules = frozenset(names)


def origin_allowed(origin: object) -> bool:
    """Whether ``origin`` is the standard library's or a private skill root's."""
    if _origin_is_stdlib(origin):
        return True
    if not isinstance(origin, str) or not origin:
        return False
    try:
        path = Path(origin).resolve()
    except OSError, ValueError:
        return False
    return any(path == root or path.is_relative_to(root) for root in _state.skill_roots)


#: Whether one import origin is the interpreter's own.
def _origin_is_stdlib(origin: object) -> bool:
    """Whether ``origin`` names a file under the standard library.

    ``built-in`` and ``frozen`` have no file and are the interpreter's by
    construction. Everything else is a path: a module the cell wrote is a path
    outside this directory, and that is the whole of the check.
    """
    if origin in ("built-in", "frozen"):
        return True
    if not isinstance(origin, str) or not origin:
        return False
    try:
        return (
            os.path.commonpath([_STDLIB_ROOT, os.path.realpath(origin)]) == _STDLIB_ROOT
        )
    except ValueError:
        # Different drives, or a path the platform will not compare: not the
        # standard library's, which is the only answer that is safe.
        return False


def _origin_refusal(name: str, origin: object) -> PolicyError:
    """Return the refusal for a module that resolved outside the standard library."""
    return PolicyError(
        "import",
        name,
        "the module the name resolves to is not the interpreter's: its file is "
        f"{origin!r}, and a file a cell can write is the cell's code rather than "
        "the standard library's",
        "`bash()` the command you mean; a pure module you need is a gap worth "
        "reporting",
        category="filesystem",
    )


def _verify_loaded(module: object, name: str) -> None:
    """Refuse a module whose ``__file__`` is not under the standard library.

    This runs **after** a load and outside any mark, as the second half of the
    origin check: the first half asks the finder what it would load, and this
    asks the module what it is. A module the interpreter built in has no file
    and passes; one loaded from the workspace does not.
    """
    origin = getattr(module, "__file__", None)
    if origin is None:
        spec = getattr(module, "__spec__", None)
        origin = getattr(spec, "origin", None)
    if not origin_allowed(origin):
        raise _origin_refusal(name, origin)


def _verify_import_path(name: str) -> None:
    """Refuse, before the loader runs, a name that would load outside the stdlib.

    The import system decides by name and by path order. ``find_spec`` is the
    same decision without executing the module, so a cell-written
    ``statistics.py`` that an unsafe path still made reachable is refused here
    rather than after its top level has run. A name already in ``sys.modules``
    needs no probe: the interpreter answers from the cache and loads nothing.
    """
    if not name or name in sys.modules:
        return
    try:
        spec = importlib.util.find_spec(name)
    except ImportError, AttributeError, ValueError:
        # The interpreter's own failure - a missing submodule, a parent that
        # cannot be imported - is the cell's `ImportError`, not a policy
        # refusal. The load that follows will raise it.
        return
    if spec is None or spec.origin in ("built-in", "frozen"):
        return
    if not origin_allowed(spec.origin):
        raise _origin_refusal(name, spec.origin)


def _drop_writable_cwd() -> None:
    """Remove the workspace, and everything under it, from ``sys.path``.

    ``python -P`` removes the working directory in the launcher, and the kernel
    refuses a ``PYTHONPATH`` entry inside the workspace at startup. This is the
    same rule for a runtime started by a test, a wrapper or a hand: a path the
    cell can write must not decide what an import means, whether the cell writes
    a top-level module or a submodule a later import resolves.

    The interpreter's own installation is kept even when the workspace contains
    it (a checkout's ``.venv`` in a self-hosted run): ``sys.prefix``,
    ``sys.base_prefix`` and the standard library are what the interpreter is,
    and removing them would break ``dill`` and site processing rather than close
    anything. A cell can write a ``.pth`` there if the venv is inside the
    workspace; no in-process filter can prevent a file that runs before this
    process, and the kernel's refusal to put the workspace on ``PYTHONPATH`` is
    where that decision belongs.
    """
    try:
        cwd = os.path.realpath(Path.cwd())
    except OSError:
        return
    if cwd == os.sep:
        return
    installation = _installation_roots()
    sys.path[:] = [
        entry
        for entry in sys.path
        if _keep_path_entry(entry, workspace=cwd, installation=installation)
    ]


def _installation_roots() -> list[str]:
    """Return the interpreter's own directories, resolved."""
    roots: list[str] = []
    for root in (sys.prefix, sys.base_prefix, _STDLIB_ROOT):
        try:
            roots.append(os.path.realpath(root))
        except OSError:
            continue
    return roots


def _keep_path_entry(entry: str, *, workspace: str, installation: list[str]) -> bool:
    """Whether ``entry`` may stay on ``sys.path``.

    An empty entry is the working directory by another spelling, so it goes. An
    entry that cannot be resolved is kept: refusing to compare it is not a
    decision that it is writable, and the filter is a guardrail rather than the
    boundary. The rest goes when it is under the workspace and is not part of the
    interpreter's own installation.
    """
    if not entry:
        return False
    try:
        real = os.path.realpath(entry)
    except OSError:
        return True
    writable = real == workspace or real.startswith(workspace + os.sep)
    installed = any(
        real == root or real.startswith(root + os.sep) for root in installation
    )
    return not writable or installed


def preload() -> None:
    """Load every allowlisted module before the first cell runs.

    A cell's ``import statistics`` must be a lookup, not a load: a load consults
    ``sys.path``, and the interpreter's path is not the allowlist. So the list is
    executed once, before any cell code, and the modules live in ``sys.modules``
    from then on. A cell that writes ``statistics.py`` into the working directory
    can replace a file; it cannot replace a module the runtime already holds.

    This is deliberately **not** on the `ready` path. The list costs about a
    hundred milliseconds to import, and `ready` is a deadline the kernel waits
    on; the first cell pays it once, before its own first line, and every later
    cell finds the cache.
    """
    if _state.preloaded:
        return
    _drop_writable_cwd()
    for name in ALLOWED:
        if name in sys.modules:
            _verify_loaded(sys.modules[name], name)
            continue
        _verify_import_path(name)
        _verify_loaded(_builtins.__import__(name), name)
    _state.preloaded = True


def prepare_sys_path() -> None:
    """Sanitise ``sys.path`` before the runtime serves its first request.

    Called from ``Runtime.__init__``, so a snapshot or a restore that arrives
    before any cell cannot import a lazy module from a directory the cell can
    write. ``preload`` calls it again when the first cell runs; both calls are
    idempotent.
    """
    _drop_writable_cwd()


def preload_runtime() -> None:
    """Load the runtime's own lazy modules before the first cell.

    ``traceback`` is imported when a cell raises and ``dill`` when a snapshot is
    written. Both are the runtime's own imports, so the origin check in this
    module - which guards the cell's imports - does not apply to them: a module
    the cell wrote at a name ``sys.path`` still consults would run inside this
    process with the runtime's authority. ``serve`` calls this after ``ready``
    and before the audit hook or any cell exists, and ``execute`` calls it again
    inside the first cell's ``expected("import")`` window for a runtime built
    without ``serve``; either way the later import is a ``sys.modules`` lookup and
    never a load.

    This is the second line. The first is the kernel refusing a ``PYTHONPATH``
    inside the workspace at startup, because a module named ``types`` or a
    ``sitecustomize``/``.pth`` in a writable installation runs before this
    function exists at all.
    """
    if _state.runtime_preloaded:
        return
    # The runtime and the sibling-terminal spawn import these lazily. A cell
    # runs after the audit hook is installed, so an import there would be
    # refused as a cell open; load them here, with the runtime's own imports.
    import subprocess  # noqa: PLC0415, F401 - the binding is the cache entry
    import tempfile  # noqa: PLC0415, F401 - the binding is the cache entry
    import traceback  # noqa: PLC0415, F401 - the binding is the cache entry

    # The pickled fallback is documented: a snapshot still works without it.
    # `OSError` and not only `ImportError`, because `dill` opens `/dev/null` at
    # import time and a landlock profile that does not grant `/dev` makes that a
    # `PermissionError`; an optional serializer is not worth refusing to serve
    # cells over. It is imported here rather than at the top of the module
    # because this is the lazy load the function exists to move before the first
    # cell, and the kernel's refusal of a writable `PYTHONPATH` is what keeps the
    # retry from finding a cell-written module.
    with contextlib.suppress(ImportError, OSError):
        import dill  # noqa: PLC0415, F401 - optional, and pinned by pyproject.toml
    _state.runtime_preloaded = True


class Verdict:
    """What the allowlist says about one module."""

    __slots__ = ("allowed", "alternative", "category", "why")

    def __init__(
        self, *, allowed: bool, why: str, alternative: str, category: str = ""
    ) -> None:
        """Keep one module's answer, the reason for it, and what to use instead."""
        self.allowed = allowed
        self.why = why
        self.alternative = alternative
        self.category = category

    def refusal(self, module: str, **details: object) -> PolicyError:
        """Return this verdict as the exception to raise for ``module``."""
        return PolicyError(
            "import",
            module,
            self.why,
            self.alternative,
            category=self.category,
            **details,
        )


def decide(module: str) -> Verdict:
    """Whether ``module`` may be imported, and why not when it may not.

    The decision is on the module's **root**: ``import os.path`` and
    ``from os.path import join`` are both a decision about ``os``, because a
    package's submodule has the package's authority.
    """
    root = module.split(".", 1)[0]
    if root in ALLOWED:
        return Verdict(allowed=True, why=ALLOWED[root], alternative="")
    blocked = BLOCKED.get(root)
    if blocked is not None:
        return Verdict(
            allowed=False,
            why=blocked.why,
            alternative=blocked.alternative,
            category=blocked.category,
        )
    if root in {"automata_runtime", "ai"}:
        return Verdict(
            allowed=False,
            why="the runtime's own modules write the kernel wire, and a cell that "
            "imported one would be a second writer",
            alternative="`ai` is already in the namespace",
        )
    if root in _state.skill_modules:
        return Verdict(allowed=True, why="a module a bound skill ships", alternative="")
    if root not in sys.stdlib_module_names:
        return Verdict(
            allowed=False,
            why="only the standard library's pure modules are reachable from a cell",
            alternative="`ai` for host actions; `bash()` runs local commands and checks",
        )
    return Verdict(
        allowed=False,
        why="the cell language has an allowlist of pure standard modules and this "
        "one is not on it",
        alternative="`ai` for anything that touches the world; a pure module you "
        "need is a gap worth reporting",
    )


def refuse(module: str, rule: str = "import", **details: object) -> PolicyError:
    """Return the refusal for ``module``, as the exception to raise."""
    verdict = decide(module)
    return PolicyError(
        rule,
        module,
        verdict.why,
        verdict.alternative,
        category=verdict.category,
        **details,
    )


def refuse_relative(module: str, **details: object) -> PolicyError:
    """Return the refusal for a relative import: a cell has no package.

    ``module`` is the name the cell wrote, or ``"."`` when the statement named
    none, and it is the subject the refusal reports. Both readers of the rule -
    the AST check and the cell's ``__import__`` - return this, so a model reads
    one sentence rather than three copies of one.
    """
    return PolicyError(
        "import",
        module or ".",
        "a cell has no package to import relatively from",
        "write the module's absolute name",
        **details,
    )


def _refuse_module(name: str, attribute: str, verdict: Verdict) -> PolicyError:
    """Return the refusal for a blocked module reached through an allowed one."""
    return PolicyError(
        "import",
        f"{name}.{attribute}",
        "an allowed module holds a refused one, and reaching it that way is the "
        f"same request: {verdict.why}",
        verdict.alternative,
        category=verdict.category,
        via=name,
    )


def wrap(module: object) -> object:
    """Wrap a module as a cell sees it: an allowlist that forwards everything else.

    A module on the allowlist is not a leaf. ``contextlib`` imports ``sys``,
    ``uuid`` imports ``os``, ``dataclasses`` imports ``inspect`` - so ``import
    contextlib`` followed by ``contextlib.sys.modules`` would be the whole
    introspection hole one attribute away from a refusal that says `sys` is not
    available. An allowlist that hands back the blocked thing it sits next to is
    not an allowlist.

    So an imported module is wrapped, and the wrapper refuses exactly the
    attributes that name a refused module - recursively, because ``json.decoder``
    is a module too - while forwarding everything else to the real one. The real
    module is held in a closure default rather than in an attribute, because an
    attribute is a thing a cell can read: ``__defaults__`` and ``__func__`` are
    refused by name, in the AST and in the ``getattr`` wrapper, so there is no
    spelling left that reaches it.

    What this is worth is the same as the rest of the package: it stops an
    accident, not a decision. `docs/permissions.md` says where the boundary is.
    """
    target = module
    name = str(getattr(module, "__name__", repr(module)))
    module_type = type(target)

    class _Module:
        """One allowed module, with the refused names refused again."""

        __slots__ = ()

        def __getattr__(
            self, attribute: str, _target: object = target, _name: str = name
        ) -> object:
            try:
                value = getattr(_target, attribute)
            except AttributeError:
                message = f"{_name} has no attribute {attribute!r}"
                raise AttributeError(message) from None
            if isinstance(value, module_type):
                root = str(getattr(value, "__name__", "")).split(".", 1)[0]
                verdict = decide(root)
                if not verdict.allowed:
                    raise _refuse_module(_name, attribute, verdict)
                return wrap(value)
            return value

        @override
        def __dir__(self, _target: object = target) -> list[str]:
            return sorted(dir(_target))

        @override
        def __repr__(self, _name: str = name) -> str:
            return f"<module {_name!r} (cell-restricted)>"

        @override
        def __reduce__(
            self, _name: str = name
        ) -> tuple[Callable[[str], object], tuple[str]]:
            # A module binding travels in a snapshot by name, the way the real
            # module does: a namespace that carried the wrapper itself would carry
            # a class defined inside a function, which no serializer can rebuild.
            return (_rewrap, (_name,))

    return _Module()


def _rewrap(name: str) -> object:
    """Import ``name`` and wrap it: what a restored module binding comes back as.

    A restoral happens after a cell has run, so the path a cell's command could
    have written is exactly the path this must not consult blindly: the same
    origin check as an ordinary import applies, and a binding whose name now
    resolves to a file the cell wrote fails the restoral instead of coming back
    as a cell-written module.
    """
    _verify_import_path(name)
    module = _builtins.__import__(name)
    _verify_loaded(module, name)
    return wrap(module)


def guard_import(
    name: str,
    globals: Mapping[str, object] | None = None,  # noqa: A002 - the interpreter's own name
    locals: Mapping[str, object] | None = None,  # noqa: A002 - the same signature
    fromlist: Sequence[object] | None = (),
    level: int = 0,
) -> object:
    """Guard the cell's ``__import__``: the allowlist, then the interpreter's own.

    Three things it refuses that the AST check cannot see, because all three are
    decisions made at run time from a string:

    * a relative import, because a cell has no package to be relative to;
    * a module the allowlist does not name;
    * a refused module reached through an allowed one, which is what
      :func:`wrap` refuses on every attribute access.

    The import itself is marked as expected activity for the audit hook: loading
    a module opens its source, and an `open` the policy just approved is not the
    cell reaching past the policy.
    """
    if level:
        raise refuse_relative(name, level=level)
    verdict = decide(name)
    if not verdict.allowed:
        raise verdict.refusal(name)
    # The origin is decided before the loader runs, and the loaded module's
    # file is checked again before it is wrapped and handed back. The probe and
    # the load are both inside the mark: `find_spec` lists the directories on
    # `sys.path` (`os.listdir` audit events) to answer where a name would come
    # from, and that is the runtime working on the cell's behalf just as much as
    # the open of the module's source is. It used to run before the mark, so an
    # unloaded pure stdlib submodule - `string.templatelib` is one - was refused
    # as a cell listing with the filesystem alternative, which was a regression
    # from the commit that introduced the origin check.
    with audit.expected("import"):
        _verify_import_path(name)
        module = _builtins.__import__(
            name, globals, locals, cast("Sequence[str] | None", fromlist), level
        )
    _verify_loaded(module, name)
    # The base `str.__str__` is the exact-string normalisation: `__name__` may
    # be a subclass, and the key that follows must be a plain string.
    root = str.__str__(getattr(module, "__name__", name))
    for item in fromlist if isinstance(fromlist, (list, tuple)) else ():
        if not isinstance(item, str):
            continue
        loaded = sys.modules.get(f"{root}.{item}")
        if loaded is not None:
            _verify_loaded(loaded, f"{root}.{item}")
    return wrap(module)
