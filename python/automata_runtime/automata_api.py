# SPDX-License-Identifier: MIT OR Apache-2.0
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
from typing import override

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

    def module_allowed(self, module: str) -> bool:
        """Return whether the caller may see/load one registered module."""
        if module not in MODULES:
            return False
        return self.module_filter is None or module in self.module_filter

    def tool_allowed(self, canonical: str) -> bool:
        """Return whether the caller may call one canonical registered tool."""
        spec = TOOLS_BY_CANONICAL.get(canonical)
        if spec is None:
            return False
        if not self.module_allowed(spec.module):
            return False
        return self.tool_filter is None or canonical in self.tool_filter

    def allowed_modules(self) -> tuple[str, ...]:
        """Return the caller-visible module names in deterministic order."""
        return tuple(name for name in MODULE_NAMES if self.module_allowed(name))

    def allowed_tool_names(self, module: str | None = None) -> tuple[str, ...]:
        """Return allowed canonical tool names, optionally for one module."""
        return tuple(
            spec.canonical
            for spec in ALL_TOOLS
            if (module is None or spec.module == module)
            and self.tool_allowed(spec.canonical)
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
        return importlib.import_module(f"automata.{name}")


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
        "## Implicit defaults",
        "- The automata root is pre-bound and permission-scoped; modules load lazily and explicit import is harmless.",
        "- terminal run/read/wait omit id default to main; fs list, git paths and knowledge root default to the session workspace/repository root.",
        "- A run returns its last expression value; stdout/stderr/exception are captured, bounded and artifacted without manual print or truncation.",
        "- fs.edit performs an atomic write, formatter/lint pass, bounded diff summary and semantic diff event in one call; derived knowledge state is marked stale and refreshed automatically after workspace mutations.",
        "- Host tool call ids provide idempotency; no request_id argument is accepted.",
        "- A terminal run that yields running auto-subscribes the caller for one completion notification; no redundant notify is needed.",
        "- Compaction snapshots restore the terminal snapshot and tool catalog; terminal purpose is optional with a stable fallback label.",
        "- Shell/process refusals name the correct automata tool or the direct-argv program terminal.",
        "## Explicit non-implicit rules",
        "- Explicit id, path and scope arguments override every default.",
        "- Unknown terminal ids fail with a typed error and are never auto-created.",
        "- Never auto-restart, auto-retry or auto-run tests; irreversible actions such as terminate, delete, move, commit and program start remain explicit.",
    ]
    for module in MODULE_NAMES:
        lines.append(f"## automata.{module}")
        lines.extend(f"- {spec.canonical}: {spec.summary}" for spec in MODULES[module])
    return "\n".join(lines)
