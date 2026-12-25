# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: C901, EM101, EM102, FBT001, PERF401, PLR0911, PLR0912, PLR0913, PLR0917, PLR2004, TRY003, TRY301, TRY004
"""Daemon-side host for the canonical `automata` terminal API.

The host owns terminal identity, lifecycle, journaling and domain-tool
execution. Python terminal code only calls generated stubs, which send one
canonical method over the scoped RPC socket; the host binds caller identity,
runs the same bundled REPL-Tool packages through isolated workers, and exposes
the JSON terminal tool twins from the same dispatcher so both surfaces share
state transitions, error codes and journal action names.
"""

from __future__ import annotations

import ast
import contextlib
import copy
import io
import json
import os
import re
import sys
import threading
import time
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, cast

from automata_runtime.automata_api import (
    AutomataContext,
    AutomataToolError,
    bind_context,
    fresh_terminal_globals,
)
from automata_runtime.automata_api_spec import (
    MODULES,
    TOOLS_BY_CANONICAL,
    ToolSpec,
)
from automata_runtime.fs_host import WorkspaceFs
from automata_runtime.repl_tools import (
    ReplToolError,
    ToolFunction,
    _descriptor_from_env,
    _load_function,
    _PackageWorker,
)
from automata_runtime.terminal_sandbox import (
    TerminalSandboxError,
    validate_source,
)

if TYPE_CHECKING:
    from collections.abc import Callable

TERMINAL_SCHEMA = "automata.terminal.v1"
RUN_SCHEMA = "automata.terminal-run.v1"
SNAPSHOT_SCHEMA = "automata.terminal-snapshot.v1"
ID_PATTERN = re.compile(r"^[a-z][a-z0-9_-]{0,31}$")
MAIN_ID = "main"
DEFAULT_MAX_TERMINALS = 16
MAX_PURPOSE_CHARS = 128
MAX_REASON_CHARS = 256
MAX_TRANSCRIPT_REF_CHARS = 256
MAX_STDOUT_CHARS = 16_384
MAX_LAST_EXPR_CHARS = 4_096
MAX_EXCEPTION_CHARS = 2_048
MAX_READ_CHARS = 16_384
JSON_TERMINAL_TOOLS: dict[str, str] = {
    f"terminal_{spec.name}": spec.canonical for spec in MODULES["terminal"]
}


def _now_ms() -> int:
    return int(time.time() * 1000)


def _clip(text: str, limit: int) -> tuple[str, bool]:
    if len(text) <= limit:
        return text, False
    return text[:limit], True


def _valid_chat_id(chat_session_id: str) -> bool:
    return (
        isinstance(chat_session_id, str)
        and bool(chat_session_id.strip())
        and len(chat_session_id) <= 128
        and not any(ord(ch) < 32 or ord(ch) == 127 for ch in chat_session_id)
    )


@dataclass(frozen=True, slots=True)
class JournalRecord:
    """One canonical action-journal entry owned by the host."""

    seq: int
    ts_ms: int
    chat_session_id: str
    terminal_id: str
    canonical: str
    outcome: str
    origin: str = "automata"
    detail: str = ""


@dataclass(slots=True)
class Tombstone:
    """Retired terminal identity retained for audit and transcript lookup."""

    id: str
    chat_session_id: str
    kind: str
    reason: str
    terminated_at_ms: int
    transcript_ref: str


@dataclass(slots=True)
class TerminalSession:
    """One live terminal with its isolated Python globals and transcript."""

    id: str
    chat_session_id: str
    kind: str
    purpose: str
    created_at_ms: int
    namespace: dict[str, object] = field(default_factory=dict)
    state: str = "idle"
    cursor: str = "c0"
    unread: int = 0
    active_run_id: str | None = None
    program: dict[str, object] | None = None
    runs: list[dict[str, object]] = field(default_factory=list)
    events: list[dict[str, object]] = field(default_factory=list)
    event_seq: int = 0
    run_seq: int = 0
    cancel_requested: bool = False

    def summary(self, caller_chat_session_id: str) -> dict[str, object]:
        """Return the closed terminal summary projection for one caller."""
        return {
            "schema": TERMINAL_SCHEMA,
            "id": self.id,
            "chat_session_id": self.chat_session_id,
            "kind": self.kind,
            "state": self.state,
            "owner_chat_session_id": self.chat_session_id,
            "read_only": caller_chat_session_id != self.chat_session_id,
            "purpose": self.purpose,
            "created_at_ms": self.created_at_ms,
            "cursor": self.cursor,
            "unread": self.unread,
            "active_run_id": self.active_run_id,
            "program": self.program,
        }


@dataclass(slots=True)
class _ChatState:
    chat_session_id: str
    terminals: dict[str, TerminalSession] = field(default_factory=dict)
    tombstones: dict[str, Tombstone] = field(default_factory=dict)


@dataclass(slots=True)
class _PackageRuntime:
    namespace: str
    directory: Path
    tools: dict[str, ToolFunction]
    prompt: str = ""


def _parse_package(directory: Path) -> dict[str, object] | None:
    """Read one bundled REPL-Tool manifest into the host descriptor shape."""
    manifest = directory / "tool.toml"
    if not directory.is_dir() or not manifest.is_file():
        return None
    try:
        with manifest.open("rb") as handle:
            parsed = tomllib.load(handle)
        package = parsed.get("package")
        tools = parsed.get("tools")
        if not isinstance(package, dict) or not isinstance(tools, dict):
            raise ValueError("missing [package] or [tools]")
        name = package.get("name")
        namespace = package.get("namespace") or (
            name.replace("-", "_") if isinstance(name, str) else None
        )
        if not isinstance(namespace, str) or namespace not in MODULES:
            return None
        declared: list[dict[str, object]] = []
        for tool_name, raw in tools.items():
            if not isinstance(raw, dict) or not isinstance(raw.get("entry"), str):
                raise ValueError(f"tool {tool_name!r} has no entry")
            module, sep, attribute = raw["entry"].partition(":")
            if not sep or not module or not attribute.isidentifier():
                raise ValueError(f"tool {tool_name!r} entry is not module:attribute")
            declared.append(
                {
                    "name": tool_name,
                    "module": module,
                    "attribute": attribute,
                    "description": str(raw.get("description", "")),
                }
            )
        if not declared:
            raise ValueError("package declares no tools")
        permissions = parsed.get("permissions", {})
        if not isinstance(permissions, dict):
            permissions = {}
        filesystem: list[dict[str, str]] = []
        for grant in permissions.get("filesystem", []) or []:
            if isinstance(grant, str) and ":" in grant:
                access, path = grant.split(":", 1)
                filesystem.append({"access": access, "path": path})
        return {
            "name": name,
            "namespace": namespace,
            "description": str(package.get("description", "")),
            "prompt": str(package.get("prompt", "")),
            "directory": str(directory.resolve()),
            "permissions": {
                "filesystem": filesystem,
                "network": bool(permissions.get("network", False)),
                "subprocess": bool(permissions.get("subprocess", False)),
            },
            "tools": declared,
        }
    except Exception as error:  # noqa: BLE001 - isolate a broken package
        sys.stderr.write(f"terminal-host: {manifest}: {error}\n")
        return None


def _discover_packages(
    workspace_root: Path,
    bundled_tools: Path | None,
) -> list[dict[str, object]]:
    """Load package descriptors from env, workspace roots or bundled tools."""
    descriptor = _descriptor_from_env()
    if descriptor is not None:
        return descriptor
    roots: list[Path] = []
    marker = workspace_root / ".automata"
    for candidate in (marker / "tools", marker / "repl-tools"):
        if candidate.is_dir():
            roots.append(candidate)
    automata_home = os.environ.get("AUTOMATA_HOME")
    user_root = (
        Path(automata_home)
        if automata_home is not None and automata_home != ""
        else Path.home() / ".automata"
    )
    for candidate in (user_root / "tools", user_root / "repl-tools"):
        if candidate.is_dir():
            roots.append(candidate)
    env_bundled = os.environ.get("AUTOMATA_BUNDLED_TOOLS")
    if bundled_tools is not None and bundled_tools.is_dir():
        roots.append(bundled_tools)
    elif env_bundled is not None and env_bundled.strip() != "":
        candidate = Path(env_bundled)
        if candidate.is_dir():
            roots.append(candidate)
    else:
        default_bundled = (
            Path(__file__).resolve().parents[2] / "extensions" / "repl-tools"
        )
        if default_bundled.is_dir():
            roots.append(default_bundled)
    packages: list[dict[str, object]] = []
    seen: set[str] = set()
    for root in roots:
        try:
            entries = sorted(root.iterdir(), key=lambda entry: entry.name)
        except OSError:
            continue
        for directory in entries:
            if not directory.is_dir():
                continue
            package = _parse_package(directory)
            if package is None:
                continue
            name = str(package.get("name"))
            if name in seen:
                continue
            seen.add(name)
            packages.append(package)
    return packages


def _bind_arguments(spec: ToolSpec, arguments: dict[str, object]) -> dict[str, object]:
    """Validate argument names and fill declared defaults for one tool."""
    names = {param.name for param in spec.parameters}
    unknown = sorted(set(arguments) - names)
    if unknown:
        raise AutomataToolError(
            "tool.invalid_argument",
            f"{spec.canonical} does not take {unknown[0]!r}",
        )
    bound: dict[str, object] = {}
    for param in spec.parameters:
        if param.name in arguments:
            bound[param.name] = arguments[param.name]
        elif param.required:
            raise AutomataToolError(
                "tool.invalid_argument",
                f"{spec.canonical} requires {param.name!r}",
            )
        elif param.unset:
            continue
        else:
            bound[param.name] = param.default
    return bound


class TerminalHost:
    """Daemon-side owner of terminals, domain tools, journal and JSON twins."""

    def __init__(
        self,
        workspace_root: str | Path,
        *,
        session_dir: str | Path | None = None,
        state_dir: str | Path | None = None,
        bundled_tools: str | Path | None = None,
        packages: list[dict[str, object]] | str | None = None,
        authorize: Callable[[str, str], None] | None = None,
    ) -> None:
        """Create a host for one workspace and optional state/session dirs."""
        self.workspace_root = Path(workspace_root).resolve()
        self.session_dir = (
            Path(session_dir).resolve() if session_dir is not None else None
        )
        self.state_dir = Path(state_dir).resolve() if state_dir is not None else None
        self.bundled_tools = (
            Path(bundled_tools).resolve() if bundled_tools is not None else None
        )
        self.authorize = authorize
        if isinstance(packages, str):
            parsed = json.loads(packages)
            self._package_descriptors = [
                item for item in parsed if isinstance(item, dict)
            ]
        else:
            self._package_descriptors = packages
        self._packages: dict[str, _PackageRuntime] | None = None
        self._chats: dict[str, _ChatState] = {}
        self._journal: list[JournalRecord] = []
        self._journal_seq = 0
        self._subscriptions: list[dict[str, object]] = []
        self._transcripts: dict[str, list[dict[str, object]]] = {}
        self._lock = threading.RLock()
        self._condition = threading.Condition(self._lock)
        self.fs = WorkspaceFs(self.workspace_root, authorize=authorize)

    # ------------------------------------------------------------ lifecycle

    def _ensure_chat(self, chat_session_id: str) -> _ChatState:
        if not _valid_chat_id(chat_session_id):
            raise AutomataToolError(
                "terminal.invalid_argument",
                "chat_session_id must be non-empty, bounded and single-line",
            )
        chat = self._chats.get(chat_session_id)
        if chat is None:
            now = _now_ms()
            main = TerminalSession(
                id=MAIN_ID,
                chat_session_id=chat_session_id,
                kind="python",
                purpose="default python terminal",
                created_at_ms=now,
                namespace=fresh_terminal_globals(),
            )
            chat = _ChatState(chat_session_id, {MAIN_ID: main})
            self._chats[chat_session_id] = chat
        return chat

    def _packages_or_load(self) -> dict[str, _PackageRuntime]:
        if self._packages is not None:
            return self._packages
        descriptors = self._package_descriptors
        if descriptors is None:
            descriptors = _discover_packages(self.workspace_root, self.bundled_tools)
        packages: dict[str, _PackageRuntime] = {}
        for package in descriptors:
            namespace = package.get("namespace")
            directory = package.get("directory")
            tools = package.get("tools")
            if (
                not isinstance(namespace, str)
                or namespace not in MODULES
                or not isinstance(directory, str)
                or not isinstance(tools, list)
            ):
                continue
            package_dir = Path(directory)
            if not package_dir.is_dir():
                continue
            permissions = package.get("permissions", {})
            if not isinstance(permissions, dict):
                permissions = {}
            roots: list[dict[str, object]] = []
            for grant in permissions.get("filesystem", []) or []:
                if not isinstance(grant, dict):
                    continue
                raw_path = grant.get("path")
                access = grant.get("access", "read")
                if not isinstance(raw_path, str):
                    continue
                if Path(raw_path).is_absolute():
                    resolved = Path(raw_path).resolve()
                else:
                    cleaned = raw_path.rstrip("*").rstrip("/")
                    cleaned = cleaned.removeprefix("./")
                    resolved = (
                        self.workspace_root
                        if cleaned in ("", ".")
                        else (self.workspace_root / cleaned).resolve()
                    )
                roots.append({"path": str(resolved), "write": access == "write"})
            if not roots and self.session_dir is not None:
                roots.append({"path": str(self.session_dir), "write": False})
            env: dict[str, str] = {"AUTOMATA_WORKSPACE_ROOT": str(self.workspace_root)}
            if self.session_dir is not None:
                env["AUTOMATA_SESSION_DIR"] = str(self.session_dir)
            worker = _PackageWorker(
                str(package_dir.resolve()),
                cwd=str(self.workspace_root),
                env=env,
            )
            bound: dict[str, ToolFunction] = {}
            for raw in tools:
                if not isinstance(raw, dict):
                    continue
                name = raw.get("name")
                module = raw.get("module")
                attribute = raw.get("attribute")
                if not all(
                    isinstance(part, str) and part for part in (name, module, attribute)
                ):
                    continue
                function = _load_function(package_dir, str(module), str(attribute))
                bound[str(name)] = ToolFunction(
                    f"automata.{namespace}.{name}",
                    function,
                    str(raw.get("description", "")),
                    network=bool(permissions.get("network", False)),
                    subprocess=bool(permissions.get("subprocess", False)),
                    roots=tuple(roots),
                    directory=str(package_dir.resolve()),
                    module=str(module),
                    attribute=str(attribute),
                    worker=worker,
                )
            packages[namespace] = _PackageRuntime(
                namespace=namespace,
                directory=package_dir,
                tools=bound,
                prompt=str(package.get("prompt", "")),
            )
        self._packages = packages
        return packages

    # ------------------------------------------------------------- journal

    def _journal_log(
        self,
        caller_chat: str,
        caller_terminal: str,
        canonical: str,
        outcome: str,
        origin: str,
        detail: str = "",
    ) -> None:
        self._journal_seq += 1
        self._journal.append(
            JournalRecord(
                seq=self._journal_seq,
                ts_ms=_now_ms(),
                chat_session_id=caller_chat,
                terminal_id=caller_terminal,
                canonical=canonical,
                outcome=outcome,
                origin=origin,
                detail=detail,
            )
        )

    @property
    def journal(self) -> list[JournalRecord]:
        """Return the in-memory action journal in append order."""
        return list(self._journal)

    # ------------------------------------------------------------ dispatch

    def dispatch(
        self,
        caller_chat_session_id: str,
        caller_terminal_id: str,
        method: str,
        arguments: dict[str, object] | None = None,
        *,
        origin: str = "automata",
    ) -> object:
        """Validate and run one canonical tool, journaling every outcome."""
        spec = TOOLS_BY_CANONICAL.get(method)
        if spec is None:
            self._journal_log(
                caller_chat_session_id,
                caller_terminal_id,
                method,
                "refused",
                origin,
                "tool.unknown",
            )
            raise AutomataToolError(
                "tool.unknown",
                f"unknown automata tool {method!r}",
                catalog=tuple(TOOLS_BY_CANONICAL),
            )
        raw_arguments = dict(arguments or {})
        try:
            bound = _bind_arguments(spec, raw_arguments)
            with self._lock:
                if spec.module == "terminal":
                    result = self._call_terminal(
                        caller_chat_session_id,
                        caller_terminal_id,
                        spec.name,
                        bound,
                    )
                elif spec.module == "fs":
                    result = self._call_fs(spec.name, bound)
                else:
                    result = self._call_domain(spec, bound)
        except AutomataToolError as error:
            outcome = (
                "refused"
                if error.code
                in {
                    "tool.unknown",
                    "permission.denied",
                    "terminal.read_only",
                    "terminal.forbidden",
                    "automata.policy.shell_forbidden",
                }
                else "error"
            )
            self._journal_log(
                caller_chat_session_id,
                caller_terminal_id,
                method,
                outcome,
                origin,
                f"{error.code}: {error.message}",
            )
            raise
        except BaseException as error:
            self._journal_log(
                caller_chat_session_id,
                caller_terminal_id,
                method,
                "error",
                origin,
                f"{type(error).__name__}: {error}",
            )
            raise AutomataToolError(
                "tool.failed", f"{method} failed: {type(error).__name__}: {error}"
            ) from error
        self._journal_log(
            caller_chat_session_id, caller_terminal_id, method, "ok", origin
        )
        return result

    def call_json_tool(
        self,
        caller_chat_session_id: str,
        caller_terminal_id: str,
        json_tool: str,
        arguments: dict[str, object] | None = None,
    ) -> object:
        """Dispatch one flat snake-case JSON terminal tool twin."""
        canonical = JSON_TERMINAL_TOOLS.get(json_tool)
        if canonical is None:
            self._journal_log(
                caller_chat_session_id,
                caller_terminal_id,
                json_tool,
                "refused",
                "json",
                "tool.unknown",
            )
            raise AutomataToolError(
                "tool.unknown",
                f"unknown terminal JSON tool {json_tool!r}",
                catalog=tuple(JSON_TERMINAL_TOOLS),
            )
        return self.dispatch(
            caller_chat_session_id,
            caller_terminal_id,
            canonical,
            arguments,
            origin="json",
        )

    def _call_fs(self, name: str, arguments: dict[str, object]) -> object:
        if name == "list":
            return self.fs.list_entries(arguments["path"])
        if name == "read":
            return self.fs.read(
                arguments["path"], arguments["offset"], arguments["limit"]
            )
        if name == "write":
            return self.fs.write(arguments["path"], arguments["content"])
        if name == "edit":
            return self.fs.edit(
                arguments["path"],
                arguments["old"],
                arguments["new"],
                arguments["count"],
            )
        if name == "delete":
            return self.fs.delete(arguments["path"], arguments["recursive"])
        if name == "move":
            return self.fs.move(arguments["source"], arguments["destination"])
        if name == "stat":
            return self.fs.stat(arguments["path"])
        raise AutomataToolError("tool.unknown", f"unknown automata.fs.{name}")

    def _call_domain(self, spec: ToolSpec, arguments: dict[str, object]) -> object:
        packages = self._packages_or_load()
        package = packages.get(spec.module)
        if package is None:
            raise AutomataToolError(
                "tool.unavailable",
                f"no REPL-Tool package is installed for automata.{spec.module}",
                catalog=tuple(TOOLS_BY_CANONICAL),
            )
        function = package.tools.get(spec.name)
        if function is None:
            raise AutomataToolError(
                "tool.unknown",
                f"automata.{spec.module}.{spec.name} is not declared by the package",
                catalog=tuple(
                    f"automata.{spec.module}.{name}" for name in sorted(package.tools)
                ),
            )
        try:
            return function(**arguments)
        except ReplToolError as error:
            raise AutomataToolError("tool.failed", error.message) from error

    # ------------------------------------------------------------ terminals

    def _validate_id(self, id_value: object, *, allow_main: bool = True) -> str:
        if not isinstance(id_value, str) or not ID_PATTERN.fullmatch(id_value):
            raise AutomataToolError(
                "terminal.invalid_id",
                f"terminal id {id_value!r} must match [a-z][a-z0-9_-]{{0,31}}",
            )
        if not allow_main and id_value == MAIN_ID:
            raise AutomataToolError(
                "terminal.invalid_id", "main is reserved for the default terminal"
            )
        return id_value

    def _check_tombstone(self, chat: _ChatState, id_value: str) -> None:
        tombstone = chat.tombstones.get(id_value)
        if tombstone is not None:
            raise AutomataToolError(
                "terminal.terminated",
                f"{id_value} was terminated: {tombstone.reason}",
            )

    def _lookup(
        self,
        caller_chat: str,
        id_value: object,
        *,
        owner_only: bool,
        chat_session_id: str | None = None,
    ) -> tuple[TerminalSession, _ChatState, bool]:
        terminal_id = self._validate_id(id_value)
        own = self._ensure_chat(caller_chat)
        if chat_session_id is not None:
            target = self._ensure_chat(chat_session_id)
            self._check_tombstone(target, terminal_id)
            session = target.terminals.get(terminal_id)
            if session is None:
                raise AutomataToolError(
                    "terminal.not_found", f"no terminal {terminal_id!r} in chat"
                )
            read_only = caller_chat != chat_session_id
            if owner_only and read_only:
                raise AutomataToolError(
                    "terminal.read_only",
                    f"caller {caller_chat} cannot mutate owner {chat_session_id}",
                )
            return session, target, read_only
        self._check_tombstone(own, terminal_id)
        session = own.terminals.get(terminal_id)
        if session is not None:
            return session, own, False
        for other_id, other in self._chats.items():
            if other_id == caller_chat:
                continue
            if terminal_id in other.tombstones and owner_only:
                raise AutomataToolError(
                    "terminal.terminated",
                    f"{terminal_id} was terminated: {other.tombstones[terminal_id].reason}",
                )
            found = other.terminals.get(terminal_id)
            if found is not None:
                if owner_only:
                    raise AutomataToolError(
                        "terminal.read_only",
                        f"caller {caller_chat} cannot mutate owner {other_id}",
                    )
                return found, other, True
        raise AutomataToolError(
            "terminal.not_found", f"unknown terminal {terminal_id!r}"
        )

    def _purpose(self, value: object) -> str:
        if not isinstance(value, str):
            raise AutomataToolError(
                "terminal.invalid_argument", "purpose must be a string"
            )
        if len(value) > MAX_PURPOSE_CHARS or any(
            ord(ch) < 32 or ord(ch) == 127 for ch in value
        ):
            raise AutomataToolError(
                "terminal.invalid_argument",
                f"purpose must be <= {MAX_PURPOSE_CHARS} single-line characters",
            )
        return value

    def _check_text(self, value: object, label: str, limit: int) -> str:
        if not isinstance(value, str) or not value.strip():
            raise AutomataToolError(
                "terminal.invalid_argument", f"{label} must be a non-empty string"
            )
        if len(value) > limit or any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
            raise AutomataToolError(
                "terminal.invalid_argument",
                f"{label} must be <= {limit} single-line characters",
            )
        return value

    def _cursor_index(self, cursor: object) -> int:
        if cursor is None:
            return 0
        if not isinstance(cursor, str) or not cursor:
            raise AutomataToolError(
                "terminal.invalid_argument", "cursor must be an opaque token"
            )
        if cursor == "c0":
            return 0
        match = re.fullmatch(r"c0:(\d+)", cursor)
        if match is None:
            raise AutomataToolError(
                "terminal.invalid_argument", f"invalid cursor {cursor!r}"
            )
        return int(match.group(1))

    def _append_event(
        self,
        session: TerminalSession,
        kind: str,
        run_id: str | None,
        *,
        text: str = "",
    ) -> str:
        session.event_seq += 1
        session.cursor = f"c0:{session.event_seq}"
        session.events.append(
            {
                "schema": "automata.terminal-event.v1",
                "seq": session.event_seq,
                "ts_ms": _now_ms(),
                "chat_session_id": session.chat_session_id,
                "terminal_id": session.id,
                "run_id": run_id,
                "kind": kind,
                "cursor": session.cursor,
                "read_only": False,
                "payload": {"text": text},
            }
        )
        return session.cursor

    def _execute_python(
        self, session: TerminalSession, tree: ast.Module
    ) -> tuple[str, str | None, str | None, bool]:
        context = AutomataContext(
            chat_session_id=session.chat_session_id,
            terminal_id=session.id,
            transport=self._transport_for(session.chat_session_id, session.id),
        )
        stdout = io.StringIO()
        stderr = io.StringIO()
        value: object = None
        exception: str | None = None
        body = tree.body
        with (
            bind_context(context),
            contextlib.redirect_stdout(stdout),
            contextlib.redirect_stderr(stderr),
        ):
            try:
                if body and isinstance(body[-1], ast.Expr):
                    prefix = ast.Module(body=body[:-1], type_ignores=[])
                    if prefix.body:
                        exec(compile(prefix, "<terminal>", "exec"), session.namespace)  # noqa: S102
                    expression = ast.Expression(body[-1].value)
                    value = eval(  # noqa: S307
                        compile(expression, "<terminal>", "eval"), session.namespace
                    )
                else:
                    exec(compile(tree, "<terminal>", "exec"), session.namespace)  # noqa: S102
            except BaseException as error:  # noqa: BLE001 - reported as the run exception
                exception = f"{type(error).__name__}: {error}"
        output = stdout.getvalue() + stderr.getvalue()
        last = None if exception is not None else repr(value)
        return output, last, exception, False

    def _run_summary(
        self,
        session: TerminalSession,
        run_id: str,
        state: str,
        started_ms: int,
        ended_ms: int | None,
        stdout_text: str,
        last_expression: str | None,
        exception: str | None,
        exit_status: int | None,
        truncated: bool,
    ) -> dict[str, object]:
        return {
            "schema": RUN_SCHEMA,
            "run_id": run_id,
            "terminal_id": session.id,
            "state": state,
            "started_at_ms": started_ms,
            "ended_at_ms": ended_ms,
            "stdout_text": stdout_text,
            "last_expression": last_expression,
            "exception": exception,
            "exit_status": exit_status,
            "truncated": truncated,
            "cursor": session.cursor,
            "artifacts": [],
            "semantic_events": [],
        }

    def _terminal_create(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        chat = self._ensure_chat(caller_chat)
        terminal_id = self._validate_id(arguments["id"], allow_main=False)
        self._check_tombstone(chat, terminal_id)
        if terminal_id in chat.terminals:
            raise AutomataToolError(
                "terminal.id_exists", f"terminal {terminal_id!r} already exists"
            )
        kind = arguments["kind"]
        if kind not in ("python", "program"):
            raise AutomataToolError(
                "terminal.invalid_argument", "kind must be 'python' or 'program'"
            )
        purpose = self._purpose(arguments["purpose"])
        if len(chat.terminals) >= DEFAULT_MAX_TERMINALS:
            raise AutomataToolError(
                "terminal.limit_reached",
                f"live terminal limit {DEFAULT_MAX_TERMINALS} reached",
            )
        session = TerminalSession(
            id=terminal_id,
            chat_session_id=caller_chat,
            kind=str(kind),
            purpose=purpose,
            created_at_ms=_now_ms(),
            namespace=fresh_terminal_globals(),
        )
        chat.terminals[terminal_id] = session
        return session.summary(caller_chat)

    def _terminal_run(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, _read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=True
        )
        code = arguments["code"]
        if not isinstance(code, str):
            raise AutomataToolError(
                "terminal.invalid_argument", "code must be a string"
            )
        timeout_ms = arguments["timeout_ms"]
        if (
            isinstance(timeout_ms, bool)
            or not isinstance(timeout_ms, int)
            or not 0 <= timeout_ms <= 600_000
        ):
            raise AutomataToolError(
                "terminal.invalid_argument", "timeout_ms must be 0..600000"
            )
        if session.kind != "python":
            raise AutomataToolError(
                "terminal.invalid_state", f"{session.id} is not a Python terminal"
            )
        if session.state == "running":
            raise AutomataToolError(
                "terminal.busy", f"{session.id} already has an active run"
            )
        if session.state != "idle":
            raise AutomataToolError(
                "terminal.invalid_state", f"{session.id} is {session.state}, not idle"
            )
        try:
            tree = validate_source(code)
        except TerminalSandboxError as error:
            hint = f"; {error.hint}" if error.hint else ""
            raise AutomataToolError(error.code, f"{error.message}{hint}") from error
        session.run_seq += 1
        run_id = f"run_{session.run_seq}"
        started_ms = _now_ms()
        session.state = "running"
        session.active_run_id = run_id
        session.cancel_requested = False
        self._append_event(session, "run_started", run_id)
        try:
            stdout_text, last_expression, exception, _truncated = self._execute_python(
                session, tree
            )
        finally:
            state = "cancelled" if self._was_cancelled(session) else "idle"
        if exception is not None:
            run_state = "error"
        elif state == "cancelled":
            run_state = "cancelled"
        else:
            run_state = "ok"
        stdout_text, truncated_out = _clip(stdout_text, MAX_STDOUT_CHARS)
        last_expression, truncated_last = _clip(
            last_expression or "", MAX_LAST_EXPR_CHARS
        )
        exception_text, truncated_exc = _clip(exception or "", MAX_EXCEPTION_CHARS)
        truncated = truncated_out or truncated_last or truncated_exc
        session.state = state
        session.active_run_id = None
        session.unread += 1
        output_event = stdout_text + (exception_text if exception is not None else "")
        self._append_event(session, "run_finished", run_id, text=output_event)
        run = self._run_summary(
            session,
            run_id,
            run_state,
            started_ms,
            _now_ms(),
            stdout_text,
            None if exception is not None else (last_expression or "None"),
            exception_text or None,
            0 if run_state == "ok" else 1,
            truncated,
        )
        session.runs.append(run)
        self._condition.notify_all()
        return run

    def _terminal_read(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=False
        )
        after = self._cursor_index(arguments["cursor"])
        limit = arguments["limit"]
        if (
            isinstance(limit, bool)
            or not isinstance(limit, int)
            or not 1 <= limit <= 65_536
        ):
            raise AutomataToolError(
                "terminal.invalid_argument", "limit must be 1..65536"
            )
        pieces: list[str] = []
        last_cursor = session.cursor
        for event in session.events:
            seq = event["seq"]
            if isinstance(seq, int) and seq <= after:
                continue
            payload = event.get("payload")
            if isinstance(payload, dict):
                text = payload.get("text")
                if isinstance(text, str) and text:
                    pieces.append(text)
            last_cursor = str(event["cursor"])
        text = "".join(pieces)
        clipped, truncated = _clip(text, limit)
        return {
            "id": session.id,
            "chat_session_id": session.chat_session_id,
            "state": session.state,
            "cursor": last_cursor,
            "text": clipped,
            "truncated": truncated,
            "read_only": read_only,
        }

    def _terminal_wait(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=False
        )
        self._cursor_index(arguments["cursor"])
        timeout_ms = arguments["timeout_ms"]
        if (
            isinstance(timeout_ms, bool)
            or not isinstance(timeout_ms, int)
            or not 0 <= timeout_ms <= 600_000
        ):
            raise AutomataToolError(
                "terminal.invalid_argument", "timeout_ms must be 0..600000"
            )
        timed_out = False
        if session.state == "running":
            deadline = time.monotonic() + timeout_ms / 1000.0
            while self._is_running(session):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    timed_out = True
                    break
                self._condition.wait(remaining)
        return {
            "id": session.id,
            "state": session.state,
            "cursor": session.cursor,
            "timed_out": timed_out,
            "read_only": read_only,
            "run": session.runs[-1] if session.runs else None,
        }

    def _terminal_status(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, _read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=False
        )
        return session.summary(caller_chat)

    def _terminal_list(
        self, caller_chat: str, _arguments: dict[str, object]
    ) -> list[dict[str, object]]:
        self._ensure_chat(caller_chat)
        rows: list[dict[str, object]] = []
        for chat_id in sorted(self._chats):
            chat = self._chats[chat_id]
            for terminal_id in sorted(chat.terminals):
                rows.append(chat.terminals[terminal_id].summary(caller_chat))
        return rows

    def _terminal_update(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, _read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=True
        )
        session.purpose = self._purpose(arguments["purpose"])
        return session.summary(caller_chat)

    def _terminal_interrupt(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, _read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=True
        )
        if session.state != "running":
            raise AutomataToolError(
                "terminal.invalid_state", f"{session.id} has no active run"
            )
        session.cancel_requested = True
        return session.summary(caller_chat)

    def _terminal_terminate(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, chat, _read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=True
        )
        reason = self._check_text(arguments["reason"], "reason", MAX_REASON_CHARS)
        ref = self._check_text(
            arguments["transcript_ref"], "transcript_ref", MAX_TRANSCRIPT_REF_CHARS
        )
        now = _now_ms()
        del chat.terminals[session.id]
        tombstone = Tombstone(
            id=session.id,
            chat_session_id=session.chat_session_id,
            kind=session.kind,
            reason=reason,
            terminated_at_ms=now,
            transcript_ref=ref,
        )
        chat.tombstones[session.id] = tombstone
        self._transcripts[ref] = copy.deepcopy(session.events)
        summary = session.summary(caller_chat)
        summary["state"] = "terminated"
        summary["active_run_id"] = None
        summary["tombstone"] = {
            "reason": reason,
            "terminated_at_ms": now,
            "transcript_ref": ref,
        }
        return summary

    def _terminal_notify(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, _read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=True
        )
        self._cursor_index(arguments["cursor"])
        subscription = {
            "id": len(self._subscriptions) + 1,
            "terminal_id": session.id,
            "chat_session_id": caller_chat,
            "cursor": session.cursor,
            "active": True,
        }
        self._subscriptions.append(subscription)
        return subscription

    def _terminal_start(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        self._lookup(caller_chat, arguments["id"], owner_only=True)
        raise AutomataToolError(
            "terminal.unavailable",
            "program terminal direct-argv runner is implemented by T-07",
        )

    def _call_terminal(
        self,
        caller_chat: str,
        _caller_terminal: str,
        name: str,
        arguments: dict[str, object],
    ) -> object:
        handlers = {
            "create": self._terminal_create,
            "start": self._terminal_start,
            "run": self._terminal_run,
            "read": self._terminal_read,
            "wait": self._terminal_wait,
            "notify": self._terminal_notify,
            "status": self._terminal_status,
            "list": self._terminal_list,
            "interrupt": self._terminal_interrupt,
            "terminate": self._terminal_terminate,
            "update": self._terminal_update,
        }
        handler = handlers.get(name)
        if handler is None:
            raise AutomataToolError("tool.unknown", f"unknown automata.terminal.{name}")
        return handler(caller_chat, arguments)

    def snapshot(
        self,
        caller_chat: str,
        chat_session_id: str | None = None,
        *,
        generated_from: str = "registry",
    ) -> dict[str, object]:
        """Return a generated terminal snapshot for one chat and caller."""
        target_chat = chat_session_id or caller_chat
        chat = self._ensure_chat(target_chat)
        read_only = caller_chat != target_chat
        terminals = [
            chat.terminals[terminal_id].summary(caller_chat)
            for terminal_id in sorted(chat.terminals)
        ]
        return {
            "schema": SNAPSHOT_SCHEMA,
            "chat_session_id": target_chat,
            "caller_chat_session_id": caller_chat,
            "generated_at_ms": _now_ms(),
            "read_only": read_only,
            "generated_from": generated_from,
            "terminals": terminals,
        }

    def transcript(self, transcript_ref: str) -> list[dict[str, object]]:
        """Return the archived transcript for one termination reference."""
        events = self._transcripts.get(transcript_ref)
        if events is None:
            raise AutomataToolError(
                "terminal.not_found", f"no archived transcript {transcript_ref!r}"
            )
        return copy.deepcopy(events)

    def _was_cancelled(self, session: TerminalSession) -> bool:
        return session.cancel_requested

    def _is_running(self, session: TerminalSession) -> bool:
        return session.state == "running"

    def _transport_for(
        self, caller_chat: str, caller_terminal: str
    ) -> Callable[[str, dict[str, object]], object]:
        def transport(canonical: str, arguments: dict[str, object]) -> object:
            return self.dispatch(
                caller_chat,
                caller_terminal,
                canonical,
                arguments,
                origin="automata",
            )

        return transport

    def run_python(
        self,
        caller_chat: str,
        terminal_id: str,
        code: str,
        *,
        timeout_ms: int = 30_000,
    ) -> dict[str, object]:
        """Run one Python cell through the canonical tool."""
        result = self.dispatch(
            caller_chat,
            terminal_id,
            "automata.terminal.run",
            {"code": code, "id": terminal_id, "timeout_ms": timeout_ms},
        )
        return cast("dict[str, object]", result)
