"""The `ai` namespace: what a cell may ask the host to do, and one route to it.

``ai`` is bound in every cell's namespace, so a cell calls ``ai.fs.read(...)``
without an import: the surface is part of the namespace the interpreter gives it,
not a module it has to find. R2.9 removes ``import`` from the cell language
entirely, which is why the binding is here and not in a stub the cell would have
to import.

Three things are true of every name under ``ai``.

* **It is a capability the host declares.** ``ai.capability.list()`` is the
  catalog; a name the host does not declare is refused with ``tool.unknown`` and
  the listing that was consulted, so a model that guesses gets the names back
  instead of a traceback.
* **It goes through one door.** ``ai.<namespace>.<member>`` reaches
  :func:`automata_runtime.ai._bridge.call`, which writes one ``call`` frame, which the
  host answers by running the capability through ``CapabilityRegistry::invoke``.
  There is no second route, and the Python suite refuses a stub whose body is
  anything but that call.
* **A refusal is typed.** It raises :class:`CapabilityError`, carrying the code
  from ``docs/errors.md``, one sentence, structured details and a correlation id.
  A cell branches on the code.

# Two layers, and why both

The modules beside this one (``capability.py``, and ``fs.py`` once R2.5 declares
the native filesystem) are **generated** from the Rust schema: real functions
with type hints and docstrings, so the model completes against them and
``help(ai.capability)`` answers in full. A capability the host declares and no
stub covers still works, because a namespace resolves an unknown member to the
bridge dynamically - which is what "a new tool appears without a codegen step at
runtime" means. The stubs are for reading; reachability is the host's table.

``vault.py``, ``lsp.py`` and ``mcp.py`` are the hand-written surfaces, because
their capabilities are declared over the vault's disk store, the language-server
registry and the MCP client rather than in the bridge's process-wide table.
``install`` binds each the same way it binds a generated module: ``help(ai.vault)``,
``help(ai.lsp)`` and ``help(ai.mcp)`` show the function's own docstring, and Python
refuses a keyword the signature does not name, instead of falling through to the
dynamic ``_Dynamic`` a namespace resolves for an unknown member.
"""

from __future__ import annotations

import json
import os
import types
from functools import cache
from typing import Protocol, cast, override

from automata_runtime.ai import _aio, _stat, _stubs
from automata_runtime.ai import _repl_mcp as _repl_mcp
from automata_runtime.ai import lsp as _lsp
from automata_runtime.ai import mcp as _mcp
from automata_runtime.ai import vault as _vault
from automata_runtime.ai._bridge import (
    attach,
    begin_cell,
    call,
    close,
    current_cell,
    deliver,
    end_cell,
)
from automata_runtime.ai._bridge import (
    bind as _bind,
)
from automata_runtime.ai._errors import CapabilityError

__all__ = [
    "CapabilityError",
    "Namespace",
    "attach",
    "begin_cell",
    "call",
    "close",
    "current_cell",
    "deliver",
    "end_cell",
    "install",
]

#: What ``help(ai)`` says.
ROOT_DOC = """The `ai` namespace: what a cell may ask the host to do.

Each attribute is a namespace - `ai.fs`, `ai.capability` - and each name under it
is a capability the host declares, run in Rust and proved deterministic or
declared not to be. `ai.capability.list()` is the catalog; `ai.capability.describe`
is the long form of one entry.

Two namespaces are the runtime's rather than the host's, and `capability.list`
does not list them because nothing about them crosses the wire: `ai.aio` drives
the loop a cell may not create for itself, and `ai`'s own `CapabilityError` is the
type a refusal raises.

`ai.stat` is the third runtime surface, and the one exception to "nothing about
them crosses the wire": its three calls - `verdict`, `score` and `preference` -
record the judgments a session makes about its own work, and each reaches the
host as a `stat.*` capability. It is bound here rather than generated because
each call validates its arguments and refuses a malformed judgment typed before
the bridge is reached: a score with no reason, a verdict with no checkable
evidence, a preference that names neither approach. `capability.list` lists
`stat.*` only when the host declares it, which this build's host does not yet.

# A namespace is the names it promises

Every name under `ai` is bound by name, never by handing over the module it came
from. That is not tidiness: a module object is a namespace of everything its
author ever named, so binding one hands a cell the module's own globals, the
modules those globals hold, and whatever those import in turn. `ai.aio` was
bound that way and `ai.aio._ASYNCIO.events.os` was `os` with the guardrails on.
`ai.aio` is now :class:`automata_runtime.ai._aio.Surface` - four calls, and a typed
refusal for the fifth name - and the generated namespaces are filled from each
stub module's `__all__` rather than from its `__dict__`, which used to bring
`__loader__`, `__spec__` and `__builtins__` along.

A refusal raises `ai.CapabilityError`, whose `code` is the stable string from
`docs/errors.md` that a cell branches on.
"""


def _shape(positional: tuple[object, ...]) -> str:
    """Name the keyword form a positional call was reaching for.

    A hint, not a promise: the runtime does not know the parameter names for a
    dynamic capability, so the names it prints are the ones a cell most often
    passes first - `path` for a filesystem call, `text` for a label. It exists so
    the refusal says what to try, because a message that only says "not that"
    leaves a model guessing, which is how the live run's cell-2 died.
    """
    guessed = ("path", "text", "name")
    return ", ".join(
        f"{guessed[index] if index < len(guessed) else 'arg'}{index + 1}={value!r}"
        for index, value in enumerate(positional)
    )


#: The environment variable the host passes the namespace prompt map through.
_MODULE_PROMPTS_ENV = "AUTOMATA_MODULE_PROMPTS"

#: Per-process cache of dynamic capability documentation, keyed by capability.
_DOCUMENTATION: dict[str, str] = {}


@cache
def _module_prompts() -> dict[str, str]:
    """Return the host-provided `__prompt__` text per namespace."""
    raw = os.environ.get(_MODULE_PROMPTS_ENV)
    if raw is None or raw == "":
        return {}
    try:
        value = json.loads(raw)
    except json.JSONDecodeError:
        return {}
    if not isinstance(value, dict):
        return {}
    return {
        str(key): item
        for key, item in value.items()
        if isinstance(key, str) and isinstance(item, str)
    }


def module_prompt(name: str) -> str:
    """Return the host-provided module prompt for `name`, or empty."""
    return _module_prompts().get(name, "")


def _render_parameters(parameters: object) -> tuple[list[str], list[str]]:
    """Render parameter names and their argument documentation."""
    names: list[str] = []
    args: list[str] = []
    if not isinstance(parameters, list):
        return names, args
    for entry in parameters:
        if not isinstance(entry, dict):
            continue
        row = cast("dict[str, object]", entry)
        name = row.get("name")
        if not isinstance(name, str):
            continue
        annotation = row.get("annotation")
        kind = annotation if isinstance(annotation, str) else "object"
        required = row.get("required")
        default = "" if required is True else " = ..."
        names.append(f"{name}: {kind}{default}")
        description = row.get("description")
        if isinstance(description, str) and description:
            args.append(f"    {name}: {description}")
    return names, args


def _render_facts(described: dict[str, object]) -> list[str]:
    """Render the determinism, deferral and cancellable facts."""
    facts: list[str] = []
    for key in ("determinism", "deferral", "cancellable"):
        value = described.get(key)
        if isinstance(value, (str, bool)):
            facts.append(f"{key}={value}")
    return facts


def _document(capability: str, described: dict[str, object]) -> str:
    """Render one `capability.describe` answer as compact Python documentation."""
    names, args = _render_parameters(described.get("parameters"))
    parts: list[str] = [f"{capability}({', '.join(names)})"]
    for key in ("summary", "docstring"):
        value = described.get(key)
        if isinstance(value, str) and value:
            parts.extend(["", value])
    if args:
        parts.extend(["", "Args:", *args])
    returns = described.get("returns")
    if isinstance(returns, str) and returns:
        parts.extend(["", f"Returns: {returns}"])
    returns_doc = described.get("returns_doc")
    if isinstance(returns_doc, str) and returns_doc:
        parts.append(f"    {returns_doc}")
    facts = _render_facts(described)
    if facts:
        parts.extend(["", "; ".join(facts)])
    return "\n".join(parts)


class _Dynamic:
    """A capability the host declares and no generated stub covers.

    Kept deliberately dumb: one keyword-argument call through the bridge, a
    repr that names what it is, and documentation loaded on demand from
    `capability.describe` the first time a cell reads `__doc__`.
    """

    def __init__(self, capability: str) -> None:
        self._capability = capability
        self._doc: str | None = None

    def _fallback_doc(self) -> str:
        """Return a pointer when no live cell can answer `capability.describe`."""
        return (
            f"<capability {self._capability}>: no generated stub; call "
            f"ai.capability.describe(name={self._capability!r}) for its signature "
            "and arguments."
        )

    @property
    @override
    def __doc__(self) -> str:
        """The capability's own documentation, fetched on first read."""
        if self._doc is not None:
            return self._doc
        cached = _DOCUMENTATION.get(self._capability)
        if cached is not None:
            self._doc = cached
            return cached
        if current_cell() is None:
            return self._fallback_doc()
        try:
            described = call("capability.describe", {"name": self._capability})
        except CapabilityError:
            return self._fallback_doc()
        if not isinstance(described, dict):
            return self._fallback_doc()
        rendered = _document(self._capability, cast("dict[str, object]", described))
        _DOCUMENTATION[self._capability] = rendered
        self._doc = rendered
        return rendered

    def __call__(
        self, *positional: object, background: bool = False, **arguments: object
    ) -> object:
        """Call the capability, or register it as a job when ``background``.

        The dynamic route has no generated signature, so the call option is the
        one keyword every capability may take. The host's descriptor is what
        decides whether ``background=True`` is permitted; a ``never`` capability
        refuses it with ``tool.invalid_argument``.

        A positional argument is refused by name rather than by Python. Every
        capability takes keyword arguments only, and the bare ``TypeError`` this
        used to raise said `_Dynamic.__call__() takes 1 positional argument but 2
        were given` - a message about this class, naming neither the capability
        nor the form that works. A model that guessed ``ai.fs.list('.')`` had
        nothing to recover from, and a live run stopped on exactly that cell.
        """
        if positional:
            code = "tool.invalid_argument"
            message = (
                f"{self._capability} takes keyword arguments only: call it as "
                f"{self._capability}({_shape(positional)}), not positionally"
            )
            raise CapabilityError(
                code,
                message,
                {"capability": self._capability, "positional": len(positional)},
            )
        return call(self._capability, arguments, background=background)

    @override
    def __repr__(self) -> str:
        return f"<capability {self._capability}>"


class Namespace(types.ModuleType):
    """One `ai.<name>` group of capabilities.

    A module rather than a plain object because a module is what `help()` reads
    properly: the generated docstring, then every stub with its own. A member no
    stub covers resolves to :class:`_Dynamic`, so a namespace the host grew after
    the stubs were generated is still reachable.
    """

    @override
    def __getattr__(self, name: str) -> object:
        if name.startswith("_"):
            raise AttributeError(name)
        return _Dynamic(f"{self.__dict__.get('_prefix', self.__name__)}.{name}")


class _VaultSurface(Protocol):
    """The `ai.vault` module's public shape, as a cell reads it.

    The binding is a `Namespace` built from `automata_runtime.ai.vault`; typing it as
    the module's surface keeps `root.vault.note_read` a real attribute rather
    than the `object` a bare namespace would expose.
    """

    __name__: str
    __all__: list[str]

    def note_read(self, path: str) -> dict[str, object]: ...


class Root(Namespace):
    """`ai` itself: one attribute per namespace, and a namespace on demand."""

    #: The refusal type, bound on `ai` so a cell has one name to catch.
    CapabilityError: type[CapabilityError]

    #: The runtime's own concurrency surface; `install` binds it.
    aio: _aio.Surface

    #: The runtime's own judgment surface; `install` binds it.
    stat: _stat.Surface

    #: The vault tools, bound from `automata_runtime.ai.vault` by `install`.
    vault: _VaultSurface

    #: The MCP convenience wrapper, bound from `_repl_mcp.wrap` by `install`.
    mcp: _repl_mcp.ReplMcpRoot

    @override
    def __getattr__(self, name: str) -> object:
        if name.startswith("_"):
            raise AttributeError(name)
        namespace = _namespace(
            f"ai.{name}",
            f"The `{name}` namespace: the capabilities the host declares under it.",
            name,
            _module_prompts().get(name, ""),
        )
        # Cached, so `ai.fs is ai.fs`: two objects for one namespace would be two
        # places a test could monkeypatch and one it could not.
        setattr(self, name, namespace)
        return namespace


def _namespace(name: str, doc: str, prefix: str, prompt: str = "") -> Namespace:
    """Build a namespace module with the name `help()` shows and the prefix it calls."""
    namespace = Namespace(name, doc)
    namespace.__dict__["_prefix"] = prefix
    namespace.__dict__["__prompt__"] = prompt
    return namespace


def _install(
    root: Root,
    name: str,
    module: types.ModuleType,
    *,
    bind_functions: bool = False,
) -> None:
    """Install one module as ``ai.<name>``, with its docstring and its names.

    A generated module and the hand-written vault/lsp modules go through the
    same function: the shape ``help()`` reads is the module's, and a second
    install path would be a second place for the name and the prefix to
    disagree. Generated stubs get the typed argument-binding wrapper; the
    hand-written modules keep their exact function identity for the callers
    that assert the surface is bound rather than reflected.
    """
    namespace = _namespace(
        f"ai.{name}",
        module.__doc__ or "",
        name,
        _module_prompts().get(name, getattr(module, "__prompt__", "")),
    )
    # The names the module publishes, and only those. Copying its `__dict__`
    # brought `__loader__`, `__spec__` and `__builtins__` with it: three
    # module-valued attributes on a namespace a cell can read, each behind a
    # name the attribute table refuses and none of them a name a cell needs. A
    # stub added to `__all__` is reachable; a global it happens to hold is not.
    published = getattr(module, "__all__", ())
    for member in published:
        value = getattr(module, member)
        if bind_functions and isinstance(value, types.FunctionType):
            value = _bind(value, name)
        namespace.__dict__[member] = value
    namespace.__dict__["__all__"] = published
    # The object a cell sees is `ai.<name>`, and `help()` should say so.
    namespace.__dict__["__name__"] = f"ai.{name}"
    namespace.__dict__["_prefix"] = name
    setattr(root, name, namespace)


@cache
def install() -> Root:
    """Build the `ai` binding once and reuse it for every cell in this process.

    Cached rather than kept in a module global: the binding is per interpreter,
    the call takes no argument, and the body is idempotent - it builds a `Root`
    from the stubs and the two hand-written surfaces, and nothing reads the
    binding while it is being built. `functools.cache` gives one `Root` per
    process, which is what `ai.fs is ai.fs` and one `ai.CapabilityError` name
    mean, and it needs no `global`.

    A snapshot neither carries nor clears the binding: the next interpreter
    installs its own, and a handle on this process's wire would be a dead
    descriptor in that one.
    """
    root = Root("ai", ROOT_DOC)
    root.CapabilityError = CapabilityError
    # `ai.aio` is the runtime's, not the host's: it drives the loop a cell may not
    # create for itself, and it is attached here rather than generated because no
    # capability crosses the wire for it. `Root.__getattr__` would otherwise
    # answer `ai.aio.sleep` with a dynamic capability call the host would refuse.
    #
    # A surface of four bound calls, never the module: `_aio` held `_ASYNCIO`,
    # and `_ASYNCIO.events.os` was `os` with the guardrails on. The reason is in
    # `_aio.Surface`; this is the line that has to keep binding the surface.
    root.aio = _aio.surface()
    # `ai.stat` is the runtime's own judgment surface too: it validates each
    # argument and refuses a malformed judgment typed, before the bridge is
    # reached, which a generated stub cannot do and a module-level public
    # function may not (the one-route test refuses a body that is not one call).
    root.stat = _stat.surface()
    for name in _stubs.NAMESPACES:
        _install(root, name, getattr(_stubs, name), bind_functions=True)
    _install(root, "vault", _vault)
    _install(root, "lsp", _lsp)
    _install(root, "mcp", _mcp)
    root.mcp = _repl_mcp.wrap(root.mcp, _mcp.list, _mcp.call)
    return root
