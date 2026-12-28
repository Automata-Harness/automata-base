# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: C901, EM101, EM102, PLR0912, TRY003
"""Pre-bound `automata` root package runtime: registry, binding, journal and RPC gate.

The terminal bootstrap binds `automata` into fresh terminal globals before user
code runs; explicit `import automata` resolves to the same root object. Modules
load lazily and only registered canonical tools are callable. Every call routes
through :func:`invoke`, which enforces the caller's module/tool permission
filter, records the canonical identity in the action journal (even when the
model aliases a function locally) and refuses arbitrary RPC methods. `tools.*` is
never exposed.
"""

from __future__ import annotations

import builtins
import importlib
from collections.abc import Callable, Generator, Mapping
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass, field
from typing import cast, override

from automata_runtime.automata_api_spec import (
    ALL_TOOLS,
    MODULE_NAMES,
    MODULES,
    TOOLS_BY_CANONICAL,
    ToolSpec,
)
from automata_runtime.terminal_sandbox import validate_source

ROOT_DOC = """The pre-bound `automata` namespace for Python terminal tools.

Every callable has the canonical identity `automata.<module>.<tool>`. Modules
(`fs`, `git`, `knowledge`, `todo`, `workspace`, `terminal`) load lazily on
attribute access. Unregistered modules/tools and unpermitted RPC methods are
refused with the available catalog; `tools.*` does not exist."""

Transport = Callable[[str, dict[str, object]], object]


@dataclass(frozen=True, slots=True)
class ActionRecord:
    """One journal/action-log entry for a canonical tool invocation or refusal."""

    canonical: str
    outcome: str
    origin: str = "automata"
    detail: str = ""


@dataclass(slots=True)
class AutomataContext:
    """Caller identity, permission filter, transport and journal for one terminal."""

    chat_session_id: str
    terminal_id: str
    transport: Transport
    module_filter: frozenset[str] | None = None
    tool_filter: frozenset[str] | None = None
    journal: list[ActionRecord] = field(default_factory=list)
    repl_tools_provider: (
        Callable[[], tuple[Mapping[str, ToolSpec], Mapping[str, str]]] | None
    ) = None

    def dynamic_catalog(
        self,
    ) -> tuple[Mapping[str, ToolSpec], Mapping[str, str]]:
        """Return the current generation's dynamic specs and removed hints."""
        provider = self.repl_tools_provider
        if provider is None:
            return cast("tuple[Mapping[str, ToolSpec], Mapping[str, str]]", ({}, {}))
        try:
            specs, removed = provider()
        except Exception:  # noqa: BLE001 - a stale provider cannot break static tools
            return cast("tuple[Mapping[str, ToolSpec], Mapping[str, str]]", ({}, {}))
        return specs, removed

    def module_allowed(self, module: str) -> bool:
        """Return whether the caller may see/load one registered module."""
        if module not in MODULES:
            specs, _removed = self.dynamic_catalog()
            if not any(spec.module == module for spec in specs.values()):
                return False
        return self.module_filter is None or module in self.module_filter

    def tool_allowed(self, canonical: str) -> bool:
        """Return whether the caller may call one canonical registered tool."""
        spec = TOOLS_BY_CANONICAL.get(canonical)
        if spec is None:
            specs, _removed = self.dynamic_catalog()
            spec = specs.get(canonical)
        if spec is None:
            return False
        if not self.module_allowed(spec.module):
            return False
        return self.tool_filter is None or canonical in self.tool_filter

    def allowed_modules(self) -> tuple[str, ...]:
        """Return the caller-visible module names in deterministic order."""
        specs, _removed = self.dynamic_catalog()
        dynamic = {spec.module for spec in specs.values()}
        names = list(MODULE_NAMES)
        names.extend(sorted(dynamic - set(names)))
        return tuple(name for name in names if self.module_allowed(name))

    def allowed_tool_names(self, module: str | None = None) -> tuple[str, ...]:
        """Return allowed canonical tool names, optionally for one module."""
        specs, _removed = self.dynamic_catalog()
        merged: dict[str, ToolSpec] = {spec.canonical: spec for spec in ALL_TOOLS}
        for canonical, spec in specs.items():
            merged.setdefault(canonical, spec)
        return tuple(
            canonical
            for canonical in sorted(merged)
            if (module is None or merged[canonical].module == module)
            and self.tool_allowed(canonical)
        )

    def log(
        self, canonical: str, outcome: str, origin: str = "automata", detail: str = ""
    ) -> None:
        """Append one canonical action record."""
        self.journal.append(ActionRecord(canonical, outcome, origin, detail))


class AutomataToolError(RuntimeError):
    """Typed refusal for an unknown, unpermitted or unavailable automata tool."""

    def __init__(
        self,
        code: str,
        message: str,
        *,
        catalog: tuple[str, ...] = (),
    ) -> None:
        """Store the refusal code, message and optional catalog."""
        self.code = code
        self.message = message
        self.catalog = catalog
        catalog_text = f"; available tools: {', '.join(catalog)}" if catalog else ""
        super().__init__(f"{code}: {message}{catalog_text}")


_CURRENT: ContextVar[AutomataContext | None] = ContextVar(
    "automata_context", default=None
)


def current_context() -> AutomataContext | None:
    """Return the active terminal context, or None outside a terminal run."""
    return _CURRENT.get()


@contextmanager
def bind_context(context: AutomataContext) -> Generator[AutomataContext]:
    """Bind a terminal context for the duration of a `with` block."""
    token = _CURRENT.set(context)
    try:
        yield context
    finally:
        _CURRENT.reset(token)


def _refuse(
    context: AutomataContext | None,
    code: str,
    message: str,
    canonical: str,
    catalog: tuple[str, ...] = (),
) -> AutomataToolError:
    if context is not None:
        context.log(canonical, "refused", "automata", f"{code}: {message}")
    return AutomataToolError(code, message, catalog=catalog)


def invoke(
    canonical: str,
    arguments: Mapping[str, object] | None = None,
    *,
    origin: str = "automata",
) -> object:
    """Invoke one registered canonical tool through the active transport.

    Unknown tools, unpermitted calls and unbound contexts are refused before
    the transport is called; every attempt is logged with its canonical name.
    """
    context = current_context()
    if context is None:
        code = "tool.unavailable"
        message = "automata tool bridge is not bound to a terminal context"
        raise AutomataToolError(code, message, catalog=tuple(TOOLS_BY_CANONICAL))
    args = dict(arguments or {})
    spec: ToolSpec | None = TOOLS_BY_CANONICAL.get(canonical)
    if spec is None:
        specs, removed = context.dynamic_catalog()
        spec = specs.get(canonical)
        if spec is None and canonical in removed:
            allowed = context.allowed_tool_names()
            raise _refuse(
                context,
                "tool.removed",
                str(removed[canonical]),
                canonical,
                catalog=allowed,
            )
    if spec is None:
        allowed = context.allowed_tool_names()
        raise _refuse(
            context,
            "tool.unknown",
            f"unknown automata tool {canonical!r}",
            canonical,
            catalog=allowed,
        )
    if not context.tool_allowed(canonical):
        allowed = context.allowed_tool_names(spec.module)
        raise _refuse(
            context,
            "permission.denied",
            f"{canonical} is not permitted for this terminal",
            canonical,
            catalog=allowed,
        )
    try:
        result = context.transport(canonical, args)
    except AutomataToolError as error:
        context.log(canonical, "error", origin, f"{error.code}: {error.message}")
        raise
    except BaseException as error:
        context.log(canonical, "error", origin, f"{type(error).__name__}: {error}")
        code = "tool.unavailable"
        message = f"{canonical} transport failed: {error}"
        raise AutomataToolError(
            code, message, catalog=context.allowed_tool_names(spec.module)
        ) from error
    context.log(canonical, "ok", origin)
    return result


def rpc_call(method: str, arguments: Mapping[str, object] | None = None) -> object:
    """Direct RPC entry: only canonical registered methods pass the same gate."""
    return invoke(method, arguments, origin="rpc")


def module_attribute_error(module: str, attribute: str) -> AttributeError:
    """Build the catalog-bearing error for an unknown module attribute."""
    context = current_context()
    canonical = f"automata.{module}.{attribute}"
    allowed = (
        context.allowed_tool_names(module)
        if context
        else tuple(spec.canonical for spec in MODULES.get(module, ()))
    )
    if context is not None:
        context.log(
            canonical, "refused", "automata", "tool.unknown: unknown module attribute"
        )
    catalog = ", ".join(allowed) if allowed else "none"
    message = (
        f"tool.unknown: unknown automata tool {canonical!r}; available tools: {catalog}"
    )
    return AttributeError(message)


class _ModuleSurface:
    """Safe view of one generated module without exposing its module object."""

    __slots__ = ("_module", "_name")

    def __init__(self, name: str, module: object) -> None:
        self._name = name
        self._module = module

    @override
    def __dir__(self) -> list[str]:
        names = [item for item in dir(self._module) if not item.startswith("_")]
        context = current_context()
        if context is not None:
            specs, _removed = context.dynamic_catalog()
            prefix = f"automata.{self._name}."
            names.extend(
                canonical.rsplit(".", 1)[-1]
                for canonical in specs
                if canonical.startswith(prefix) and context.tool_allowed(canonical)
            )
        return sorted(set(names) | {"__all__", "__doc__", "__name__"})

    def __getattr__(self, name: str) -> object:
        if name.startswith("_") and name not in {"__all__", "__doc__", "__name__"}:
            raise AttributeError(name)
        if name == "__name__":
            return f"automata.{self._name}"
        namespace = getattr(self._module, "__dict__", {})
        if name in namespace:
            return namespace[name]
        canonical = f"automata.{self._name}.{name}"
        context = current_context()
        specs, removed = context.dynamic_catalog() if context else ({}, {})
        if canonical in specs:
            return _DynamicTool(canonical)
        if canonical in removed:
            return _RemovedTool(canonical, str(removed[canonical]))
        raise module_attribute_error(self._name, name)

    @override
    def __repr__(self) -> str:
        return f"<automata module {self._name}>"


_MODULE_SURFACES: dict[str, _ModuleSurface] = {}


class AutomataRoot:
    """Lazy root namespace handed to every terminal as `automata`."""

    __slots__ = ()

    def visible_modules(self) -> tuple[str, ...]:
        """Return the caller-visible module names."""
        context = current_context()
        return context.allowed_modules() if context else MODULE_NAMES

    @override
    def __dir__(self) -> list[str]:
        """Return sorted caller-visible module names and root attributes."""
        return sorted(set(super().__dir__()) | set(self.visible_modules()))

    def __getattr__(self, name: str) -> object:
        """Lazily load an allowed module or refuse with the module catalog."""
        context = current_context()
        allowed = context.allowed_modules() if context else MODULE_NAMES
        if name not in MODULES:
            specs, removed = context.dynamic_catalog() if context else ({}, {})
            dynamic_modules = {spec.module for spec in specs.values()}
            removed_modules = {
                canonical.split(".")[1]
                for canonical in removed
                if canonical.startswith("automata.")
            }
            if name in dynamic_modules or name in removed_modules:
                if context is not None and not context.module_allowed(name):
                    catalog = ", ".join(allowed) if allowed else "none"
                    raise AttributeError(
                        f"permission.denied: automata module {name!r} is not permitted; "
                        f"available modules: {catalog}"
                    )
                return _DynamicModule(name)
            catalog = ", ".join(allowed) if allowed else "none"
            if context is not None:
                context.log(
                    f"automata.{name}",
                    "refused",
                    "automata",
                    "tool.unknown: unknown module",
                )
            message = (
                f"tool.unknown: unknown automata module {name!r}; "
                f"available modules: {catalog}"
            )
            raise AttributeError(message)
        if name not in allowed:
            catalog = ", ".join(allowed) if allowed else "none"
            if context is not None:
                context.log(
                    f"automata.{name}",
                    "refused",
                    "automata",
                    "permission.denied: module not permitted",
                )
            message = (
                f"permission.denied: automata module {name!r} is not permitted; "
                f"available modules: {catalog}"
            )
            raise AttributeError(message)
        surface = _MODULE_SURFACES.get(name)
        if surface is None:
            surface = _ModuleSurface(name, importlib.import_module(f"automata.{name}"))
            _MODULE_SURFACES[name] = surface
        return surface


class _DynamicTool:
    """Callable proxy for one dynamic REPL-Tool resolved per call."""

    __slots__ = ("_canonical",)

    def __init__(self, canonical: str) -> None:
        self._canonical = canonical

    @property
    def __name__(self) -> str:
        return self._canonical.rsplit(".", 1)[-1]

    @property
    @override
    def __doc__(self) -> str:
        context = current_context()
        specs: Mapping[str, ToolSpec] = (
            context.dynamic_catalog()[0]
            if context
            else cast("Mapping[str, ToolSpec]", {})
        )
        spec = specs.get(self._canonical)
        return spec.summary if spec is not None else ""

    def __call__(self, *args: object, **kwargs: object) -> object:
        context = current_context()
        if context is None:
            raise AutomataToolError(
                "tool.unavailable",
                "automata tool bridge is not bound to a terminal context",
            )
        specs, removed = context.dynamic_catalog()
        if self._canonical in removed and self._canonical not in specs:
            raise AutomataToolError(
                "tool.removed",
                str(removed[self._canonical]),
                catalog=context.allowed_tool_names(),
            )
        spec = specs.get(self._canonical)
        if spec is None:
            raise AutomataToolError(
                "tool.unknown",
                f"unknown automata tool {self._canonical!r}",
                catalog=context.allowed_tool_names(),
            )
        if len(args) > len(spec.parameters):
            raise AutomataToolError(
                "tool.invalid_argument",
                f"{self._canonical} takes at most {len(spec.parameters)} positional arguments",
            )
        arguments: dict[str, object] = {}
        for index, value in enumerate(args):
            parameter = spec.parameters[index]
            if parameter.keyword_only:
                raise AutomataToolError(
                    "tool.invalid_argument",
                    f"{self._canonical} parameter {parameter.name!r} is keyword-only",
                )
            arguments[parameter.name] = value
        names = {parameter.name for parameter in spec.parameters}
        for key, value in kwargs.items():
            if key not in names:
                raise AutomataToolError(
                    "tool.invalid_argument",
                    f"{self._canonical} does not take {key!r}",
                )
            if key in arguments:
                raise AutomataToolError(
                    "tool.invalid_argument",
                    f"{self._canonical} got multiple values for {key!r}",
                )
            arguments[key] = value
        for parameter in spec.parameters:
            if parameter.name not in arguments:
                if parameter.required:
                    raise AutomataToolError(
                        "tool.invalid_argument",
                        f"{self._canonical} requires {parameter.name!r}",
                    )
                if parameter.unset:
                    continue
                arguments[parameter.name] = parameter.default
        return invoke(self._canonical, arguments)

    @override
    def __repr__(self) -> str:
        return f"<automata tool {self._canonical}>"


class _RemovedTool:
    """Proxy for a removed tool that raises the typed tool.removed refusal."""

    __slots__ = ("_canonical", "_hint")

    def __init__(self, canonical: str, hint: str) -> None:
        self._canonical = canonical
        self._hint = hint

    def __call__(self, *args: object, **kwargs: object) -> object:  # noqa: ARG002
        context = current_context()
        if context is not None:
            context.log(
                self._canonical,
                "refused",
                "automata",
                f"tool.removed: {self._hint}",
            )
        catalog = context.allowed_tool_names() if context else ()
        raise AutomataToolError("tool.removed", self._hint, catalog=catalog)

    @override
    def __repr__(self) -> str:
        return f"<removed automata tool {self._canonical}>"


class _DynamicModule:
    """Lazy module proxy resolving dynamic tools against the current generation."""

    __slots__ = ("_module",)

    def __init__(self, module: str) -> None:
        self._module = module

    @override
    def __dir__(self) -> list[str]:
        context = current_context()
        specs, _removed = context.dynamic_catalog() if context else ({}, {})
        prefix = f"automata.{self._module}."
        names = [
            canonical.rsplit(".", 1)[-1]
            for canonical in specs
            if canonical.startswith(prefix)
        ]
        return sorted(set(names))

    def __getattr__(self, name: str) -> object:
        canonical = f"automata.{self._module}.{name}"
        context = current_context()
        specs, removed = context.dynamic_catalog() if context else ({}, {})
        if canonical in specs:
            return _DynamicTool(canonical)
        if canonical in removed:
            return _RemovedTool(canonical, str(removed[canonical]))
        if context is not None:
            context.log(
                canonical,
                "refused",
                "automata",
                "tool.unknown: unknown module attribute",
            )
            catalog = context.allowed_tool_names(self._module)
            raise AttributeError(
                f"tool.unknown: unknown automata tool {canonical!r}; "
                f"available tools: {', '.join(catalog) if catalog else 'none'}"
            )
        raise AttributeError(canonical)

    @override
    def __repr__(self) -> str:
        return f"<automata dynamic module {self._module}>"


_ROOT = AutomataRoot()


def get_root() -> AutomataRoot:
    """Return the singleton pre-bound automata root object."""
    return _ROOT


def fresh_terminal_globals() -> dict[str, object]:
    """Return fresh executable globals with `automata` bound and no `tools`."""
    return {
        "__name__": "__terminal__",
        "__builtins__": builtins,
        "automata": get_root(),
    }


def run_terminal_source(
    source: str,
    context: AutomataContext,
    *,
    validate: bool = True,
) -> dict[str, object]:
    """Execute source in fresh terminal globals with the implicit automata binding."""
    if validate:
        validate_source(source)
    namespace = fresh_terminal_globals()
    with bind_context(context):
        exec(compile(source, "<terminal>", "exec"), namespace)  # noqa: S102
    return namespace


def prompt_text() -> str:
    """Render the canonical module/tool prompt without legacy `tools.*` names."""
    lines: list[str] = [
        "Python terminals expose the pre-bound `automata` package.",
        "Call canonical automata.<module>.<tool> functions without identity arguments.",
        "## Workflow",
        "- Each Python terminal is a persistent REPL: names, constants, functions and imports defined by one run stay available to later runs in that terminal, like a Jupyter notebook. Reuse earlier bindings instead of redefining them.",
        '- A Chat Session owns multiple terminals: `main` exists by default; `terminal.create(id="worker")` makes a sibling with its own persistent namespace for isolated or simultaneous work. Inspect them with `terminal.list` or `terminal.status(id=...)`; one terminal has one active run, and a second busy run is refused with `terminal.busy`.',
        "- `terminal.run(code=..., id=...)` runs Python in that terminal and returns its last expression; omit id for main. A long run yields state `running` in the background and auto-subscribes the caller, so continue other work and collect with `terminal.wait` or `terminal.read` instead of polling; `terminal.notify` is only for an explicit subscription. `terminal.interrupt` cancels an active run; `terminal.terminate` retires a terminal explicitly.",
        '- For an external process, create a program terminal with `terminal.create(id=..., kind="program")` and call `terminal.start(id=..., argv=[...], cwd=..., env=...)`: direct argv only, with no shell string, shell interpreter, script shebang or interactive stdin. The bounded result carries stdout/stderr text, exit status, duration, cursor, artifacts and state.',
        "- Batch independent reads, searches, edits and checks in one cell or tool turn, and batch multiple terminal calls in one model output: calls execute in emitted order. Keep dependent steps separate; avoid concurrent edits to the same workspace files from different terminals.",
        "## Implicit defaults",
        "- The automata root is pre-bound and permission-scoped; modules load lazily and explicit import is harmless.",
        "- `tools` and `bash` are not bound names in cells; use canonical `automata.<module>.<tool>` calls (legacy `ai.*` bridge capabilities remain available).",
        "- `ai.fs.read` returns its slice under the `text` field (not `content`); `ai.knowledge.symbol_search` takes `budget_tokens` (not `limit`).",
        "- A missing derived knowledge graph or REPL-Tool knowledge index builds automatically on the first knowledge tool call.",
        "- terminal run/read/wait omit id default to main; fs list, git paths and knowledge root default to the session workspace/repository root.",
        "- A run returns its last expression value; stdout/stderr/exception are captured, bounded and artifacted without manual print or truncation.",
        "- fs.edit performs an atomic write, formatter/lint pass, bounded diff summary and semantic diff event in one call; derived knowledge state is marked stale and refreshed automatically after workspace mutations.",
        "- Host tool call ids provide idempotency; no request_id argument is accepted.",
        "- A terminal run that yields running auto-subscribes the caller for one completion notification; no redundant notify is needed.",
        "- Compaction snapshots restore the terminal snapshot and tool catalog; terminal purpose is optional with a stable fallback label.",
        "- Direct bash/shell execution is forbidden in Python terminals; use the direct-argv program terminal tool with explicit non-shell argv for a process, or automata.fs/git/knowledge/todo/workspace for files, repositories, index, tasks and workspace.",
        "- Shell/process refusals name the correct automata tool or the direct-argv program terminal; bash is not an activated REPL-Tool.",
        "## Explicit non-implicit rules",
        "- Explicit id, path and scope arguments override every default.",
        "- Unknown terminal ids fail with a typed error and are never auto-created.",
        "- Never auto-restart, auto-retry or auto-run tests; irreversible actions such as terminate, delete, move, commit and program start remain explicit.",
    ]
    for module in MODULE_NAMES:
        lines.append(f"## automata.{module}")
        lines.extend(f"- {spec.canonical}: {spec.summary}" for spec in MODULES[module])
    return "\n".join(lines)
