"""The private import roots a kernel was given, and the guard around them.

A skill's Python is installed into an overlay under the session, and the session
is inside the workspace a cell holds read-write. Putting that path on ``sys.path``
would let a cell write a module into a trusted skill's overlay after the install
and have the interpreter import it. The kernel therefore copies the overlay and
the skill directory to a private root outside the workspace, grants that root
read-only with landlock, and passes the copy to this module in ``AUTOMATA_SKILLS``.

This module does three things, in order, before the first cell:

* it validates every ``AUTOMATA_SKILLS`` entry - absolute, existing, a directory, not
  under the working directory - and refuses a malformed set;
* it removes the working directory from ``sys.path`` and prepends the private
  roots, so the kernel's import path is a value the cell cannot widen by writing
  a file into the checkout;
* it installs an audit hook on the ``import`` event. The hook allows the standard
  library, the runtime package, the interpreter's own environment and exactly
  the private skill roots, and refuses any other file origin. ``sys.addaudithook``
  has no removal call, so a cell cannot take the guard off after it is on.

The hook is a guardrail, not a boundary. A cell that reaches the interpreter's
own objects can find a spelling the hook does not see, which is why landlock
grants the private roots ``--ro`` and the cell cannot replace a module there in
the first place. ``docs/permissions.md`` states the same split, and nothing in
this module may claim more than the guard it is.

The names in ``AUTOMATA_SKILLS`` also travel into a namespace snapshot. A restore in a
later process compares the snapshot's names with the ones this process was given
and reports the names that disappeared, so a skill removed between two runs is a
fact the caller reads rather than a ``NameError`` three cells later.
"""

from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import sys
import sysconfig
from functools import cache
from pathlib import Path
from typing import cast

from automata_runtime.policy import audit as policy_audit
from automata_runtime.policy import imports as policy_imports

#: The environment variable the kernel passes its private skill roots in.
ENV = "AUTOMATA_SKILLS"

#: The import audit event carries at least the module name and its filename.
_IMPORT_EVENT_ARGS = 2


class SkillImportError(PermissionError):
    """An import whose file is outside the private roots the kernel passed.

    A ``PermissionError`` because that is what the cell's own ``except`` clause
    already knows how to catch; the message names the module, the file and the
    fact that the cell cannot add an import root.
    """

    code = "skill.import_outside"


class SkillEntry:
    """One bound skill: its name and the paths the interpreter may import from.

    A plain class with slots rather than a dataclass: importing ``dataclasses``
    pulls in ``inspect``, and both are named in the runtime's lazy-import
    contract as modules that must not be on the startup path.
    """

    __slots__ = ("name", "paths")

    def __init__(self, name: str, paths: tuple[Path, ...]) -> None:
        """Bind one skill's name and the roots it may import from."""
        self.name = name
        self.paths = paths


class Skills:
    """The skills this process was started with.

    ``names`` is what a snapshot carries. ``paths`` is the allowlist the import
    hook checks, captured once and never widened.
    """

    __slots__ = ("entries",)

    def __init__(self, entries: tuple[SkillEntry, ...]) -> None:
        """Bind the entries this process was started with."""
        self.entries = entries

    @property
    def names(self) -> tuple[str, ...]:
        """Return the skill names, in the order the kernel passed them."""
        return tuple(entry.name for entry in self.entries)

    @property
    def paths(self) -> tuple[Path, ...]:
        """Return every private root, in entry order."""
        return tuple(path for entry in self.entries for path in entry.paths)


class _RootSlot:
    """One field holding the roots this process's import guard allows."""

    __slots__ = ("paths",)

    def __init__(self) -> None:
        self.paths: tuple[Path, ...] = ()


#: The roots the audit hook allows, resolved at installation. A one-field
#: holder rather than a module tuple: ``install`` writes the field and
#: ``_origin_allowed`` reads it, so neither function reassigns a module global.
#: A second ``install`` in a test process replaces the roots and keeps the one
#: hook.
_ROOTS = _RootSlot()


@cache
def _install_audit_hook() -> None:
    """Install the import guard once in this process.

    ``sys.addaudithook`` has no removal call, so a second call would add a
    second identical hook. ``cache`` is that once-per-process - the job the
    ``_INSTALLED`` flag did - and the hook reads ``_ROOTS.paths``, so a later
    ``install`` updates the roots without a second hook.
    """
    sys.addaudithook(_audit)


def install(environ: dict[str, str] | None = None) -> Skills:
    """Read ``AUTOMATA_SKILLS``, prepare ``sys.path`` and install the import guard.

    ``environ`` is injectable so the tests do not mutate the process
    environment. A missing value is an empty skill set, not an error: a kernel
    with no skills still gets the working-directory cleanup and the guard.

    Raises:
        ValueError: the value is not a JSON list of ``{name, paths}`` entries, a
            path is relative or missing, or a path is inside the working
            directory. A kernel that passed a cell-writable skill root is a
            kernel bug, and refusing before ``ready`` is the only honest answer.

    """
    values = os.environ if environ is None else environ
    entries = _parse(values.get(ENV))
    paths = tuple(path for entry in entries for path in entry.paths)
    policy_imports.allow_skills(
        [
            (
                entry.name,
                [str(path) for path in entry.paths],
                _module_names(entry.paths),
            )
            for entry in entries
        ]
    )
    _prepare_sys_path(paths)
    skills = Skills(entries)
    _ROOTS.paths = _allowed_roots(paths)
    _install_audit_hook()
    return skills


def _module_names(paths: tuple[Path, ...]) -> list[str]:
    """Return the top-level import names the private roots hold.

    A skill ships a module beside its manifest and ``uv`` installs its pinned
    distributions into the overlay. Both are directories the policy must admit
    by name: the allowlist refuses a name it has not heard of, and the origin
    check then proves the name resolves under one of these roots.
    """
    names: set[str] = set()
    for path in paths:
        try:
            entries = list(path.iterdir())
        except OSError:
            continue
        for entry in entries:
            name = _module_name(entry)
            if name is not None:
                names.add(name)
    return sorted(names)


def _module_name(entry: Path) -> str | None:
    """Return the import name one directory entry provides, if it provides one."""
    if entry.is_dir():
        if (entry / "__init__.py").is_file() and entry.name.isidentifier():
            return entry.name
        return None
    name = entry.name
    if name.endswith(".py") and name != "__init__.py":
        stem = name[:-3]
        return stem if stem.isidentifier() else None
    for suffix in importlib.machinery.EXTENSION_SUFFIXES:
        if name.endswith(suffix):
            stem = name[: -len(suffix)].split(".", 1)[0]
            return stem if stem.isidentifier() else None
    return None


def _parse(raw: str | None) -> tuple[SkillEntry, ...]:
    """Validate the JSON value the kernel passed."""
    if not bool(raw):
        return ()
    value = _decode(raw)
    working = _working_directory()
    entries: list[SkillEntry] = []
    seen: set[str] = set()
    for index, item in enumerate(value):
        entries.append(_entry(index, item, working, seen))
    return tuple(entries)


def _decode(raw: str) -> list[object]:
    """Decode the JSON list the kernel passed, or refuse the value."""
    try:
        value: object = json.loads(raw)
    except json.JSONDecodeError as error:
        message = f"{ENV} is not JSON: {error}"
        raise ValueError(message) from error
    if not isinstance(value, list):
        message = f"{ENV} must be a JSON list of skill entries"
        # The kernel and the tests catch ValueError for a malformed set.
        raise ValueError(message)  # noqa: TRY004 - AUTOMATA_SKILLS is a value, not a call argument
    return cast("list[object]", value)


def _entry(index: int, item: object, working: Path, seen: set[str]) -> SkillEntry:
    """Validate one JSON entry and return the skill it binds."""
    if not isinstance(item, dict):
        message = f"{ENV}[{index}] is not an object"
        raise ValueError(message)  # noqa: TRY004 - AUTOMATA_SKILLS is a value, not a call argument
    name = item.get("name")
    paths = item.get("paths")
    if not isinstance(name, str) or not name:
        message = f"{ENV}[{index}].name is not a non-empty string"
        raise ValueError(message)
    if name in seen:
        message = f"{ENV} names the skill {name!r} twice"
        raise ValueError(message)
    seen.add(name)
    if not isinstance(paths, list) or not paths:
        message = f"{ENV}[{index}].paths must be a non-empty list"
        raise ValueError(message)
    resolved = _paths(index, paths, working)
    return SkillEntry(name, tuple(resolved))


def _paths(index: int, paths: list[object], working: Path) -> list[Path]:
    """Validate one entry's paths and return them resolved and deduplicated."""
    resolved: list[Path] = []
    for path in paths:
        candidate = _skill_path(index, path, working)
        if candidate not in resolved:
            resolved.append(candidate)
    return resolved


def _skill_path(index: int, path: object, working: Path) -> Path:
    """Validate one private root and return it resolved."""
    if not isinstance(path, str):
        message = f"{ENV}[{index}].paths holds a non-string"
        raise ValueError(message)  # noqa: TRY004 - AUTOMATA_SKILLS is a value, not a call argument
    candidate = Path(path)
    if not candidate.is_absolute():
        message = f"{ENV} path {path!r} is not absolute"
        raise ValueError(message)
    try:
        candidate = candidate.resolve()
    except OSError as error:
        message = f"{ENV} path {path!r} cannot be resolved: {error}"
        raise ValueError(message) from error
    if not candidate.is_dir():
        message = f"{ENV} path {path} is not a directory"
        raise ValueError(message)
    if candidate == working or candidate.is_relative_to(working):
        message = (
            f"{ENV} path {path} is inside the working directory; a cell "
            "holds that directory read-write, so it is not a private root"
        )
        raise ValueError(message)
    return candidate


def _working_directory() -> Path:
    """Return the workspace the cell runs in, resolved."""
    try:
        return Path.cwd().resolve()
    except OSError:
        return Path.cwd()


def allow_roots(paths: list[str]) -> None:
    """Admit additional read-only package roots (REPL-Tools) for this process."""
    roots = list(_ROOTS.paths)
    for raw in paths:
        resolved = Path(raw).resolve()
        if resolved not in roots:
            roots.append(resolved)
    _ROOTS.paths = tuple(roots)


def _prepare_sys_path(paths: tuple[Path, ...]) -> None:
    """Drop the working directory from ``sys.path`` and add the private roots."""
    working = _working_directory()
    kept: list[str] = []
    for entry in sys.path:
        if not entry:
            continue
        try:
            resolved = Path(entry).resolve()
        except OSError:
            kept.append(entry)
            continue
        if resolved == working or resolved.is_relative_to(working):
            continue
        kept.append(entry)
    for path in reversed(paths):
        text = str(path)
        if text not in kept:
            kept.insert(0, text)
    sys.path[:] = kept


def _allowed_roots(paths: tuple[Path, ...]) -> tuple[Path, ...]:
    """Return the directories a module file may come from.

    The standard library and the interpreter's environment are the runtime's own
    code; the private skill roots are the kernel's addition. ``sys.prefix`` is
    allowed because ``dill`` is a pinned runtime dependency and a snapshot
    imports it lazily. It is not a permission for a cell: the cell can import
    ``dill`` only as the module that is already there, and R2.9's serialization
    refusal and the landlock ruleset are the layers that close the rest.
    """
    roots: list[Path] = [Path(__file__).resolve().parent]
    canonical = Path(__file__).resolve().parents[1] / "automata"
    if canonical.is_dir():
        roots.append(canonical)
    for name in ("stdlib", "platstdlib", "purelib", "platlib"):
        try:
            value = sysconfig.get_path(name)
        except KeyError:
            value = None
        if bool(value):
            roots.append(Path(value).resolve())
    roots.extend(paths)
    unique: list[Path] = []
    for root in roots:
        if root not in unique:
            unique.append(root)
    return tuple(unique)


def _verify_loaded(module: object, name: str) -> None:
    """Refuse a module object whose file is outside the private roots."""
    origin = getattr(module, "__file__", None)
    if origin is None:
        spec = getattr(module, "__spec__", None)
        origin = getattr(spec, "origin", None)
    if not _origin_allowed(origin):
        message = (
            f"module {name!r} came from {origin!r}, which is outside the skill "
            "roots the kernel passed; a cell may not add an import path"
        )
        raise SkillImportError(message)


def _origin_allowed(origin: object) -> bool:
    """Whether one module origin is under a root the kernel passed."""
    if origin in (None, "built-in", "frozen"):
        return True
    if not isinstance(origin, str) or not origin:
        return False
    try:
        path = Path(origin).resolve()
    except OSError, ValueError:
        return False
    return any(path == root or path.is_relative_to(root) for root in _ROOTS.paths)


def _audit(event: str, args: tuple[object, ...]) -> None:
    """Refuse an import or an exec whose file is outside the kernel's roots.

    The import event's ``filename`` is ``None`` for a Python module in CPython
    3.14, so the name is resolved with the same path finder the import system
    uses. That covers the routes the cell-side ``__import__`` wrapper cannot see:
    ``sys.modules['builtins'].__import__('planted')`` and any other raw import
    of a name that was not already in ``sys.modules``.

    A loader's ``exec_module`` raises no import event, but it does raise
    ``exec`` with the code object, whose ``co_filename`` is the file. The same
    check refuses a planted file there. A code object compiled from a cell
    ("<cell>") or a frozen module is the interpreter's or the cell's own code and
    is allowed; the rule is about *files* outside the roots.
    """
    if not policy_audit.cell_running():
        return
    if event == "import":
        _audit_import(args)
    elif event == "exec":
        _audit_exec(args)


def _audit_import(args: tuple[object, ...]) -> None:
    """Check an import event, resolving the module's file when it is unnamed."""
    if len(args) < _IMPORT_EVENT_ARGS:
        return
    module = args[0]
    filename = args[1]
    if not isinstance(module, str):
        return
    if isinstance(filename, str) and filename:
        _check_origin(module, filename)
        return
    if module in sys.modules:
        _verify_loaded(sys.modules[module], module)
        return
    # Resolving a name lists the directories on sys.path and opens a module's
    # source; both are the runtime working on the cell's behalf, the same mark
    # the policy's own import guard uses. Without it the audit hook refuses the
    # probe as a cell filesystem request before the origin is even known.
    with policy_audit.expected("import"):
        spec = _find_spec(module)
    if spec is None:
        return
    origin = getattr(spec, "origin", None)
    if origin in (None, "built-in", "frozen"):
        locations = getattr(spec, "submodule_search_locations", None)
        if locations:
            for location in locations:
                _check_origin(module, location)
        return
    _check_origin(module, origin)


def _find_spec(module: str) -> object | None:
    """Resolve what the path finder would load, without executing it.

    ``PathFinder`` is the default finder; the runtime installs no other. A dotted
    name is resolved one component at a time from the parent's search
    locations, so a submodule planted under an allowed package is still seen.
    """
    path: list[str] | None = None
    prefix = ""
    spec: object | None = None
    parts = module.split(".")
    for index, part in enumerate(parts):
        fullname = f"{prefix}.{part}" if prefix else part
        try:
            spec = importlib.machinery.PathFinder.find_spec(fullname, path)
        except ImportError, AttributeError, ValueError:
            return None
        if spec is None:
            return None
        prefix = fullname
        if index != len(parts) - 1:
            locations = getattr(spec, "submodule_search_locations", None)
            if not locations:
                return None
            path = [str(part) for part in locations]
    return spec


def _audit_exec(args: tuple[object, ...]) -> None:
    """Check an exec event's code object against the roots."""
    if not args:
        return
    code = args[0]
    filename = getattr(code, "co_filename", None)
    if not isinstance(filename, str) or not filename:
        return
    if filename.startswith("<") and filename.endswith(">"):
        return
    _check_origin("exec", filename)


def _check_origin(name: str, origin: object) -> None:
    """Refuse one origin outside the roots the kernel passed."""
    if _origin_allowed(origin):
        return
    message = (
        f"import or exec of {name!r} from {origin!r} is outside the skill roots "
        "the kernel passed; a cell may not add an import path"
    )
    raise SkillImportError(message)
