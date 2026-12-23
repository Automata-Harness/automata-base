"""The skill worker: one request, one call, one answer.

A skill with ``[python].pure = false`` runs in a process of its own, outside the
cell. The host starts this module with a landlock profile built from the
skill's declared permissions, writes one JSON object to stdin, and reads one
JSON object from stdout. There is no loop: a worker serves one call, which is
what makes "per non-pure skill call" a lifetime rather than a pool whose
teardown nobody owns.

The request is::

    {"skill": "...", "tool": "...", "module": "...", "attribute": "...",
     "arguments": {...}}

``module`` and ``attribute`` are chosen by the host from the skill's
``[tools.<name>]`` entry, never by the cell, and the worker refuses a module
that does not resolve inside ``AUTOMATA_SKILL_ROOT``. The answer is
``{"ok": true, "value": ...}`` or ``{"ok": false, "error": {...}}``; a skill
that raises is a typed answer, not a silent empty frame.

The skill's stdout is not the wire. At startup this module saves the real
stdout descriptor and points fd 1 at stderr, so a skill that prints while it is
imported or called writes to the worker's stderr log; the answer is written to
the saved descriptor afterwards. A print can therefore never be mistaken for
the answer by the host, which reads the first stdout line.

This module is host code, not cell code. It deliberately does not install the
cell's import policy: a non-pure skill is allowed to import the modules the
cell refuses, and the boundary for that authority is the sandbox profile and
the declared permissions, not this file.
"""

from __future__ import annotations

import importlib
import json
import os
import sys
from pathlib import Path
from typing import TYPE_CHECKING, cast

if TYPE_CHECKING:
    from types import ModuleType

#: The variable naming the private skill copy the module must come from.
ROOT_ENV = "AUTOMATA_SKILL_ROOT"

#: The longest exception message one answer carries, before stderr has it.
MESSAGE_MAX_CHARS = 2000

#: The stages a refusal names. Constants rather than literals because EM101
#: refuses an exception built around a bare string, and the stage is part of
#: the wire answer the host reads.
REQUEST = "request"
PATH = "path"
IMPORT = "import"
ATTRIBUTE = "attribute"
CALL = "call"
RESULT = "result"


class WorkerError(Exception):
    """One refusal, already shaped for the host's answer.

    ``kind`` is the stage (``request``, ``path``, ``import``, ``attribute``,
    ``call``, ``result``) and ``type`` is the Python exception class when
    there was one. The host turns both into structured details, so a model can
    branch without reading a traceback.
    """

    __slots__ = ("kind", "message", "type")

    def __init__(self, kind: str, message: str, type_name: str = "") -> None:
        """Keep the stage, the sentence and the exception class."""
        super().__init__(message)
        self.kind = kind
        self.message = message
        self.type = type_name


def main() -> int:
    """Read one request, answer it, and exit.

    Returns:
        Zero when a well-formed answer was written, one when stdin or stdout
            failed. A refusal of the request itself is still a zero exit: the
            host reads the typed answer, and a non-zero status would make it
            reach for stderr instead.

    """
    try:
        wire = os.dup(1)
        os.dup2(2, 1)
    except OSError:
        return 1
    line = sys.stdin.readline()
    if not line:
        return _fail(WorkerError(REQUEST, "the worker received no request"), wire)
    try:
        request = _request(line)
        value = _call(request)
        return _answer({"ok": True, "value": value}, wire)
    except WorkerError as refusal:
        return _fail(refusal, wire)
    except Exception as error:  # noqa: BLE001 - the worker's last boundary
        return _fail(WorkerError(CALL, str(error), type(error).__name__), wire)


def _request(line: str) -> dict[str, object]:
    """Parse and validate the one request line."""
    try:
        value = json.loads(line)
    except json.JSONDecodeError as error:
        raise WorkerError(REQUEST, f"the request is not JSON: {error}") from error
    if not isinstance(value, dict):
        raise WorkerError(REQUEST, "the request is not a JSON object")
    request = value
    for key in ("skill", "tool", "module", "attribute"):
        item = request.get(key)
        if not isinstance(item, str) or not item:
            raise WorkerError(REQUEST, f"`{key}` is not a non-empty string")
    arguments = request.get("arguments")
    if not isinstance(arguments, dict):
        raise WorkerError(REQUEST, "`arguments` is not a JSON object")
    return cast("dict[str, object]", value)


def _call(request: dict[str, object]) -> object:
    """Import the declared module and call the declared attribute."""
    module = _module(request)
    attribute = request["attribute"]
    if not isinstance(attribute, str) or not attribute.isidentifier():
        raise WorkerError(REQUEST, f"`{attribute}` is not a Python identifier")
    function = getattr(module, attribute, None)
    if function is None:
        raise WorkerError(
            ATTRIBUTE, f"{module.__name__!r} has no attribute {attribute!r}"
        )
    if not callable(function):
        raise WorkerError(ATTRIBUTE, f"{module.__name__}.{attribute} is not callable")
    arguments = request["arguments"]
    try:
        value = function(arguments)
    except Exception as error:
        raise WorkerError(CALL, str(error), type(error).__name__) from error
    try:
        json.dumps(value)
    except (TypeError, ValueError) as error:
        raise WorkerError(
            RESULT,
            f"the tool returned a value JSON cannot carry: {error}",
            type(error).__name__,
        ) from error
    return value


def _module(request: dict[str, object]) -> ModuleType:
    """Resolve the declared module inside the private skill root and import it."""
    name = request["module"]
    if not isinstance(name, str):
        raise WorkerError(REQUEST, "`module` is not a non-empty string")
    root = _root()
    path = _module_path(root, name)
    try:
        module = importlib.import_module(name)
    except Exception as error:
        raise WorkerError(IMPORT, str(error), type(error).__name__) from error
    origin = getattr(module, "__file__", None)
    if not isinstance(origin, str):
        raise WorkerError(PATH, f"{name!r} has no file, so its origin is unknown")
    try:
        resolved = Path(origin).resolve()
    except OSError as error:
        raise WorkerError(PATH, f"{name!r} could not be resolved: {error}") from error
    if resolve_relative(resolved, root) is False:
        raise WorkerError(
            PATH,
            f"{name!r} came from {resolved}, outside the skill root {root}",
        )
    if not path.is_file():
        raise WorkerError(PATH, f"{name!r} does not resolve to a file under {root}")
    return module


def _root() -> Path:
    """Read and validate the private skill root."""
    raw = os.environ.get(ROOT_ENV)
    if raw is None or raw == "":
        raise WorkerError(PATH, f"{ROOT_ENV} is not set")
    root = Path(raw)
    if not root.is_absolute():
        raise WorkerError(PATH, f"{ROOT_ENV} is not an absolute path: {raw}")
    try:
        root = root.resolve()
    except OSError as error:
        raise WorkerError(PATH, f"{ROOT_ENV} cannot be resolved: {error}") from error
    if not root.is_dir():
        raise WorkerError(PATH, f"{ROOT_ENV} is not a directory: {root}")
    return root


def _module_path(root: Path, name: str) -> Path:
    """Map a dotted module name to the file the skill ships."""
    parts = name.split(".")
    if not all(part.isidentifier() for part in parts):
        raise WorkerError(REQUEST, f"`{name}` is not a dotted Python module")
    plain = root.joinpath(*parts).with_suffix(".py")
    package = root.joinpath(*parts, "__init__.py")
    for candidate in (plain, package):
        if candidate.is_file():
            try:
                resolved = candidate.resolve()
            except OSError as error:
                raise WorkerError(
                    PATH, f"{candidate} could not be resolved: {error}"
                ) from error
            if resolve_relative(resolved, root) is True:
                return resolved
    raise WorkerError(PATH, f"`{name}` does not resolve to a file under {root}")


def resolve_relative(path: Path, root: Path) -> bool:
    """Whether ``path`` is ``root`` or below it, after both are resolved."""
    try:
        return path.resolve().is_relative_to(root.resolve())
    except OSError:
        return False


def _answer(value: dict[str, object], wire: int) -> int:
    """Write one answer line to the descriptor saved before the skill ran."""
    try:
        with os.fdopen(wire, "w", encoding="utf-8") as stream:
            stream.write(json.dumps(value) + "\n")
            stream.flush()
    except OSError:
        return 1
    return 0


def _fail(refusal: WorkerError, wire: int) -> int:
    """Write one refusal line and return the exit status it earns."""
    message = refusal.message[:MESSAGE_MAX_CHARS]
    answer: dict[str, object] = {
        "ok": False,
        "error": {
            "kind": refusal.kind,
            "type": refusal.type,
            "message": message,
        },
    }
    return _answer(answer, wire)


if __name__ == "__main__":
    raise SystemExit(main())
