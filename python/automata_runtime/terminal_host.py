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
import hashlib
import json
import os
import re
import signal
import subprocess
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
from automata_runtime.program_policy import (
    ProgramPolicyError,
    validate_program_request,
)
from automata_runtime.redaction import Redactor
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
from automata_runtime.terminal_state import (
    StateTransitionError,
    run_transition,
    transition,
)

if TYPE_CHECKING:
    import types
    from collections.abc import Callable, Iterable

TERMINAL_SCHEMA = "automata.terminal.v1"
RUN_SCHEMA = "automata.terminal-run.v1"
SNAPSHOT_SCHEMA = "automata.terminal-snapshot.v1"
STORE_SCHEMA = "automata.terminal-registry-store.v1"
DEFAULT_SNAPSHOT_CHARS = 8000
DEFAULT_YIELD_MS = 500
DEFAULT_PENDING_NOTIFICATIONS = 32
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


class _RunCancelledError(Exception):
    """Internal signal that a running cell was interrupted or terminated."""


class _RunTimedOutError(Exception):
    """Internal signal that a running cell reached its timeout."""


class _EventStream:
    """Text stream that updates the running event with redacted output."""

    def __init__(
        self,
        host: TerminalHost,
        session: TerminalSession,
        event: dict[str, object],
    ) -> None:
        self._host = host
        self._session = session
        self._event = event
        self._parts: list[str] = []

    def write(self, text: str) -> int:
        if not text:
            return 0
        self._parts.append(text)
        raw = "".join(self._parts)
        redacted, changed = self._host.redactor.redact_text(raw)
        with self._host._lock:  # noqa: SLF001
            payload = self._event.get("payload")
            if isinstance(payload, dict):
                payload["text"] = redacted
                if changed:
                    payload["redacted"] = True
        return len(text)

    def flush(self) -> None:
        return None

    def getvalue(self) -> str:
        return "".join(self._parts)


def _now_ms() -> int:
    return int(time.time() * 1000)


def _clip(text: str, limit: int) -> tuple[str, bool]:
    if len(text) <= limit:
        return text, False
    return text[:limit], True


def _as_int(value: object, default: int = 0) -> int:
    if isinstance(value, bool):
        return default
    if isinstance(value, int):
        return value
    if isinstance(value, str):
        try:
            return int(value)
        except ValueError:
            return default
    return default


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
    arguments: str = ""
    redacted: bool = False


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
    run_thread_id: int | None = None
    program_process: subprocess.Popen[bytes] | None = None
    program_result: dict[str, object] | None = None
    interrupt_reason: str = ""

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
    limits: dict[str, int] = field(
        default_factory=lambda: {
            "max_terminals": DEFAULT_MAX_TERMINALS,
            "max_purpose_chars": MAX_PURPOSE_CHARS,
        }
    )
    policy_profile: str = "terminal-default"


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
    invalid_code = (
        "terminal.invalid_argument"
        if spec.module == "terminal"
        else "tool.invalid_argument"
    )
    names = {param.name for param in spec.parameters}
    unknown = sorted(set(arguments) - names)
    if unknown:
        raise AutomataToolError(
            invalid_code,
            f"{spec.canonical} does not take {unknown[0]!r}",
        )
    bound: dict[str, object] = {}
    for param in spec.parameters:
        if param.name in arguments:
            bound[param.name] = arguments[param.name]
        elif param.required:
            raise AutomataToolError(
                invalid_code,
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
        secrets: Iterable[str] = (),
        workspaces: dict[str, str | Path] | None = None,
        clock: Callable[[], int] | None = None,
        yield_ms: int = DEFAULT_YIELD_MS,
        auto_subscribe: bool = True,
        pending_notification_limit: int = DEFAULT_PENDING_NOTIFICATIONS,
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
        if isinstance(yield_ms, bool) or not isinstance(yield_ms, int) or yield_ms < 0:
            raise ValueError("yield_ms must be an integer >= 0")
        if (
            isinstance(pending_notification_limit, bool)
            or not isinstance(pending_notification_limit, int)
            or pending_notification_limit < 1
        ):
            raise ValueError("pending_notification_limit must be an integer >= 1")
        self._clock = clock or _now_ms
        self._yield_ms = yield_ms
        self._auto_subscribe = auto_subscribe
        self._pending_notification_limit = pending_notification_limit
        self.redactor = Redactor(secrets)
        self._workspaces: dict[str, Path] = {
            chat: Path(root).resolve() for chat, root in (workspaces or {}).items()
        }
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
        self._artifacts: dict[str, bytes] = {}
        self._idempotency: dict[tuple[str, str], tuple[bool, object]] = {}
        self._batch_locks: dict[str, threading.RLock] = {}
        self._notification_recipients: list[tuple[str, dict[str, object]]] = []
        self._notification_coalesced: dict[str, int] = {}
        self._turn_cancelled: dict[str, bool] = {}
        self._notification_seq = 0
        self._deltas: dict[str, list[dict[str, object]]] = {}
        self._compacting: dict[str, bool] = {}
        self._state_file = (
            self.state_dir / "terminal-registry.json"
            if self.state_dir is not None
            else None
        )
        self._artifacts_dir = (
            self.state_dir / "artifacts" if self.state_dir is not None else None
        )
        self._loading = True
        self._lock = threading.RLock()
        self._condition = threading.Condition(self._lock)
        self.fs = WorkspaceFs(self.workspace_root, authorize=authorize)
        self._load_state()
        self._loading = False

    # ----------------------------------------------------------- persistence

    def _session_to_dict(self, session: TerminalSession) -> dict[str, object]:
        return {
            "id": session.id,
            "chat_session_id": session.chat_session_id,
            "kind": session.kind,
            "purpose": session.purpose,
            "created_at_ms": session.created_at_ms,
            "state": session.state,
            "cursor": session.cursor,
            "unread": session.unread,
            "program": session.program,
            "runs": copy.deepcopy(session.runs),
            "events": copy.deepcopy(session.events),
            "event_seq": session.event_seq,
            "run_seq": session.run_seq,
            "program_result": copy.deepcopy(session.program_result),
            "interrupt_reason": session.interrupt_reason,
        }

    def _session_from_dict(
        self, chat_session_id: str, data: dict[str, object]
    ) -> TerminalSession:
        raw_id = str(data.get("id", ""))
        state = str(data.get("state", "idle"))
        events = data.get("events", [])
        runs = data.get("runs", [])
        program = data.get("program")
        program_result = data.get("program_result")
        session = TerminalSession(
            id=raw_id,
            chat_session_id=chat_session_id,
            kind=str(data.get("kind", "python")),
            purpose=str(data.get("purpose", "")),
            created_at_ms=_as_int(data.get("created_at_ms")),
            namespace=fresh_terminal_globals(),
            state=state,
            cursor=str(data.get("cursor", "c0")),
            unread=_as_int(data.get("unread")),
            program=cast("dict[str, object] | None", program),
            runs=cast(
                "list[dict[str, object]]", runs if isinstance(runs, list) else []
            ),
            events=cast(
                "list[dict[str, object]]", events if isinstance(events, list) else []
            ),
            event_seq=_as_int(data.get("event_seq")),
            run_seq=_as_int(data.get("run_seq")),
            program_result=cast("dict[str, object] | None", program_result),
            interrupt_reason=str(data.get("interrupt_reason", "")),
        )
        if state != "interrupted":
            session.state = "interrupted"
            session.interrupt_reason = "daemon_restart"
            session.active_run_id = None
            session.cancel_requested = False
            self._append_event(
                session,
                "terminal_state",
                None,
                payload_extra={
                    "state": "interrupted",
                    "reason": "daemon_restart",
                },
            )
            session.unread += 1
        elif session.interrupt_reason == "":
            session.interrupt_reason = "daemon_restart"
        return session

    def _load_state(self) -> None:  # noqa: PLR0915
        if self._state_file is None or not self._state_file.is_file():
            return
        try:
            data = json.loads(self._state_file.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as error:
            raise AutomataToolError(
                "terminal.unavailable",
                f"cannot load terminal registry: {error}",
            ) from error
        if not isinstance(data, dict) or data.get("schema") != STORE_SCHEMA:
            raise AutomataToolError(
                "terminal.unavailable",
                "terminal registry has an unsupported schema",
            )
        self._journal_seq = _as_int(data.get("journal_seq"))
        self._notification_seq = _as_int(data.get("notification_seq"))
        journal = data.get("journal", [])
        if isinstance(journal, list):
            self._journal = [
                JournalRecord(
                    seq=_as_int(item.get("seq"), index + 1),
                    ts_ms=_as_int(item.get("ts_ms")),
                    chat_session_id=str(item.get("chat_session_id", "")),
                    terminal_id=str(item.get("terminal_id", "")),
                    canonical=str(item.get("canonical", "")),
                    outcome=str(item.get("outcome", "")),
                    origin=str(item.get("origin", "automata")),
                    detail=str(item.get("detail", "")),
                    arguments=str(item.get("arguments", "")),
                    redacted=bool(item.get("redacted", False)),
                )
                for index, item in enumerate(journal)
                if isinstance(item, dict)
            ]
        chats = data.get("chats", {})
        if isinstance(chats, dict):
            for chat_id, raw_chat in chats.items():
                if not isinstance(raw_chat, dict):
                    continue
                chat = _ChatState(str(chat_id))
                raw_limits = raw_chat.get("limits")
                if isinstance(raw_limits, dict):
                    chat.limits = {
                        "max_terminals": _as_int(
                            raw_limits.get("max_terminals"),
                            DEFAULT_MAX_TERMINALS,
                        ),
                        "max_purpose_chars": _as_int(
                            raw_limits.get("max_purpose_chars"),
                            MAX_PURPOSE_CHARS,
                        ),
                    }
                chat.policy_profile = str(
                    raw_chat.get("policy_profile", "terminal-default")
                )
                raw_terminals = raw_chat.get("terminals", {})
                if isinstance(raw_terminals, dict):
                    for raw_terminal in raw_terminals.values():
                        if isinstance(raw_terminal, dict):
                            session = self._session_from_dict(
                                str(chat_id), raw_terminal
                            )
                            chat.terminals[session.id] = session
                raw_tombstones = raw_chat.get("tombstones", {})
                if isinstance(raw_tombstones, dict):
                    for raw_tombstone in raw_tombstones.values():
                        if not isinstance(raw_tombstone, dict):
                            continue
                        tombstone = Tombstone(
                            id=str(raw_tombstone.get("id", "")),
                            chat_session_id=str(
                                raw_tombstone.get("chat_session_id", chat_id)
                            ),
                            kind=str(raw_tombstone.get("kind", "python")),
                            reason=str(raw_tombstone.get("reason", "")),
                            terminated_at_ms=_as_int(
                                raw_tombstone.get("terminated_at_ms")
                            ),
                            transcript_ref=str(raw_tombstone.get("transcript_ref", "")),
                        )
                        chat.tombstones[tombstone.id] = tombstone
                self._chats[str(chat_id)] = chat
        transcripts = data.get("transcripts", {})
        if isinstance(transcripts, dict):
            self._transcripts = {
                str(key): cast("list[dict[str, object]]", value)
                for key, value in transcripts.items()
                if isinstance(value, list)
            }
        subscriptions = data.get("subscriptions", [])
        if isinstance(subscriptions, list):
            self._subscriptions = [
                cast("dict[str, object]", item)
                for item in subscriptions
                if isinstance(item, dict)
            ]
        recipients = data.get("notification_recipients", [])
        if isinstance(recipients, list):
            self._notification_recipients = [
                (
                    str(item.get("target", "")),
                    cast("dict[str, object]", item.get("event", {})),
                )
                for item in recipients
                if isinstance(item, dict)
            ]
        coalesced = data.get("notification_coalesced", {})
        if isinstance(coalesced, dict):
            self._notification_coalesced = {
                str(key): _as_int(value) for key, value in coalesced.items()
            }
        deltas = data.get("deltas", {})
        if isinstance(deltas, dict):
            self._deltas = {
                str(key): cast("list[dict[str, object]]", value)
                for key, value in deltas.items()
                if isinstance(value, list)
            }
        compacting = data.get("compacting", {})
        if isinstance(compacting, dict):
            self._compacting = {
                str(key): bool(value) for key, value in compacting.items()
            }
        self._loading = False
        self._persist()

    def _persist(self) -> None:
        if self._state_file is None or self.state_dir is None or self._loading:
            return
        with self._lock:
            state: dict[str, object] = {
                "schema": STORE_SCHEMA,
                "journal_seq": self._journal_seq,
                "notification_seq": self._notification_seq,
                "journal": [
                    {
                        "seq": record.seq,
                        "ts_ms": record.ts_ms,
                        "chat_session_id": record.chat_session_id,
                        "terminal_id": record.terminal_id,
                        "canonical": record.canonical,
                        "outcome": record.outcome,
                        "origin": record.origin,
                        "detail": record.detail,
                        "arguments": record.arguments,
                        "redacted": record.redacted,
                    }
                    for record in self._journal
                ],
                "chats": {
                    chat_id: {
                        "limits": chat.limits,
                        "policy_profile": chat.policy_profile,
                        "terminals": {
                            terminal_id: self._session_to_dict(session)
                            for terminal_id, session in sorted(chat.terminals.items())
                        },
                        "tombstones": {
                            tombstone_id: {
                                "id": tombstone.id,
                                "chat_session_id": tombstone.chat_session_id,
                                "kind": tombstone.kind,
                                "reason": tombstone.reason,
                                "terminated_at_ms": tombstone.terminated_at_ms,
                                "transcript_ref": tombstone.transcript_ref,
                            }
                            for tombstone_id, tombstone in sorted(
                                chat.tombstones.items()
                            )
                        },
                    }
                    for chat_id, chat in sorted(self._chats.items())
                },
                "transcripts": self._transcripts,
                "subscriptions": self._subscriptions,
                "notification_recipients": [
                    {"target": target, "event": event}
                    for target, event in self._notification_recipients
                ],
                "notification_coalesced": self._notification_coalesced,
                "deltas": self._deltas,
                "compacting": self._compacting,
            }
            redacted_state = self.redactor.redact(state).value
            payload = json.dumps(redacted_state, sort_keys=True, separators=(",", ":"))
            self.state_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
            with contextlib.suppress(OSError):
                self.state_dir.chmod(0o700)
            temporary = self._state_file.with_name(self._state_file.name + ".tmp")
            temporary.write_text(payload, encoding="utf-8")
            with contextlib.suppress(OSError):
                temporary.chmod(0o600)
            temporary.replace(self._state_file)
            with contextlib.suppress(OSError):
                self._state_file.chmod(0o600)
            if self._artifacts_dir is not None and self._artifacts:
                self._artifacts_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
                for digest, data in self._artifacts.items():
                    path = self._artifacts_dir / digest
                    if not path.exists():
                        path.write_bytes(data)
                        with contextlib.suppress(OSError):
                            path.chmod(0o600)

    def close(self) -> None:
        """Stop live program process groups and close package workers."""
        with self._lock:
            for chat in self._chats.values():
                for session in chat.terminals.values():
                    if session.kind == "program":
                        self._kill_program_process(session)
            packages = self._packages or {}
            for package in packages.values():
                for tool in package.tools.values():
                    worker = getattr(tool, "_worker", None)
                    if worker is not None:
                        with contextlib.suppress(Exception):
                            worker._close()  # noqa: SLF001

    # ------------------------------------------------------------ lifecycle

    def _ensure_chat(self, chat_session_id: str) -> _ChatState:
        if not _valid_chat_id(chat_session_id):
            raise AutomataToolError(
                "terminal.invalid_argument",
                "chat_session_id must be non-empty, bounded and single-line",
            )
        chat = self._chats.get(chat_session_id)
        if chat is None:
            now = self._clock()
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
            self._persist()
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

    def _record_delta(
        self, chat_session_id: str, kind: str, terminal: dict[str, object]
    ) -> None:
        deltas = self._deltas.setdefault(chat_session_id, [])
        delta: dict[str, object] = {
            "schema": "automata.terminal-delta.v1",
            "seq": len(deltas) + 1,
            "ts_ms": self._clock(),
            "chat_session_id": chat_session_id,
            "kind": kind,
            "terminal": copy.deepcopy(terminal),
        }
        deltas.append(cast("dict[str, object]", self.redactor.redact(delta).value))

    def pending_deltas(
        self, chat_session_id: str, *, consume: bool = False
    ) -> list[dict[str, object]]:
        """Return queued terminal registry deltas for one Chat Session."""
        with self._lock:
            deltas = copy.deepcopy(self._deltas.get(chat_session_id, []))
            if consume and chat_session_id in self._deltas:
                self._deltas[chat_session_id] = []
                self._persist()
        return deltas

    def begin_compaction(self, chat_session_id: str) -> dict[str, object]:
        """Mark a forced context compaction window and return its snapshot."""
        with self._lock:
            self._ensure_chat(chat_session_id)
            self._compacting[chat_session_id] = True
            self._persist()
            return self.snapshot(
                chat_session_id,
                chat_session_id,
                generated_from="compaction",
            )

    def end_compaction(self, chat_session_id: str) -> None:
        """Close a context compaction window; queued notifications remain."""
        with self._lock:
            self._compacting[chat_session_id] = False
            self._persist()

    def is_compacting(self, chat_session_id: str) -> bool:
        """Return whether a forced compaction window is active."""
        with self._lock:
            return bool(self._compacting.get(chat_session_id, False))

    def deliver_notifications(self, caller_chat: str) -> list[dict[str, object]]:
        """Deliver and remove pending notifications exactly once for a caller."""
        with self._lock:
            delivered = [
                copy.deepcopy(event)
                for target, event in self._notification_recipients
                if target == caller_chat
            ]
            if delivered:
                self._notification_recipients = [
                    (target, event)
                    for target, event in self._notification_recipients
                    if target != caller_chat
                ]
                self._persist()
            return delivered

    def _journal_log(
        self,
        caller_chat: str,
        caller_terminal: str,
        canonical: str,
        outcome: str,
        origin: str,
        detail: str = "",
        arguments: str = "",
        *,
        redacted: bool = False,
    ) -> None:
        redacted_detail, detail_changed = self.redactor.redact_text(detail)
        redacted_args, args_changed = self.redactor.redact_text(arguments)
        with self._lock:
            self._journal_seq += 1
            self._journal.append(
                JournalRecord(
                    seq=self._journal_seq,
                    ts_ms=self._clock(),
                    chat_session_id=caller_chat,
                    terminal_id=caller_terminal,
                    canonical=canonical,
                    outcome=outcome,
                    origin=origin,
                    detail=redacted_detail,
                    arguments=redacted_args,
                    redacted=redacted or detail_changed or args_changed,
                )
            )
        self._persist()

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
        raw_arguments = dict(arguments or {})
        redacted_args_result = self.redactor.redact(raw_arguments)
        arguments_redacted = redacted_args_result.redacted
        redacted_arguments = self.redactor.redact_json(redacted_args_result.value)[
            :1024
        ]
        if spec is None:
            self._journal_log(
                caller_chat_session_id,
                caller_terminal_id,
                method,
                "refused",
                origin,
                "tool.unknown",
                redacted_arguments,
                redacted=arguments_redacted,
            )
            raise AutomataToolError(
                "tool.unknown",
                f"unknown automata tool {method!r}",
                catalog=tuple(TOOLS_BY_CANONICAL),
            )
        try:
            bound = _bind_arguments(spec, raw_arguments)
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
            redacted_message, changed = self.redactor.redact_text(error.message)
            self._journal_log(
                caller_chat_session_id,
                caller_terminal_id,
                method,
                outcome,
                origin,
                f"{error.code}: {redacted_message}",
                redacted_arguments,
                redacted=arguments_redacted or changed,
            )
            if changed:
                raise AutomataToolError(
                    error.code, redacted_message, catalog=error.catalog
                ) from error
            raise
        except BaseException as error:
            redacted_error, changed = self.redactor.redact_text(
                f"{type(error).__name__}: {error}"
            )
            self._journal_log(
                caller_chat_session_id,
                caller_terminal_id,
                method,
                "error",
                origin,
                redacted_error,
                redacted_arguments,
                redacted=arguments_redacted or changed,
            )
            message = f"{method} failed: {redacted_error}"
            raise AutomataToolError("tool.failed", message) from error
        redacted_result = self.redactor.redact(result).value
        self._journal_log(
            caller_chat_session_id,
            caller_terminal_id,
            method,
            "ok",
            origin,
            "",
            redacted_arguments,
            redacted=arguments_redacted,
        )
        return redacted_result

    def call_json_tool(
        self,
        caller_chat_session_id: str,
        caller_terminal_id: str,
        json_tool: str,
        arguments: dict[str, object] | None = None,
        *,
        host_call_id: str | None = None,
    ) -> object:
        """Dispatch one flat snake-case JSON terminal tool twin.

        The host tool call id is the only idempotency key; a repeated call with
        the same chat and host call id returns the recorded result or refusal
        without repeating creation, execution or termination.
        """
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
        key = (
            (caller_chat_session_id, host_call_id)
            if host_call_id is not None and host_call_id != ""
            else None
        )
        if key is not None:
            with self._lock:
                cached = self._idempotency.get(key)
            if cached is not None:
                ok, payload = cached
                if ok:
                    return copy.deepcopy(payload)
                code, message = cast("tuple[str, str]", payload)
                raise AutomataToolError(code, message)
        try:
            result = self.dispatch(
                caller_chat_session_id,
                caller_terminal_id,
                canonical,
                arguments,
                origin="json",
            )
        except AutomataToolError as error:
            if key is not None:
                with self._lock:
                    self._idempotency[key] = (False, (error.code, error.message))
            raise
        if key is not None:
            with self._lock:
                self._idempotency[key] = (True, copy.deepcopy(result))
        return result

    def process_batch(
        self,
        caller_chat_session_id: str,
        calls: list[object],
        *,
        caller_terminal_id: str = "main",
    ) -> list[dict[str, object]]:
        """Process terminal tool calls in emitted order for one Chat Session.

        Batches for one Chat Session serialize on a per-chat lock, while reads
        do not take that lock and may overlap. Each call is validated and
        dispatched atomically; a refusal is reported in its own slot and leaves
        no partial terminal or run behind.
        """
        if not isinstance(calls, list):
            raise AutomataToolError("terminal.invalid_argument", "calls must be a list")
        with self._lock:
            batch_lock = self._batch_locks.setdefault(
                caller_chat_session_id, threading.RLock()
            )
        outcomes: list[dict[str, object]] = []
        with batch_lock:
            for index, raw in enumerate(calls):
                if not isinstance(raw, dict):
                    outcomes.append(
                        {
                            "index": index,
                            "ok": False,
                            "error": {
                                "code": "terminal.invalid_argument",
                                "message": "batch entry must be an object",
                            },
                        }
                    )
                    continue
                tool = raw.get("tool")
                args = raw.get("args", {})
                call_id = raw.get("call_id")
                if not isinstance(tool, str) or not isinstance(args, dict):
                    outcomes.append(
                        {
                            "index": index,
                            "tool": tool,
                            "ok": False,
                            "error": {
                                "code": "terminal.invalid_argument",
                                "message": "batch entry needs string tool and object args",
                            },
                        }
                    )
                    continue
                host_call_id = call_id if isinstance(call_id, str) and call_id else None
                try:
                    if tool in JSON_TERMINAL_TOOLS:
                        result = self.call_json_tool(
                            caller_chat_session_id,
                            caller_terminal_id,
                            tool,
                            cast("dict[str, object]", args),
                            host_call_id=host_call_id,
                        )
                    elif tool in TOOLS_BY_CANONICAL:
                        result = self.dispatch(
                            caller_chat_session_id,
                            caller_terminal_id,
                            tool,
                            cast("dict[str, object]", args),
                            origin="batch",
                        )
                    else:
                        raise AutomataToolError(
                            "tool.unknown", f"unknown terminal tool {tool!r}"
                        )
                except AutomataToolError as error:
                    outcomes.append(
                        {
                            "index": index,
                            "tool": tool,
                            "call_id": host_call_id,
                            "ok": False,
                            "error": {
                                "code": error.code,
                                "message": error.message,
                            },
                        }
                    )
                    continue
                outcomes.append(
                    {
                        "index": index,
                        "tool": tool,
                        "call_id": host_call_id,
                        "ok": True,
                        "result": result,
                    }
                )
        return outcomes

    def artifact(self, sha256: str) -> bytes:
        """Return one daemon-side full-output artifact by digest."""
        with self._lock:
            data = self._artifacts.get(sha256)
        if data is None and self._artifacts_dir is not None:
            path = self._artifacts_dir / sha256
            if path.is_file():
                data = path.read_bytes()
                with self._lock:
                    self._artifacts[sha256] = data
        if data is None:
            raise AutomataToolError(
                "terminal.not_found", f"no output artifact {sha256!r}"
            )
        return data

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

    def _workspace_for(self, chat_session_id: str) -> Path:
        return self._workspaces.get(chat_session_id, self.workspace_root)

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
            if self._workspace_for(caller_chat) != self._workspace_for(chat_session_id):
                raise AutomataToolError(
                    "permission.denied",
                    f"terminal {terminal_id!r} is outside caller workspace scope",
                )
            if owner_only and caller_chat != chat_session_id:
                raise AutomataToolError(
                    "permission.denied",
                    f"caller {caller_chat} cannot mutate owner {chat_session_id}",
                )
            self._check_tombstone(target, terminal_id)
            session = target.terminals.get(terminal_id)
            if session is None:
                raise AutomataToolError(
                    "terminal.not_found", f"no terminal {terminal_id!r} in chat"
                )
            return session, target, caller_chat != chat_session_id
        self._check_tombstone(own, terminal_id)
        session = own.terminals.get(terminal_id)
        if session is not None:
            return session, own, False
        for other_id, other in self._chats.items():
            if other_id == caller_chat:
                continue
            tombstone = other.tombstones.get(terminal_id)
            if tombstone is not None:
                if self._workspace_for(caller_chat) != self._workspace_for(other_id):
                    raise AutomataToolError(
                        "permission.denied",
                        f"terminal {terminal_id!r} is outside caller workspace scope",
                    )
                if owner_only:
                    raise AutomataToolError(
                        "permission.denied",
                        f"caller {caller_chat} cannot mutate owner {other_id}",
                    )
                raise AutomataToolError(
                    "terminal.terminated",
                    f"{terminal_id} was terminated: {tombstone.reason}",
                )
            found = other.terminals.get(terminal_id)
            if found is not None:
                if self._workspace_for(caller_chat) != self._workspace_for(other_id):
                    raise AutomataToolError(
                        "permission.denied",
                        f"terminal {terminal_id!r} is outside caller workspace scope",
                    )
                if owner_only:
                    raise AutomataToolError(
                        "permission.denied",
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
        redacted, _changed = self.redactor.redact_text(value)
        if len(redacted) > MAX_PURPOSE_CHARS or any(
            ord(ch) < 32 or ord(ch) == 127 for ch in redacted
        ):
            raise AutomataToolError(
                "terminal.invalid_argument",
                f"purpose must be <= {MAX_PURPOSE_CHARS} single-line characters",
            )
        return redacted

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

    def _cursor_index(self, cursor: object) -> tuple[int, int | None]:
        """Parse c0, c0:seq (after event) or c0:seq:offset (inside event)."""
        if cursor is None:
            return 0, None
        if not isinstance(cursor, str) or not cursor:
            raise AutomataToolError(
                "terminal.invalid_argument", "cursor must be an opaque token"
            )
        if cursor == "c0":
            return 0, None
        match = re.fullmatch(r"c0:(\d+)(?::(\d+))?", cursor)
        if match is None:
            raise AutomataToolError(
                "terminal.invalid_argument", f"invalid cursor {cursor!r}"
            )
        offset = int(match.group(2)) if match.group(2) is not None else None
        return int(match.group(1)), offset

    def _append_event(
        self,
        session: TerminalSession,
        kind: str,
        run_id: str | None,
        *,
        text: str = "",
        payload_extra: dict[str, object] | None = None,
    ) -> str:
        session.event_seq += 1
        session.cursor = f"c0:{session.event_seq}"
        payload: dict[str, object] = {"text": text}
        if payload_extra is not None:
            payload.update(payload_extra)
        session.events.append(
            {
                "schema": "automata.terminal-event.v1",
                "seq": session.event_seq,
                "ts_ms": self._clock(),
                "chat_session_id": session.chat_session_id,
                "terminal_id": session.id,
                "run_id": run_id,
                "kind": kind,
                "cursor": session.cursor,
                "read_only": False,
                "payload": payload,
            }
        )
        return session.cursor

    def _transition(self, session: TerminalSession, target: str) -> None:
        try:
            session.state = transition(session.state, target)
        except StateTransitionError as error:
            raise AutomataToolError("terminal.invalid_state", str(error)) from error

    def _execute_python(
        self,
        session: TerminalSession,
        tree: ast.Module,
        deadline: float | None,
        event: dict[str, object],
    ) -> tuple[str, str | None, str | None, bool, bool]:
        context = AutomataContext(
            chat_session_id=session.chat_session_id,
            terminal_id=session.id,
            transport=self._transport_for(session.chat_session_id, session.id),
        )
        stream = _EventStream(self, session, event)
        value: object = None
        exception: str | None = None
        timed_out = False
        cancelled = False
        body = tree.body
        previous_trace = sys.gettrace()

        def trace(frame: types.FrameType, event: str, _arg: object) -> object:
            if event == "line" and frame.f_code.co_filename == "<terminal>":
                if session.cancel_requested:
                    raise _RunCancelledError
                if deadline is not None and time.monotonic() >= deadline:
                    raise _RunTimedOutError
            return trace

        sys.settrace(trace)  # ty: ignore[invalid-argument-type]
        try:
            with (
                bind_context(context),
                contextlib.redirect_stdout(stream),
                contextlib.redirect_stderr(stream),
            ):
                try:
                    if body and isinstance(body[-1], ast.Expr):
                        prefix = ast.Module(body=body[:-1], type_ignores=[])
                        if prefix.body:
                            exec(  # noqa: S102
                                compile(prefix, "<terminal>", "exec"), session.namespace
                            )
                        expression = ast.Expression(body[-1].value)
                        value = eval(  # noqa: S307
                            compile(expression, "<terminal>", "eval"),
                            session.namespace,
                        )
                    else:
                        exec(compile(tree, "<terminal>", "exec"), session.namespace)  # noqa: S102
                except _RunTimedOutError:
                    timed_out = True
                except _RunCancelledError:
                    cancelled = True
                except BaseException as error:  # noqa: BLE001 - reported as the run exception
                    exception = f"{type(error).__name__}: {error}"
        finally:
            sys.settrace(previous_trace)
        output = stream.getvalue()
        last = None if exception is not None or timed_out or cancelled else repr(value)
        return output, last, exception, timed_out, cancelled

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
        artifacts: list[dict[str, object]] | None = None,
        semantic_events: list[str] | None = None,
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
            "artifacts": artifacts or [],
            "semantic_events": semantic_events or [],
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
        max_terminals = chat.limits.get("max_terminals", DEFAULT_MAX_TERMINALS)
        if len(chat.terminals) >= max_terminals:
            raise AutomataToolError(
                "terminal.limit_reached",
                f"live terminal limit {max_terminals} reached",
            )
        session = TerminalSession(
            id=terminal_id,
            chat_session_id=caller_chat,
            kind=str(kind),
            purpose=purpose,
            created_at_ms=self._clock(),
            namespace=fresh_terminal_globals(),
        )
        chat.terminals[terminal_id] = session
        summary = session.summary(caller_chat)
        self._record_delta(caller_chat, "created", summary)
        self._persist()
        return summary

    def _add_subscription(
        self,
        session: TerminalSession,
        caller_chat: str,
        *,
        run_id: str | None,
        read_only: bool,
        kind: str,
    ) -> dict[str, object]:
        subscription: dict[str, object] = {
            "id": len(self._subscriptions) + 1,
            "terminal_id": session.id,
            "owner_chat_session_id": session.chat_session_id,
            "caller_chat_session_id": caller_chat,
            "chat_session_id": session.chat_session_id,
            "cursor": session.cursor,
            "read_only": read_only,
            "active": True,
            "one_shot": True,
            "run_id": run_id,
            "kind": kind,
        }
        self._subscriptions.append(subscription)
        return subscription

    def _finalize_python_run(  # noqa: PLR0915
        self,
        session: TerminalSession,
        run_id: str,
        started_ms: int,
        raw: tuple[str, str | None, str | None, bool, bool],
        outcome: dict[str, object],
    ) -> dict[str, object]:
        (
            raw_stdout,
            raw_last_expression,
            raw_exception,
            timed_out,
            cancelled,
        ) = raw
        with self._lock:
            chat = self._chats.get(session.chat_session_id)
            tombstone = chat.tombstones.get(session.id) if chat else None
            terminated_during_run = tombstone is not None
            if terminated_during_run or self._is_interrupted(session):
                run_state = run_transition("running", "killed")
            elif timed_out or cancelled:
                run_state = run_transition("running", "cancelled")
                self._transition(session, "idle")
            elif raw_exception is not None:
                run_state = run_transition("running", "error")
                self._transition(session, "idle")
            else:
                run_state = run_transition("running", "ok")
                self._transition(session, "idle")
            full_stdout, stdout_redacted = self.redactor.redact_text(raw_stdout)
            redacted_last, last_redacted = self.redactor.redact_text(
                raw_last_expression or ""
            )
            redacted_exception, exception_redacted = self.redactor.redact_text(
                raw_exception or ""
            )
            stdout_text, truncated_out = _clip(full_stdout, MAX_STDOUT_CHARS)
            last_expression, truncated_last = _clip(redacted_last, MAX_LAST_EXPR_CHARS)
            exception_text, truncated_exc = _clip(
                redacted_exception, MAX_EXCEPTION_CHARS
            )
            truncated = truncated_out or truncated_last or truncated_exc
            artifacts: list[dict[str, object]] = []
            if truncated_out:
                data = full_stdout.encode("utf-8")
                digest = hashlib.sha256(data).hexdigest()
                self._artifacts[digest] = data
                artifacts.append(
                    {
                        "sha256": digest,
                        "bytes": len(data),
                        "name": f"{run_id}-stdout.txt",
                    }
                )
            session.active_run_id = None
            session.run_thread_id = None
            session.unread += 1
            run_event = next(
                (
                    event
                    for event in session.events
                    if event.get("run_id") == run_id
                    and event.get("kind") == "run_started"
                ),
                None,
            )
            if run_event is not None:
                payload = run_event.get("payload")
                if isinstance(payload, dict):
                    payload["text"] = full_stdout
                    if stdout_redacted:
                        payload["redacted"] = True
            self._append_event(
                session,
                "run_finished",
                run_id,
                text=redacted_exception,
                payload_extra={
                    "run_state": run_state,
                    "timed_out": timed_out,
                    "redacted": stdout_redacted or exception_redacted or last_redacted,
                },
            )
            if raw_exception is not None or timed_out or cancelled:
                run_last_expression: str | None = None
            else:
                run_last_expression = last_expression or "None"
            exit_code = 0 if run_state == "ok" else 1 if run_state == "error" else None
            run = self._run_summary(
                session,
                run_id,
                run_state,
                started_ms,
                self._clock(),
                stdout_text,
                run_last_expression,
                exception_text or None,
                exit_code,
                truncated,
                artifacts,
                ["timeout"] if timed_out else [],
            )
            session.runs.append(run)
            self._publish_notifications(session, run_id, run_state, exit_code)
            self._record_delta(
                session.chat_session_id,
                "state",
                session.summary(session.chat_session_id),
            )
            if terminated_during_run:
                assert tombstone is not None  # noqa: S101
                self._transcripts[tombstone.transcript_ref] = copy.deepcopy(
                    session.events
                )
            self._persist()
            outcome["run"] = run
            self._condition.notify_all()
            return run

    def _terminal_run(  # noqa: PLR0915
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        with self._lock:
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
                    "terminal.invalid_state",
                    f"{session.id} is {session.state}, not idle",
                )
            try:
                tree = validate_source(code)
            except TerminalSandboxError as error:
                hint = f"; {error.hint}" if error.hint else ""
                raise AutomataToolError(error.code, f"{error.message}{hint}") from error
            self._transition(session, "running")
            session.run_seq += 1
            run_id = f"{session.id}-run_{session.run_seq}"
            started_ms = self._clock()
            session.active_run_id = run_id
            session.cancel_requested = False
            session.run_thread_id = None
            self._append_event(session, "run_started", run_id)
            run_event = session.events[-1]
            deadline = time.monotonic() + timeout_ms / 1000.0
        completion = threading.Event()
        outcome: dict[str, object] = {}

        def worker() -> None:
            with self._lock:
                session.run_thread_id = threading.get_ident()
            try:
                raw = self._execute_python(session, tree, deadline, run_event)
            except BaseException as error:  # noqa: BLE001 - finalize as error
                raw = ("", None, f"{type(error).__name__}: {error}", False, False)
            try:
                self._finalize_python_run(session, run_id, started_ms, raw, outcome)
            finally:
                completion.set()

        thread = threading.Thread(
            target=worker,
            name=f"terminal-{session.id}-{run_id}",
            daemon=True,
        )
        thread.start()
        wait_seconds = None if self._yield_ms <= 0 else self._yield_ms / 1000.0
        finished = completion.wait(wait_seconds)
        with self._lock:
            run_value = outcome.get("run")
            if isinstance(run_value, dict) and (
                finished or session.active_run_id != run_id
            ):
                return copy.deepcopy(cast("dict[str, object]", run_value))
            payload = run_event.get("payload")
            current_stdout = ""
            if isinstance(payload, dict):
                raw_text = payload.get("text")
                if isinstance(raw_text, str):
                    current_stdout = raw_text
            stdout_text, truncated = _clip(current_stdout, MAX_STDOUT_CHARS)
            running_run = self._run_summary(
                session,
                run_id,
                "running",
                started_ms,
                None,
                stdout_text,
                None,
                None,
                None,
                truncated,
                [],
                [],
            )
            if self._auto_subscribe:
                self._add_subscription(
                    session,
                    caller_chat,
                    run_id=run_id,
                    read_only=False,
                    kind="auto",
                )
            self._persist()
            return running_run

    def _terminal_read(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=False
        )
        after_seq, after_offset = self._cursor_index(arguments["cursor"])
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
        remaining = limit
        last_cursor = session.cursor
        truncated = False
        for index, event in enumerate(session.events):
            seq = event.get("seq")
            if not isinstance(seq, int):
                continue
            if after_offset is None:
                if seq <= after_seq:
                    continue
                start = 0
            else:
                if seq < after_seq:
                    continue
                start = after_offset if seq == after_seq else 0
            payload = event.get("payload")
            text = ""
            if isinstance(payload, dict):
                raw_text = payload.get("text")
                if isinstance(raw_text, str):
                    text = raw_text
            available = text[start:]
            if not available:
                last_cursor = f"c0:{seq}"
                continue
            piece = available[:remaining]
            pieces.append(piece)
            remaining -= len(piece)
            if len(piece) < len(available):
                last_cursor = f"c0:{seq}:{start + len(piece)}"
                truncated = True
                break
            last_cursor = f"c0:{seq}"
            if remaining == 0:
                for later in session.events[index + 1 :]:
                    later_payload = later.get("payload")
                    if (
                        isinstance(later_payload, dict)
                        and isinstance(later_payload.get("text"), str)
                        and later_payload["text"]
                    ):
                        truncated = True
                        break
                break
        return {
            "id": session.id,
            "chat_session_id": session.chat_session_id,
            "state": session.state,
            "cursor": last_cursor,
            "text": "".join(pieces),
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
        if (
            session.state == "running"
            and session.run_thread_id == threading.get_ident()
        ):
            raise AutomataToolError(
                "terminal.invalid_state",
                "cannot wait on the caller's own active terminal or run",
            )
        timed_out = False
        cancelled = False
        met = False
        if session.state == "running":
            deadline = time.monotonic() + timeout_ms / 1000.0
            while self._is_running(session):
                if self._turn_cancelled.get(caller_chat, False):
                    cancelled = True
                    break
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    timed_out = True
                    break
                self._condition.wait(remaining)
            met = not timed_out and not cancelled and not self._is_running(session)
        else:
            met = True
        return {
            "id": session.id,
            "state": session.state,
            "cursor": session.cursor,
            "met": met,
            "timed_out": timed_out,
            "cancelled": cancelled,
            "read_only": read_only,
            "run": session.runs[-1] if session.runs else None,
            "program_result": session.program_result,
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
        caller_workspace = self._workspace_for(caller_chat)
        rows: list[dict[str, object]] = []
        for chat_id in sorted(self._chats):
            if self._workspace_for(chat_id) != caller_workspace:
                continue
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
        summary = session.summary(caller_chat)
        self._record_delta(caller_chat, "updated", summary)
        self._persist()
        return summary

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
        if session.kind == "program":
            self._kill_program_process(session)
        if session.run_thread_id != threading.get_ident():
            deadline = time.monotonic() + 2.0
            while session.active_run_id is not None:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                self._condition.wait(remaining)
        self._condition.notify_all()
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
        now = self._clock()
        if session.state == "running":
            session.cancel_requested = True
            if session.kind == "program":
                self._kill_program_process(session)
        self._transition(session, "terminated")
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
        self._publish_notifications(session, None, "terminated")
        self._record_delta(session.chat_session_id, "terminated", summary)
        self._persist()
        self._condition.notify_all()
        return summary

    def _terminal_notify(
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        session, _chat, read_only = self._lookup(
            caller_chat, arguments["id"], owner_only=False
        )
        self._cursor_index(arguments["cursor"])
        run_id_arg = arguments.get("run_id")
        if run_id_arg is not None and not isinstance(run_id_arg, str):
            raise AutomataToolError(
                "terminal.invalid_argument", "run_id must be a string or null"
            )
        target_run_id: str | None = None
        completed_run: dict[str, object] | None = None
        if isinstance(run_id_arg, str) and run_id_arg:
            if session.active_run_id == run_id_arg:
                target_run_id = run_id_arg
            else:
                match = next(
                    (run for run in session.runs if run.get("run_id") == run_id_arg),
                    None,
                )
                if match is None:
                    raise AutomataToolError(
                        "terminal.not_found",
                        f"unknown run {run_id_arg!r}",
                    )
                target_run_id = run_id_arg
                completed_run = match
        elif session.state == "running":
            target_run_id = session.active_run_id
        else:
            raise AutomataToolError(
                "terminal.no_active_run",
                "terminal has no active run; pass run_id or start work first",
            )
        subscription = self._add_subscription(
            session,
            caller_chat,
            run_id=target_run_id,
            read_only=read_only,
            kind="explicit",
        )
        if completed_run is not None:
            exit_status = completed_run.get("exit_status")
            self._queue_notification(
                subscription,
                session,
                target_run_id,
                str(completed_run.get("state", "ok")),
                exit_status if isinstance(exit_status, int) else None,
            )
        self._persist()
        return subscription

    def _kill_program_process(self, session: TerminalSession) -> None:
        process = session.program_process
        if process is None or process.poll() is not None:
            return
        try:
            os.killpg(os.getpgid(process.pid), signal.SIGKILL)
        except ProcessLookupError, PermissionError, OSError:
            with contextlib.suppress(OSError):
                process.kill()

    def _terminal_start(  # noqa: PLR0915
        self, caller_chat: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        with self._lock:
            session, _chat, _read_only = self._lookup(
                caller_chat, arguments["id"], owner_only=True
            )
            if session.kind != "program":
                raise AutomataToolError(
                    "terminal.invalid_state",
                    f"{session.id} is not a program terminal",
                )
            if session.state == "running":
                raise AutomataToolError(
                    "terminal.busy", f"{session.id} already has an active run"
                )
            if session.state not in {"idle", "exited"}:
                raise AutomataToolError(
                    "terminal.invalid_state",
                    f"{session.id} is {session.state}, not idle or exited",
                )
            try:
                request = validate_program_request(
                    arguments["argv"],
                    workspace_root=self.workspace_root,
                    cwd=arguments["cwd"],
                    env=arguments["env"],
                    stdin=arguments["stdin"],
                )
            except ProgramPolicyError as error:
                hint = f"; {error.hint}" if error.hint else ""
                raise AutomataToolError(error.code, f"{error.message}{hint}") from error
            stdin_bytes = (
                request.stdin.encode("utf-8") if request.stdin is not None else None
            )
            try:
                process = subprocess.Popen(  # noqa: S603
                    list(request.argv),
                    cwd=str(request.cwd),
                    env=request.env,
                    stdin=(
                        subprocess.PIPE
                        if request.stdin is not None
                        else subprocess.DEVNULL
                    ),
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    start_new_session=True,
                )
            except OSError as error:
                raise AutomataToolError(
                    "terminal.unavailable",
                    f"cannot start {request.argv[0]!r}: {error}",
                ) from error
            self._transition(session, "running")
            session.run_seq += 1
            run_id = f"{session.id}-program-{session.run_seq}"
            started_ms = self._clock()
            session.active_run_id = run_id
            session.cancel_requested = False
            session.run_thread_id = threading.get_ident()
            session.program_process = process
            redacted_argv = [
                self.redactor.redact_text(item)[0] for item in request.requested_argv
            ]
            session.program = {
                "argv": redacted_argv,
                "cgroup": f"pgroup:{session.chat_session_id}:{session.id}",
            }
            self._append_event(session, "run_started", run_id)
            self._record_delta(
                session.chat_session_id,
                "state",
                session.summary(session.chat_session_id),
            )
            self._persist()
        try:
            stdout_bytes, stderr_bytes = process.communicate(input=stdin_bytes)
        except BaseException as error:  # reported as unavailable
            self._kill_program_process(session)
            with self._lock:
                session.active_run_id = None
                session.run_thread_id = None
                session.program_process = None
                if session.state == "running":
                    self._transition(session, "idle")
                self._condition.notify_all()
            raise AutomataToolError(
                "terminal.unavailable",
                f"program communication failed: {type(error).__name__}: {error}",
            ) from error
        ended_ms = self._clock()
        raw_stdout = stdout_bytes.decode("utf-8", errors="replace")
        raw_stderr = stderr_bytes.decode("utf-8", errors="replace")
        full_stdout, stdout_redacted = self.redactor.redact_text(raw_stdout)
        full_stderr, stderr_redacted = self.redactor.redact_text(raw_stderr)
        stdout_text, truncated_out = _clip(full_stdout, MAX_STDOUT_CHARS)
        stderr_text, truncated_err = _clip(full_stderr, MAX_STDOUT_CHARS)
        truncated = truncated_out or truncated_err
        duration_ms = max(0, ended_ms - started_ms)
        with self._lock:
            chat = self._chats.get(session.chat_session_id)
            tombstone = chat.tombstones.get(session.id) if chat else None
            if tombstone is not None:
                terminal_state = "terminated"
                run_state = run_transition("running", "killed")
            elif self._is_interrupted(session):
                terminal_state = "interrupted"
                run_state = run_transition("running", "killed")
            elif self._was_cancelled(session):
                self._transition(session, "exited")
                terminal_state = "exited"
                run_state = run_transition("running", "cancelled")
            else:
                self._transition(session, "exited")
                terminal_state = "exited"
                run_state = run_transition(
                    "running", "ok" if process.returncode == 0 else "error"
                )
            artifacts: list[dict[str, object]] = []
            for name, data in (
                (f"{run_id}-stdout.txt", full_stdout.encode("utf-8")),
                (f"{run_id}-stderr.txt", full_stderr.encode("utf-8")),
            ):
                if not data:
                    continue
                digest = hashlib.sha256(data).hexdigest()
                self._artifacts[digest] = data
                artifacts.append({"sha256": digest, "bytes": len(data), "name": name})
            session.active_run_id = None
            session.run_thread_id = None
            session.program_process = None
            session.unread += 1
            cursor = self._append_event(
                session,
                "run_finished",
                run_id,
                text=stdout_text + stderr_text,
                payload_extra={
                    "run_state": run_state,
                    "exit_status": process.returncode,
                    "duration_ms": duration_ms,
                    "redacted": stdout_redacted or stderr_redacted,
                },
            )
            result: dict[str, object] = {
                "schema": "automata.program-terminal-result.v1",
                "id": session.id,
                "terminal_id": session.id,
                "argv": redacted_argv,
                "cwd": request.cwd_relative,
                "exit_status": process.returncode,
                "stdout_text": stdout_text,
                "stderr_text": stderr_text,
                "duration_ms": duration_ms,
                "cursor": cursor,
                "truncated": truncated,
                "artifacts": artifacts,
                "interrupted": session.cancel_requested,
                "state": terminal_state,
                "run_state": run_state,
                "timed_out": False,
            }
            session.program_result = result
            self._publish_notifications(session, run_id, run_state, process.returncode)
            self._record_delta(
                session.chat_session_id,
                "state",
                session.summary(session.chat_session_id),
            )
            if tombstone is not None:
                self._transcripts[tombstone.transcript_ref] = copy.deepcopy(
                    session.events
                )
            self._persist()
            self._condition.notify_all()
            return result

    def restart_cleanup(self) -> list[dict[str, object]]:
        """Mark every live terminal interrupted after a daemon restart."""
        summaries: list[dict[str, object]] = []
        with self._lock:
            for chat in self._chats.values():
                for session in chat.terminals.values():
                    if session.state in {"terminated", "interrupted"}:
                        continue
                    if session.state == "running":
                        session.cancel_requested = True
                        self._kill_program_process(session)
                    self._transition(session, "interrupted")
                    session.interrupt_reason = "daemon_restart"
                    session.active_run_id = None
                    session.run_thread_id = None
                    self._append_event(
                        session,
                        "terminal_state",
                        None,
                        payload_extra={
                            "state": "interrupted",
                            "reason": "daemon_restart",
                        },
                    )
                    session.unread += 1
                    self._publish_notifications(session, None, "interrupted")
                    summary = session.summary(session.chat_session_id)
                    self._record_delta(session.chat_session_id, "state", summary)
                    summaries.append(summary)
            self._persist()
            self._condition.notify_all()
        return summaries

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
        if name in {"run", "start"}:
            return handler(caller_chat, arguments)
        with self._lock:
            return handler(caller_chat, arguments)

    @staticmethod
    def _snapshot_json(snapshot: dict[str, object]) -> str:
        return json.dumps(snapshot, sort_keys=True, separators=(",", ":"))

    def _bounded_snapshot(
        self,
        target_chat: str,
        caller_chat: str,
        chat: _ChatState,
        *,
        generated_from: str,
        max_chars: int,
    ) -> dict[str, object]:
        terminals = [
            chat.terminals[terminal_id].summary(caller_chat)
            for terminal_id in sorted(chat.terminals)
        ]
        tombstones = [
            {
                "id": tombstone.id,
                "chat_session_id": tombstone.chat_session_id,
                "kind": tombstone.kind,
                "reason": tombstone.reason,
                "terminated_at_ms": tombstone.terminated_at_ms,
                "transcript_ref": tombstone.transcript_ref,
            }
            for _id, tombstone in sorted(chat.tombstones.items())
        ]
        subscriptions = [
            {
                "id": _as_int(subscription.get("id")),
                "terminal_id": str(subscription.get("terminal_id", "")),
                "caller_chat_session_id": str(
                    subscription.get("caller_chat_session_id", "")
                ),
                "cursor": str(subscription.get("cursor", "c0")),
                "read_only": bool(subscription.get("read_only", False)),
                "active": bool(subscription.get("active", True)),
            }
            for subscription in self._subscriptions
            if subscription.get("owner_chat_session_id") == target_chat
            and subscription.get("caller_chat_session_id") == caller_chat
        ]
        subscriptions.sort(key=lambda item: item["id"])
        pending_notifications = [
            copy.deepcopy(event)
            for target, event in self._notification_recipients
            if target == caller_chat and event.get("chat_session_id") == target_chat
        ]
        budget: dict[str, object] = {
            "max_chars": max_chars,
            "used_chars": 0,
            "truncated": False,
        }
        snapshot: dict[str, object] = {
            "schema": SNAPSHOT_SCHEMA,
            "chat_session_id": target_chat,
            "caller_chat_session_id": caller_chat,
            "generated_at_ms": self._clock(),
            "read_only": caller_chat != target_chat,
            "generated_from": generated_from,
            "sequence": self._journal_seq,
            "compacting": bool(self._compacting.get(target_chat, False)),
            "terminals": terminals,
            "tombstones": tombstones,
            "subscriptions": subscriptions,
            "pending_notifications": pending_notifications,
            "budget": budget,
        }
        truncated = False

        def trim_once() -> bool:
            nonlocal truncated
            for key in (
                "pending_notifications",
                "subscriptions",
                "tombstones",
                "terminals",
            ):
                items = snapshot[key]
                if isinstance(items, list) and items:
                    items.pop()
                    truncated = True
                    budget["truncated"] = True
                    return True
            return False

        while True:
            size = len(self._snapshot_json(snapshot))
            if size > max_chars:
                if not trim_once():
                    break
                continue
            if budget["used_chars"] == size:
                break
            budget["used_chars"] = size
        return cast("dict[str, object]", self.redactor.redact(snapshot).value)

    def snapshot(
        self,
        caller_chat: str,
        chat_session_id: str | None = None,
        *,
        generated_from: str = "registry",
        max_chars: int = DEFAULT_SNAPSHOT_CHARS,
    ) -> dict[str, object]:
        """Return a generated terminal snapshot for one chat and caller."""
        if (
            isinstance(max_chars, bool)
            or not isinstance(max_chars, int)
            or max_chars < 256
        ):
            raise AutomataToolError(
                "terminal.invalid_argument", "max_chars must be an integer >= 256"
            )
        with self._lock:
            target_chat = chat_session_id or caller_chat
            if self._workspace_for(caller_chat) != self._workspace_for(target_chat):
                raise AutomataToolError(
                    "permission.denied",
                    f"chat {target_chat!r} is outside caller workspace scope",
                )
            chat = self._ensure_chat(target_chat)
            return self._bounded_snapshot(
                target_chat,
                caller_chat,
                chat,
                generated_from=generated_from,
                max_chars=max_chars,
            )

    def transcript(self, transcript_ref: str) -> list[dict[str, object]]:
        """Return the archived transcript for one termination reference."""
        with self._lock:
            events = self._transcripts.get(transcript_ref)
        if events is None:
            raise AutomataToolError(
                "terminal.not_found", f"no archived transcript {transcript_ref!r}"
            )
        return copy.deepcopy(events)

    def _queue_notification(
        self,
        subscription: dict[str, object],
        session: TerminalSession,
        run_id: str | None,
        state: str,
        exit_code: int | None,
    ) -> None:
        caller = str(subscription.get("caller_chat_session_id", ""))
        owner = session.chat_session_id
        read_only = bool(subscription.get("read_only", False))
        self._notification_seq += 1
        event_id = self._notification_seq
        payload: dict[str, object] = {
            "event_id": event_id,
            "terminal_id": session.id,
            "run_id": run_id,
            "state": state,
            "status": state,
            "exit_code": exit_code,
            "cursor": session.cursor,
            "origin": "terminal_host",
            "untrusted": read_only,
        }
        notification: dict[str, object] = {
            "schema": "automata.terminal-event.v1",
            "seq": event_id,
            "ts_ms": self._clock(),
            "chat_session_id": owner,
            "terminal_id": session.id,
            "run_id": run_id,
            "kind": "notification",
            "cursor": session.cursor,
            "read_only": read_only,
            "payload": payload,
        }
        redacted = cast("dict[str, object]", self.redactor.redact(notification).value)
        pending_indices = [
            index
            for index, (target, _event) in enumerate(self._notification_recipients)
            if target == caller
        ]
        if len(pending_indices) >= self._pending_notification_limit:
            drop_index = pending_indices[0]
            self._notification_recipients.pop(drop_index)
            self._notification_coalesced[caller] = (
                self._notification_coalesced.get(caller, 0) + 1
            )
        self._notification_recipients.append((caller, redacted))
        if subscription.get("one_shot", True):
            subscription["active"] = False

    def _publish_notifications(
        self,
        session: TerminalSession,
        run_id: str | None,
        state: str,
        exit_code: int | None = None,
    ) -> None:
        """Queue one-shot notifications for active matching subscriptions."""
        owner = session.chat_session_id
        owner_workspace = self._workspace_for(owner)
        for subscription in self._subscriptions:
            if not subscription.get("active"):
                continue
            if (
                subscription.get("owner_chat_session_id") != owner
                or subscription.get("terminal_id") != session.id
            ):
                continue
            subscription_run = subscription.get("run_id")
            if (
                subscription_run is not None
                and run_id is not None
                and subscription_run != run_id
            ):
                continue
            caller = str(subscription.get("caller_chat_session_id", ""))
            if self._workspace_for(caller) != owner_workspace:
                continue
            effective_run_id = (
                run_id if run_id is not None else cast("str | None", subscription_run)
            )
            self._queue_notification(
                subscription, session, effective_run_id, state, exit_code
            )

    def notifications_for(self, caller_chat: str) -> list[dict[str, object]]:
        """Return queued notifications visible to one caller."""
        with self._lock:
            return [
                copy.deepcopy(item)
                for target, item in self._notification_recipients
                if target == caller_chat
            ]

    def notification_coalesced(self, caller_chat: str) -> int:
        """Return the number of pending notifications coalesced for a caller."""
        with self._lock:
            return self._notification_coalesced.get(caller_chat, 0)

    def notification_pending_count(self, caller_chat: str) -> int:
        """Return the number of pending notifications for a caller."""
        with self._lock:
            return sum(
                1
                for target, _event in self._notification_recipients
                if target == caller_chat
            )

    def cancel_turn(self, chat_session_id: str) -> None:
        """Cancel blocking waits for one Chat Session's turn."""
        with self._lock:
            self._turn_cancelled[chat_session_id] = True
            self._condition.notify_all()

    def clear_turn_cancel(self, chat_session_id: str) -> None:
        """Clear a previous turn cancellation before a new turn."""
        with self._lock:
            self._turn_cancelled[chat_session_id] = False

    def json_tool_schemas(self) -> list[dict[str, object]]:
        """Return the JSON/MCP terminal tool schema snapshot."""
        schemas: list[dict[str, object]] = []
        for spec in MODULES["terminal"]:
            name = f"terminal_{spec.name}"
            parameters: dict[str, object] = {}
            for param in spec.parameters:
                entry: dict[str, object] = {
                    "annotation": param.annotation,
                    "required": param.required,
                    "description": param.description,
                }
                if not param.required and not param.unset:
                    entry["default"] = param.default
                parameters[param.name] = entry
            schemas.append(
                {
                    "name": name,
                    "canonical": spec.canonical,
                    "description": spec.summary,
                    "parameters": parameters,
                }
            )
        return schemas

    def _was_cancelled(self, session: TerminalSession) -> bool:
        return session.cancel_requested

    def _is_running(self, session: TerminalSession) -> bool:
        return session.state == "running"

    def _is_interrupted(self, session: TerminalSession) -> bool:
        return session.state == "interrupted"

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
