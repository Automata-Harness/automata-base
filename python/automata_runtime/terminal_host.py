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
import contextvars
import copy
import hashlib
import json
import os
import platform
import random
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, cast

from automata_runtime.automata_api import (
    AutomataContext,
    AutomataToolError,
    bind_context,
    fresh_terminal_globals,
    prompt_text,
)
from automata_runtime.automata_api_spec import (
    MODULES,
    TOOLS_BY_CANONICAL,
    ToolSpec,
)
from automata_runtime.environment_profiles import (
    EnvironmentProfileError,
    EnvironmentSnapshot,
    parse_profiles,
    resolve_parameters,
    run_classic_setup,
)
from automata_runtime.environment_profiles import (
    snapshot_for as environment_snapshot_for,
)
from automata_runtime.fs_host import WorkspaceFs
from automata_runtime.journal import (
    JournalRecord,
    JournalSchemaError,
    canonical_json,
    sha256_json,
    sha256_text,
    validate_journal_records,
)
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
from automata_runtime.repl_tools_declarations import (
    parse_bash_patterns,
    parse_gitignore_paths,
)
from automata_runtime.repl_tools_generation import (
    PackageRuntime as _PackageRuntime,
)
from automata_runtime.repl_tools_generation import (
    ReplToolsSnapshot,
    ReplToolsStageError,
    discover_packages_strict,
    stage_snapshot,
)
from automata_runtime.repl_tools_ignore import sync_repl_tool_gitignore
from automata_runtime.replay_diagnostics import diagnose_action
from automata_runtime.shell_policy import bash_replacements, replacement_refusal
from automata_runtime.terminal_sandbox import (
    TerminalSandboxError,
    suspend_terminal_run_guard,
    terminal_run_guard,
    validate_source,
)
from automata_runtime.terminal_state import (
    StateTransitionError,
    run_transition,
    transition,
)

if TYPE_CHECKING:
    import types
    from collections.abc import Callable, Generator, Iterable

TERMINAL_SCHEMA = "automata.terminal.v1"
RUN_SCHEMA = "automata.terminal-run.v1"
SNAPSHOT_SCHEMA = "automata.terminal-snapshot.v1"
STORE_SCHEMA = "automata.terminal-registry-store.v1"
DEFAULT_SNAPSHOT_CHARS = 8000
DEFAULT_YIELD_MS = 1000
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
MAX_TOOLS_EXECUTED = 64
_CANONICAL_TOOL_PATTERN = re.compile(r"^automata\.[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$")
JSON_TERMINAL_TOOLS: dict[str, str] = {
    f"terminal_{spec.name}": spec.canonical for spec in MODULES["terminal"]
}


class _RunCancelledError(Exception):
    """Internal signal that a running cell was interrupted or terminated."""


class _RunTimedOutError(Exception):
    """Internal signal that a running cell reached its timeout."""


_ROUTED_STDIO_LOCK = threading.Lock()
_ROUTED_STREAMS: dict[int, _EventStream] = {}
_ROUTED_STDIO: dict[str, object] = {
    "count": 0,
    "stdout": None,
    "stderr": None,
}


class _ThreadRoutedStream:
    """Route writes from terminal worker threads to their own event stream."""

    def __init__(self, fallback: object) -> None:
        self._fallback = fallback

    def write(self, text: str) -> int:
        stream = _ROUTED_STREAMS.get(threading.get_ident())
        if stream is not None:
            return stream.write(text)
        return cast("int", cast("Any", self._fallback).write(text))

    def flush(self) -> None:
        stream = _ROUTED_STREAMS.get(threading.get_ident())
        if stream is not None:
            stream.flush()
            return
        flush = getattr(self._fallback, "flush", None)
        if callable(flush):
            flush()

    def __getattr__(self, name: str) -> object:
        return getattr(self._fallback, name)


@contextlib.contextmanager
def _route_stdio(stream: _EventStream) -> Generator[None]:
    """Install a thread-routed stdout/stderr proxy for concurrent runs."""
    thread_id = threading.get_ident()
    with _ROUTED_STDIO_LOCK:
        _ROUTED_STREAMS[thread_id] = stream
        if _ROUTED_STDIO["count"] == 0:
            _ROUTED_STDIO["stdout"] = sys.stdout
            _ROUTED_STDIO["stderr"] = sys.stderr
            sys.stdout = cast("object", _ThreadRoutedStream(sys.stdout))  # type: ignore[assignment]
            sys.stderr = cast("object", _ThreadRoutedStream(sys.stderr))  # type: ignore[assignment]
        _ROUTED_STDIO["count"] = cast("int", _ROUTED_STDIO["count"]) + 1
    try:
        yield
    finally:
        with _ROUTED_STDIO_LOCK:
            _ROUTED_STREAMS.pop(thread_id, None)
            count = _ROUTED_STDIO["count"] - 1
            _ROUTED_STDIO["count"] = count
            if count == 0:
                if isinstance(sys.stdout, _ThreadRoutedStream):
                    sys.stdout = _ROUTED_STDIO["stdout"]
                if isinstance(sys.stderr, _ThreadRoutedStream):
                    sys.stderr = _ROUTED_STDIO["stderr"]
                _ROUTED_STDIO["stdout"] = None
                _ROUTED_STDIO["stderr"] = None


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


_REAL_MONOTONIC = time.monotonic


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


@dataclass(slots=True)
class JournalSpan:
    """In-flight journal span for one dispatched action."""

    seq: int
    span_id: str
    chat_session_id: str
    actor_chat_session_id: str
    terminal_id: str
    canonical: str
    layer: int
    origin: str
    args_redacted: dict[str, object]
    args_digest: str
    redacted: bool
    policy_decision: str
    generation: str
    replay_mode: str
    fork_of_chat_session_id: str | None
    json_tool: str | None
    host_call_id: str | None
    request_id: str
    terminal_digest: str
    env_digest: str
    image_digest: str
    package_digest: str
    workspace_snapshot: str
    generations: dict[str, dict[str, str]] = field(default_factory=dict)
    runtime_controls: dict[str, int | None] = field(default_factory=dict)
    secret_refs: tuple[str, ...] = ()
    run_id: str | None = None
    finished: bool = False


_CURRENT_SPAN: contextvars.ContextVar[JournalSpan | None] = contextvars.ContextVar(
    "automata_journal_span", default=None
)
_FIXED_TIME_LOCK = threading.Lock()


@contextlib.contextmanager
def _fixed_time_context(fixed_time_ms: int | None) -> Generator[None]:
    """Patch Python clock services for deterministic replay when requested."""
    if fixed_time_ms is None:
        yield
        return
    seconds = fixed_time_ms / 1000.0
    nanoseconds = fixed_time_ms * 1_000_000
    original = {
        name: getattr(time, name)
        for name in (
            "time",
            "time_ns",
            "monotonic",
            "monotonic_ns",
            "perf_counter",
            "perf_counter_ns",
        )
    }
    replacements: dict[str, object] = {
        "time": lambda: seconds,
        "time_ns": lambda: nanoseconds,
        "monotonic": lambda: seconds,
        "monotonic_ns": lambda: nanoseconds,
        "perf_counter": lambda: seconds,
        "perf_counter_ns": lambda: nanoseconds,
    }
    with _FIXED_TIME_LOCK:
        try:
            for name, replacement in replacements.items():
                setattr(time, name, replacement)
            yield
        finally:
            for name, value in original.items():
                setattr(time, name, value)


@dataclass(frozen=True, slots=True)
class WorkspaceSnapshot:
    """One stored workspace snapshot reference and manifest."""

    id: str
    digest: str
    files: tuple[dict[str, object], ...]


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
    environment: dict[str, object] | None = None
    environment_env: dict[str, str] | None = None
    tools_executed: list[str] = field(default_factory=list)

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
            "purpose": self.purpose or f"{self.kind} terminal {self.id}",
            "created_at_ms": self.created_at_ms,
            "cursor": self.cursor,
            "unread": self.unread,
            "active_run_id": self.active_run_id,
            "program": self.program,
            "environment": copy.deepcopy(self.environment),
            "tools_executed": list(self.tools_executed),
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
                    "deny_bash": parse_bash_patterns(
                        raw.get("deny_bash", []), f"tool {tool_name!r}"
                    ),
                }
            )
        if not declared:
            raise ValueError("package declares no tools")
        gitignore = parse_gitignore_paths(package.get("gitignore", []), "package")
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
            "gitignore": gitignore,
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


_DISCOVERY_CACHE: dict[
    tuple[str, tuple[str, ...]],
    tuple[tuple[tuple[str, int, int, str], ...], list[dict[str, object]]],
] = {}


def _discover_packages(  # noqa: PLR0915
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
    cache_key = (str(workspace_root.resolve()), tuple(str(root) for root in roots))
    manifest_signatures: list[tuple[str, int, int, str]] = []
    for root in roots:
        try:
            entries = sorted(root.iterdir(), key=lambda entry: entry.name)
        except OSError:
            continue
        for entry in entries:
            manifest = entry / "tool.toml"
            if not manifest.is_file():
                continue
            try:
                stat = manifest.stat()
                digest = hashlib.sha256(manifest.read_bytes()).hexdigest()
            except OSError:
                continue
            manifest_signatures.append(
                (str(manifest), stat.st_size, stat.st_mtime_ns, digest)
            )
    signature = tuple(manifest_signatures)
    cached = _DISCOVERY_CACHE.get(cache_key)
    if cached is not None and cached[0] == signature:
        return copy.deepcopy(cached[1])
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
    _DISCOVERY_CACHE[cache_key] = (signature, copy.deepcopy(packages))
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

    def __init__(  # noqa: PLR0915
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
        random_seed: int | None = None,
        fixed_time_ms: int | None = None,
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
        if random_seed is not None and (
            isinstance(random_seed, bool) or not isinstance(random_seed, int)
        ):
            raise ValueError("random_seed must be an integer or None")
        if fixed_time_ms is not None and (
            isinstance(fixed_time_ms, bool)
            or not isinstance(fixed_time_ms, int)
            or fixed_time_ms < 0
        ):
            raise ValueError("fixed_time_ms must be a non-negative integer or None")
        self._random_seed = random_seed
        self._fixed_time_ms = fixed_time_ms
        if clock is not None:
            self._clock = clock
        elif fixed_time_ms is not None:
            self._clock = lambda: fixed_time_ms
        else:
            self._clock = _now_ms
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
        self._packages_by_root: dict[str, dict[str, _PackageRuntime]] = {}
        self._fs_by_root: dict[str, WorkspaceFs] = {}
        self._authorize = authorize
        self._derived_state: dict[str, dict[str, object]] = {}
        self._chats: dict[str, _ChatState] = {}
        self._journal: list[JournalRecord] = []
        self._journal_seq = 0
        self._package_generation_cache: list[dict[str, object]] | None = None
        self._repl_tools_trusted: set[str] | None = None
        self._repl_tools_allowed: set[str] | None = None
        self._read_only_chats: set[str] = set()
        self._repl_tools_history: dict[str, ReplToolsSnapshot] = {}
        self._repl_tools_events: list[dict[str, object]] = []
        self._environment_trusted: set[str] | None = None
        self._environment_history: dict[str, EnvironmentSnapshot] = {}
        self._environment_events: list[dict[str, object]] = []
        self._environment_cache: dict[str, dict[str, object]] = {}
        self._environment_snapshot = self._stage_initial_environments()
        self._repl_tools_snapshot = self._stage_initial_repl_tools()
        self._sync_repl_tool_gitignore()
        self._packages = self._repl_tools_snapshot.packages
        self._packages_by_root = {
            str(self.workspace_root.resolve()): self._repl_tools_snapshot.packages
        }
        self._generation = self._compute_generation()
        self._workspace_snapshots: dict[str, dict[str, bytes]] = {}
        self._chat_initial_snapshots: dict[str, str] = {}
        self._replay_reports: dict[str, dict[str, object]] = {}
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
        self._delta_seq: dict[str, int] = {}
        self._journal_dict_cache: dict[int, dict[str, object]] = {}
        self._compacting: dict[str, bool] = {}
        self._state_file = (
            self.state_dir / "terminal-registry.json"
            if self.state_dir is not None
            else None
        )
        self._artifacts_dir = (
            self.state_dir / "artifacts" if self.state_dir is not None else None
        )
        self._snapshots_dir = (
            self.state_dir / "snapshots" if self.state_dir is not None else None
        )
        self._loading = True
        self._lock = threading.RLock()
        self._condition = threading.Condition(self._lock)
        self.fs = WorkspaceFs(self.workspace_root, authorize=authorize)
        self._fs_by_root[str(self.workspace_root)] = self.fs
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
            "environment": copy.deepcopy(session.environment),
            "tools_executed": list(session.tools_executed),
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
            environment=cast(
                "dict[str, object] | None",
                data.get("environment")
                if isinstance(data.get("environment"), dict)
                else None,
            ),
            tools_executed=[
                str(item)
                for item in cast("list[object]", data.get("tools_executed", []))
                if isinstance(item, str) and _CANONICAL_TOOL_PATTERN.fullmatch(item)
            ][:MAX_TOOLS_EXECUTED]
            if isinstance(data.get("tools_executed"), list)
            else [],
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
            raw_records = [
                cast("dict[str, object]", item)
                for item in journal
                if isinstance(item, dict)
            ]
            try:
                validate_journal_records(raw_records)
                self._journal = [JournalRecord.from_dict(item) for item in raw_records]
            except JournalSchemaError as error:
                raise AutomataToolError(
                    "journal.invalid_schema",
                    f"terminal journal failed validation: {error}",
                ) from error
            if self._journal:
                self._journal_seq = max(self._journal_seq, self._journal[-1].seq)
            for record in self._journal:
                if (
                    record.workspace_snapshot
                    and record.chat_session_id not in self._chat_initial_snapshots
                ):
                    self._chat_initial_snapshots[record.chat_session_id] = (
                        record.workspace_snapshot
                    )
        chats = data.get("chats", {})
        restart_interrupted: list[TerminalSession] = []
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
                            raw_state = str(raw_terminal.get("state", "idle"))
                            session = self._session_from_dict(
                                str(chat_id), raw_terminal
                            )
                            chat.terminals[session.id] = session
                            if raw_state != "interrupted":
                                restart_interrupted.append(session)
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
        delta_seq = data.get("delta_seq", {})
        if isinstance(delta_seq, dict):
            self._delta_seq = {
                str(key): _as_int(value) for key, value in delta_seq.items()
            }
        for chat_id, chat_deltas in self._deltas.items():
            max_seq = max(
                (_as_int(item.get("seq")) for item in chat_deltas),
                default=0,
            )
            self._delta_seq[chat_id] = max(self._delta_seq.get(chat_id, 0), max_seq)
        compacting = data.get("compacting", {})
        if isinstance(compacting, dict):
            self._compacting = {
                str(key): bool(value) for key, value in compacting.items()
            }
        for session in restart_interrupted:
            self._publish_notifications(session, None, "interrupted")
        self._recover_pending_journal()
        self._loading = False
        self._persist()

    def _cached_journal_dict(self, record: JournalRecord) -> dict[str, object]:
        key = id(record)
        cached = self._journal_dict_cache.get(key)
        if cached is None:
            cached = record.to_dict()
            self._journal_dict_cache[key] = cached
        return cached

    def _persist(self) -> None:
        if self._state_file is None or self.state_dir is None or self._loading:
            return
        with self._lock:
            state: dict[str, object] = {
                "schema": STORE_SCHEMA,
                "journal_seq": self._journal_seq,
                "notification_seq": self._notification_seq,
                "journal": [
                    self._cached_journal_dict(record) for record in self._journal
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
                "delta_seq": self._delta_seq,
                "compacting": self._compacting,
            }
            payload = json.dumps(state, sort_keys=True, separators=(",", ":"))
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
            seen_packages: set[int] = set()
            for packages in self._packages_by_root.values():
                for package in packages.values():
                    if id(package) in seen_packages:
                        continue
                    seen_packages.add(id(package))
                    for tool in package.tools.values():
                        worker = getattr(tool, "_worker", None)
                        if worker is not None:
                            with contextlib.suppress(Exception):
                                worker._close()  # noqa: SLF001
            if self._packages is not None and id(self._packages) not in {
                id(item) for item in self._packages_by_root.values()
            }:
                for package in self._packages.values():
                    for tool in package.tools.values():
                        worker = getattr(tool, "_worker", None)
                        if worker is not None:
                            with contextlib.suppress(Exception):
                                worker._close()  # noqa: SLF001
            for snapshot in [
                self._repl_tools_snapshot,
                *self._repl_tools_history.values(),
            ]:
                for package in snapshot.packages.values():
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

    def _build_packages(
        self,
        descriptors: list[dict[str, object]],
        root: Path,
        *,
        namespace_filter: str | None = None,
    ) -> dict[str, _PackageRuntime]:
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
            if namespace_filter is not None and namespace != namespace_filter:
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
                        root if cleaned in ("", ".") else (root / cleaned).resolve()
                    )
                roots.append({"path": str(resolved), "write": access == "write"})
            if not roots and self.session_dir is not None:
                roots.append({"path": str(self.session_dir), "write": False})
            env: dict[str, str] = {"AUTOMATA_WORKSPACE_ROOT": str(root)}
            if self.session_dir is not None:
                env["AUTOMATA_SESSION_DIR"] = str(self.session_dir)
            worker = _PackageWorker(
                str(package_dir.resolve()),
                cwd=str(root),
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
        return packages

    def _stage_initial_environments(self) -> EnvironmentSnapshot:
        path = self.workspace_root / ".automata" / "environments.toml"
        if not path.is_file():
            return environment_snapshot_for(1, {})
        try:
            text = path.read_text(encoding="utf-8")
        except OSError as error:
            snapshot = environment_snapshot_for(1, {})
            snapshot.diagnostics = [
                {
                    "component": "environments",
                    "file": ".automata/environments.toml",
                    "profile": "",
                    "message": str(error),
                }
            ]
            return snapshot
        profiles, diagnostics = parse_profiles(self.workspace_root, text, None)
        snapshot = environment_snapshot_for(1, profiles)
        snapshot.diagnostics = diagnostics
        return snapshot

    def _current_environments(self) -> EnvironmentSnapshot:
        return self._environment_snapshot

    def environments_info(self) -> dict[str, object]:
        """Return the active environment profile snapshot and diagnostics."""
        snapshot = self._current_environments()
        return {
            "generation": snapshot.generation,
            "id": snapshot.id,
            "hash": snapshot.hash,
            "profiles": {
                name: {
                    "description": profile.description,
                    "hash": profile.hash,
                    "shell": profile.shell,
                    "packages": list(profile.packages),
                    "parameters": list(profile.parameters),
                    "env_keys": sorted(profile.env),
                    "setup_timeout_ms": profile.timeout_ms,
                }
                for name, profile in sorted(snapshot.profiles.items())
            },
            "diagnostics": copy.deepcopy(snapshot.diagnostics),
        }

    def environment_events(self) -> list[dict[str, object]]:
        """Return environment reload events in order."""
        return copy.deepcopy(self._environment_events)

    def set_environment_trusted(self, names: Iterable[str] | None) -> None:
        """Set trusted profile names whose workspace shell files may run."""
        self._environment_trusted = None if names is None else set(names)

    def reload_environments(self, generation: int | None = None) -> dict[str, object]:
        """Stage and commit classic environment profile definitions."""
        with self._lock:
            previous = self._current_environments()
            next_generation = (
                generation if generation is not None else previous.generation + 1
            )
            path = self.workspace_root / ".automata" / "environments.toml"
            if path.is_file():
                try:
                    text = path.read_text(encoding="utf-8")
                    profiles, diagnostics = parse_profiles(
                        self.workspace_root, text, self._environment_trusted
                    )
                except OSError as error:
                    profiles, diagnostics = (
                        {},
                        [
                            {
                                "component": "environments",
                                "file": ".automata/environments.toml",
                                "profile": "",
                                "message": str(error),
                            }
                        ],
                    )
            else:
                profiles, diagnostics = {}, []
            if diagnostics:
                event: dict[str, object] = {
                    "event": "environments.changed",
                    "generation": previous.generation,
                    "kept_generation": previous.generation,
                    "attempted_generation": next_generation,
                    "id": previous.id,
                    "hash": previous.hash,
                    "rejected": True,
                    "diagnostics": copy.deepcopy(diagnostics),
                    "file": diagnostics[0].get("file", ""),
                    "profile": diagnostics[0].get("profile", ""),
                    "message": diagnostics[0].get("message", ""),
                }
                self._environment_events.append(event)
                return {
                    "generation": previous.generation,
                    "attempted_generation": next_generation,
                    "id": previous.id,
                    "hash": previous.hash,
                    "profiles": sorted(previous.profiles),
                    "diagnostics": diagnostics,
                    "rejected": True,
                }
            snapshot = environment_snapshot_for(next_generation, profiles)
            if snapshot.hash == previous.hash:
                return {
                    "generation": previous.generation,
                    "id": previous.id,
                    "hash": previous.hash,
                    "profiles": sorted(previous.profiles),
                    "diagnostics": [],
                    "rejected": False,
                    "unchanged": True,
                }
            self._environment_history[previous.id] = previous
            self._environment_snapshot = snapshot
            self._generation = self._compute_generation()
            event: dict[str, object] = {
                "event": "environments.changed",
                "generation": snapshot.generation,
                "kept_generation": snapshot.generation,
                "id": snapshot.id,
                "hash": snapshot.hash,
                "rejected": False,
                "profiles": sorted(snapshot.profiles),
                "diagnostics": [],
            }
            self._environment_events.append(event)
            return {
                "generation": snapshot.generation,
                "id": snapshot.id,
                "hash": snapshot.hash,
                "profiles": sorted(snapshot.profiles),
                "diagnostics": [],
                "rejected": False,
            }

    def _environment_argument(
        self, value: object
    ) -> tuple[str, dict[str, object]] | None:
        if value is None:
            return None
        if isinstance(value, str):
            if not value:
                raise AutomataToolError(
                    "environment.invalid_argument", "environment profile name is empty"
                )
            return value, {}
        if not isinstance(value, dict):
            raise AutomataToolError(
                "environment.invalid_argument",
                "environment must be a profile name or {profile, parameters}",
            )
        raw = cast("dict[str, object]", value)
        forbidden = sorted(set(raw) & {"setup", "bash", "command", "script", "flake"})
        if forbidden:
            raise AutomataToolError(
                "environment.invalid_argument",
                f"free-form setup/bash is refused; use a named profile (got {forbidden})",
            )
        unknown = sorted(set(raw) - {"profile", "parameters"})
        if unknown:
            raise AutomataToolError(
                "environment.invalid_argument",
                f"unknown environment keys: {unknown}",
            )
        profile = raw.get("profile")
        if not isinstance(profile, str) or not profile:
            raise AutomataToolError(
                "environment.invalid_argument", "environment.profile must be a name"
            )
        parameters = raw.get("parameters", {})
        if not isinstance(parameters, dict):
            raise AutomataToolError(
                "environment.invalid_argument",
                "environment.parameters must be an object",
            )
        return profile, cast("dict[str, object]", parameters)

    def _prepare_environment_internal(
        self,
        name: str,
        parameters: dict[str, object] | None = None,
        *,
        use_cache: bool = True,
    ) -> tuple[dict[str, object], dict[str, str]]:
        snapshot = self._current_environments()
        profile = snapshot.profiles.get(name)
        if profile is None:
            raise AutomataToolError(
                "environment.unknown_profile",
                f"unknown environment profile {name!r}",
                catalog=tuple(sorted(snapshot.profiles)),
            )
        try:
            profile_env, secret_values = resolve_parameters(profile, parameters)
        except EnvironmentProfileError as error:
            raise AutomataToolError(error.code, error.message) from error
        for secret in secret_values.values():
            self.redactor.add_secret(secret)
        spec_hash = sha256_json(
            {"profile": profile.hash, "parameters": parameters or {}}
        )
        cached = self._environment_cache.get(spec_hash)
        if cached is not None and use_cache:
            metadata = cast("dict[str, object]", copy.deepcopy(cached["metadata"]))
            metadata["generation"] = snapshot.generation
            metadata["cached"] = True
            env = cast("dict[str, str]", cached["env"])
            return metadata, dict(env)
        setup_parent = (
            self.state_dir or (self.workspace_root / ".automata" / "state")
        ) / "environments"
        try:
            result = run_classic_setup(
                profile,
                profile_env,
                workspace_root=self.workspace_root,
                setup_parent=setup_parent,
            )
        except EnvironmentProfileError as error:
            raise AutomataToolError(error.code, error.message) from error
        for secret in result.secret_values:
            self.redactor.add_secret(secret)
        redacted_env = cast("dict[str, str]", self.redactor.redact(result.env).value)
        env_hash = sha256_json({"keys": sorted(result.env), "env": redacted_env})
        setup_output = str(self.redactor.redact_text(result.output)[0])
        metadata: dict[str, object] = {
            "profile": profile.name,
            "hash": profile.hash,
            "spec_hash": spec_hash,
            "generation": snapshot.generation,
            "interpreter": result.interpreter,
            "store_mounts": list(result.store_mounts),
            "env_hash": env_hash,
            "env_keys": sorted(result.env),
            "setup_output": setup_output,
            "cached": False,
        }
        self._environment_cache[spec_hash] = {
            "metadata": copy.deepcopy(metadata),
            "env": dict(result.env),
        }
        return metadata, dict(result.env)

    def prepare_environment(
        self,
        name: str,
        parameters: dict[str, object] | None = None,
        *,
        use_cache: bool = True,
    ) -> dict[str, object]:
        """Prepare or fetch a cached classic Nix environment profile."""
        metadata, _env = self._prepare_environment_internal(
            name, parameters, use_cache=use_cache
        )
        return metadata

    def _prepare_environment_argument(
        self, value: object
    ) -> tuple[dict[str, object], dict[str, str]] | None:
        parsed = self._environment_argument(value)
        if parsed is None:
            return None
        name, parameters = parsed
        return self._prepare_environment_internal(name, parameters)

    def _call_environment(self, arguments: dict[str, object]) -> dict[str, object]:
        profile = arguments.get("profile")
        if not isinstance(profile, str) or not profile:
            raise AutomataToolError(
                "environment.invalid_argument", "profile must be a name"
            )
        parameters = arguments.get("parameters")
        if parameters is not None and not isinstance(parameters, dict):
            raise AutomataToolError(
                "environment.invalid_argument", "parameters must be an object"
            )
        return self.prepare_environment(
            profile,
            cast("dict[str, object] | None", parameters),
        )

    def _stage_initial_repl_tools(self) -> ReplToolsSnapshot:
        if self._package_descriptors is not None:
            descriptors = self._package_descriptors
            diagnostics: list[dict[str, object]] = []
        else:
            descriptors, diagnostics = discover_packages_strict(
                self.workspace_root, self.bundled_tools
            )
        return stage_snapshot(
            descriptors,
            workspace_root=self.workspace_root,
            session_dir=self.session_dir,
            generation=1,
            previous=None,
            strict=False,
            trusted=None,
            discovery_diagnostics=diagnostics,
        )

    def _current_repl_tools(self) -> ReplToolsSnapshot:
        return self._repl_tools_snapshot

    def _repl_tools_provider(
        self,
    ) -> tuple[dict[str, ToolSpec], dict[str, str]]:
        snapshot = self._current_repl_tools()
        return (
            {canonical: meta.spec for canonical, meta in snapshot.tools.items()},
            dict(snapshot.removed),
        )

    def repl_tools_generation(self) -> int:
        """Return the active REPL-Tools generation number."""
        return self._current_repl_tools().generation

    def repl_tools_info(self) -> dict[str, object]:
        """Return the current generation's catalog, prompt, stubs and diagnostics."""
        snapshot = self._current_repl_tools()
        return {
            "generation": snapshot.generation,
            "id": snapshot.id,
            "hash": snapshot.hash,
            "tools": {
                canonical: {
                    "namespace": meta.namespace,
                    "name": meta.name,
                    "description": meta.description,
                    "signature": meta.signature,
                    "content_hash": meta.content_hash,
                    "generation": meta.generation,
                }
                for canonical, meta in sorted(snapshot.tools.items())
            },
            "removed": dict(snapshot.removed),
            "diagnostics": copy.deepcopy(snapshot.diagnostics),
            "prompt": snapshot.prompt,
            "stubs": copy.deepcopy(snapshot.stubs),
        }

    def repl_tools_prompt(self) -> str:
        """Return the active generation's prompt text."""
        return self._current_repl_tools().prompt

    def repl_tools_stubs(self) -> dict[str, str]:
        """Return generated stub text per active module."""
        return copy.deepcopy(self._current_repl_tools().stubs)

    def repl_tools_diagnostics(self) -> list[dict[str, object]]:
        """Return diagnostics from the active generation."""
        return copy.deepcopy(self._current_repl_tools().diagnostics)

    def repl_tools_events(self) -> list[dict[str, object]]:
        """Return reload/rejection events in order."""
        return copy.deepcopy(self._repl_tools_events)

    def set_repl_tools_trusted(self, names: Iterable[str] | None) -> None:
        """Set the trusted package namespaces checked on the next reload."""
        self._repl_tools_trusted = None if names is None else set(names)

    def _sync_repl_tool_gitignore(self) -> None:
        roots = {self.workspace_root, *self._workspaces.values()}
        for root in sorted(roots):
            sync_repl_tool_gitignore(root, self.bundled_tools)

    def _repl_tool_bash_refusal(self, argv: object) -> str | None:
        snapshot = self._current_repl_tools()
        allowed = self._repl_tools_allowed
        active = {
            canonical
            for canonical in snapshot.tools
            if allowed is None or canonical in allowed
        }
        return replacement_refusal(
            argv, bash_replacements(snapshot.descriptors, active)
        )

    def set_repl_tools_allowed(self, canonicals: Iterable[str] | None) -> None:
        """Set the allowed canonical tool set checked on the next call."""
        self._repl_tools_allowed = None if canonicals is None else set(canonicals)

    def set_read_only_chat(
        self, chat_session_id: str, *, read_only: bool = True
    ) -> None:
        """Mark one chat as observer/read-only for current-generation ACL checks."""
        if read_only:
            self._read_only_chats.add(chat_session_id)
        else:
            self._read_only_chats.discard(chat_session_id)

    def reload_repl_tools(self, generation: int | None = None) -> dict[str, object]:
        """Stage and atomically commit a new REPL-Tools generation.

        Any manifest, syntax, import, contract or trust failure rejects the
        whole stage and keeps the previous snapshot callable.
        """
        with self._lock:
            previous = self._current_repl_tools()
            next_generation = (
                generation if generation is not None else previous.generation + 1
            )
            if self._package_descriptors is not None:
                descriptors = self._package_descriptors
                discovery: list[dict[str, object]] = []
            else:
                descriptors, discovery = discover_packages_strict(
                    self.workspace_root, self.bundled_tools
                )
            try:
                snapshot = stage_snapshot(
                    descriptors,
                    workspace_root=self.workspace_root,
                    session_dir=self.session_dir,
                    generation=next_generation,
                    previous=previous,
                    strict=True,
                    trusted=self._repl_tools_trusted,
                    discovery_diagnostics=discovery,
                )
            except ReplToolsStageError as error:
                diagnostics = copy.deepcopy(error.diagnostics)
                event: dict[str, object] = {
                    "event": "repl_tools.reloaded",
                    "generation": next_generation,
                    "kept_generation": previous.generation,
                    "id": previous.id,
                    "hash": previous.hash,
                    "reloaded": [],
                    "removed": [],
                    "diagnostics": diagnostics,
                    "rejected": True,
                    "component": "repl_tools",
                    "file": diagnostics[0].get("file", "") if diagnostics else "",
                    "tool": diagnostics[0].get("tool", "") if diagnostics else "",
                    "message": diagnostics[0].get("message", "") if diagnostics else "",
                }
                self._repl_tools_events.append(event)
                return {
                    "generation": previous.generation,
                    "attempted_generation": next_generation,
                    "id": previous.id,
                    "hash": previous.hash,
                    "reloaded": [],
                    "removed": [],
                    "diagnostics": diagnostics,
                    "rejected": True,
                }
            if snapshot.hash == previous.hash:
                return {
                    "generation": previous.generation,
                    "id": previous.id,
                    "hash": previous.hash,
                    "reloaded": [],
                    "removed": [],
                    "diagnostics": copy.deepcopy(snapshot.diagnostics),
                    "rejected": False,
                    "unchanged": True,
                    "prompt": previous.prompt,
                    "stubs": copy.deepcopy(previous.stubs),
                }
            self._repl_tools_history[previous.id] = previous
            self._repl_tools_snapshot = snapshot
            self._packages = snapshot.packages
            self._packages_by_root[str(self.workspace_root.resolve())] = (
                snapshot.packages
            )
            self._sync_repl_tool_gitignore()
            self._package_generation_cache = None
            self._generation = self._compute_generation()
            if len(self._repl_tools_history) > 8:
                oldest_id = next(iter(self._repl_tools_history))
                if oldest_id != snapshot.id:
                    self._repl_tools_history.pop(oldest_id, None)
            reloaded = sorted(
                set(snapshot.tools) - set(previous.tools)
                | {
                    canonical
                    for canonical, meta in snapshot.tools.items()
                    if canonical in previous.tools
                    and previous.tools[canonical].content_hash != meta.content_hash
                }
            )
            removed = sorted(snapshot.removed)
            event: dict[str, object] = {
                "event": "repl_tools.reloaded",
                "generation": snapshot.generation,
                "kept_generation": snapshot.generation,
                "id": snapshot.id,
                "hash": snapshot.hash,
                "reloaded": reloaded,
                "removed": removed,
                "diagnostics": copy.deepcopy(snapshot.diagnostics),
                "rejected": False,
            }
            self._repl_tools_events.append(event)
            return {
                "generation": snapshot.generation,
                "id": snapshot.id,
                "hash": snapshot.hash,
                "reloaded": reloaded,
                "removed": removed,
                "diagnostics": copy.deepcopy(snapshot.diagnostics),
                "rejected": False,
                "prompt": snapshot.prompt,
                "stubs": copy.deepcopy(snapshot.stubs),
            }

    def _packages_or_load(
        self,
        workspace_root: Path | None = None,
        namespace: str | None = None,
    ) -> dict[str, _PackageRuntime]:
        root = (workspace_root or self.workspace_root).resolve()
        if root == self.workspace_root.resolve():
            snapshot = self._current_repl_tools()
            if namespace is None:
                return snapshot.packages
            return (
                {namespace: snapshot.packages[namespace]}
                if namespace in snapshot.packages
                else {}
            )
        cache_key = str(root)
        cached = self._packages_by_root.get(cache_key)
        if cached is not None and namespace is not None and namespace in cached:
            return cached
        if (
            workspace_root is None
            and self._packages is not None
            and (namespace is None or namespace in self._packages)
        ):
            self._packages_by_root[cache_key] = self._packages
            return self._packages
        descriptors = self._package_descriptors
        if descriptors is None:
            descriptors = _discover_packages(root, self.bundled_tools)
        if namespace is not None:
            packages = self._build_packages(
                descriptors, root, namespace_filter=namespace
            )
            if cached is not None:
                cached.update(packages)
                return cached
            self._packages_by_root[cache_key] = packages
            return packages
        packages = self._build_packages(descriptors, root)
        self._packages_by_root[cache_key] = packages
        if root == self.workspace_root:
            self._packages = packages
        return packages

    # ------------------------------------------------------------- journal

    def _record_delta(
        self, chat_session_id: str, kind: str, terminal: dict[str, object]
    ) -> None:
        deltas = self._deltas.setdefault(chat_session_id, [])
        next_seq = self._delta_seq.get(chat_session_id, 0) + 1
        self._delta_seq[chat_session_id] = next_seq
        delta: dict[str, object] = {
            "schema": "automata.terminal-delta.v1",
            "seq": next_seq,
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

    @staticmethod
    def _package_content_hash(directory: object) -> str:
        if not isinstance(directory, str) or not directory:
            return sha256_json({"missing": directory})
        root = Path(directory)
        if not root.is_dir():
            return sha256_json({"missing": directory})
        digest = hashlib.sha256()
        try:
            paths = sorted(root.rglob("*"))
        except OSError:
            return sha256_json({"unreadable": directory})
        for path in paths:
            if not path.is_file():
                continue
            relative = path.relative_to(root).as_posix()
            if relative.startswith("__pycache__/") or relative.endswith(".pyc"):
                continue
            try:
                data = path.read_bytes()
            except OSError:
                continue
            digest.update(relative.encode("utf-8"))
            digest.update(b"\0")
            digest.update(data)
            digest.update(b"\0")
        return digest.hexdigest()

    def _package_generation_payload(self) -> list[dict[str, object]]:
        if self._package_generation_cache is not None:
            return copy.deepcopy(self._package_generation_cache)
        snapshot = self._repl_tools_snapshot
        descriptors = (
            self._package_descriptors
            if self._package_descriptors is not None
            else snapshot.descriptors
        )
        entries: list[dict[str, object]] = []
        for package in descriptors:
            namespace = str(package.get("namespace", ""))
            raw_tools = package.get("tools", [])
            names: list[str] = []
            if isinstance(raw_tools, list):
                for item in raw_tools:
                    if isinstance(item, dict) and isinstance(item.get("name"), str):
                        names.append(str(item["name"]))
            entries.append(
                {
                    "namespace": namespace,
                    "tools": sorted(names),
                    "content_hash": self._package_content_hash(
                        package.get("directory")
                    ),
                }
            )
        entries.sort(key=lambda item: (str(item["namespace"]), str(item["tools"])))
        self._package_generation_cache = entries
        return copy.deepcopy(entries)

    def _compute_generation(self) -> str:
        snapshot = getattr(self, "_repl_tools_snapshot", None)
        payload = {
            "tools": sorted(TOOLS_BY_CANONICAL),
            "packages": self._package_generation_payload(),
            "repl_tools": (
                {
                    "generation": snapshot.generation,
                    "id": snapshot.id,
                    "hash": snapshot.hash,
                }
                if snapshot is not None
                else {}
            ),
            "environments": (
                {
                    "generation": self._environment_snapshot.generation,
                    "id": self._environment_snapshot.id,
                    "hash": self._environment_snapshot.hash,
                }
                if hasattr(self, "_environment_snapshot")
                else {}
            ),
            "python": sys.version.split()[0],
        }
        return "gen-" + sha256_json(payload)[:16]

    def _workspace_file_hashes(
        self, root: Path, names: tuple[str, ...]
    ) -> dict[str, str]:
        hashes: dict[str, str] = {}
        for name in names:
            path = root / ".automata" / name
            if not path.is_file():
                continue
            try:
                hashes[name] = hashlib.sha256(path.read_bytes()).hexdigest()
            except OSError:
                continue
        return hashes

    def _generation_components(self) -> dict[str, dict[str, str]]:
        root = self.workspace_root.resolve()
        config_hash = sha256_json(
            self._workspace_file_hashes(
                root, ("config.toml", "workspace.toml", "permissions.toml")
            )
        )
        provider_hash = sha256_json(
            {
                "files": self._workspace_file_hashes(
                    root,
                    ("providers.toml", "provider.toml", "models.toml"),
                ),
                "env": sorted(
                    f"{key}={value}"
                    for key, value in os.environ.items()
                    if key.startswith(("AUTOMATA_PROVIDER", "AUTOMATA_MODEL"))
                ),
            }
        )
        snapshot = self._current_repl_tools()
        plugin_hash = sha256_json(self._package_generation_payload())
        env_snapshot = getattr(self, "_environment_snapshot", None)
        if env_snapshot is not None and env_snapshot.profiles:
            env_hash = sha256_json(
                {
                    "env": self._env_digest(),
                    "profiles": {
                        "generation": env_snapshot.generation,
                        "id": env_snapshot.id,
                        "hash": env_snapshot.hash,
                    },
                }
            )
        else:
            env_hash = self._env_digest()
        return {
            "config": {"id": f"config-{config_hash[:12]}", "hash": config_hash},
            "provider": {"id": f"provider-{provider_hash[:12]}", "hash": provider_hash},
            "plugin": {"id": f"plugin-{plugin_hash[:12]}", "hash": plugin_hash},
            "tool": {"id": snapshot.id, "hash": snapshot.hash},
            "environment": {"id": f"environment-{env_hash[:12]}", "hash": env_hash},
        }

    def _runtime_controls(self) -> dict[str, int | None]:
        return {
            "random_seed": self._random_seed,
            "fixed_time_ms": self._fixed_time_ms,
        }

    def _env_digest(self) -> str:
        env = sorted(f"{key}={value}" for key, value in os.environ.items())
        return sha256_json({"env": env})

    def _image_digest(self) -> str:
        return sha256_json(
            {
                "implementation": platform.python_implementation(),
                "version": platform.python_version(),
                "platform": sys.platform,
            }
        )

    def _terminal_digest(self, terminal_id: str, kind: str = "python") -> str:
        return sha256_json({"id": terminal_id, "kind": kind})

    def _workspace_snapshot_id_for(self, manifest: dict[str, object]) -> str:
        digest = sha256_json(manifest)
        return f"ws-{digest[:16]}"

    def _snapshot_workspace(self, workspace_root: Path | None = None) -> str:  # noqa: PLR0915
        """Store a redacted workspace snapshot and return its reference id."""
        root = (workspace_root or self.workspace_root).resolve()
        files: list[dict[str, object]] = []
        contents: dict[str, bytes] = {}
        skip_roots: list[Path] = []
        if self.state_dir is not None:
            with contextlib.suppress(OSError):
                skip_roots.append(self.state_dir.resolve())
        max_files = 10_000
        max_bytes = 64 * 1024 * 1024
        total = 0
        for path in sorted(root.rglob("*")):
            if len(files) >= max_files:
                break
            try:
                resolved = path.resolve()
            except OSError:
                continue
            if any(resolved == skip or skip in resolved.parents for skip in skip_roots):
                continue
            if path.is_symlink() or not path.is_file():
                continue
            relative = path.relative_to(root).as_posix()
            if relative.startswith(".git/") or relative == ".git":
                continue
            try:
                raw = path.read_bytes()
            except OSError:
                continue
            if total + len(raw) > max_bytes:
                continue
            total += len(raw)
            redacted, changed = self.redactor.redact_bytes(raw)
            digest = hashlib.sha256(redacted).hexdigest()
            files.append(
                {
                    "path": relative,
                    "sha256": digest,
                    "bytes": len(redacted),
                    "redacted": changed,
                }
            )
            contents[relative] = redacted
        manifest: dict[str, object] = {
            "schema": "automata.workspace-snapshot.v1",
            "files": files,
        }
        snapshot_id = self._workspace_snapshot_id_for(manifest)
        with self._lock:
            self._workspace_snapshots[snapshot_id] = contents
        if self._snapshots_dir is not None:
            directory = self._snapshots_dir / snapshot_id
            directory.mkdir(mode=0o700, parents=True, exist_ok=True)
            with contextlib.suppress(OSError):
                directory.chmod(0o700)
            manifest_path = directory / "manifest.json"
            if not manifest_path.exists():
                manifest_path.write_text(
                    json.dumps(manifest, sort_keys=True, separators=(",", ":")),
                    encoding="utf-8",
                )
                with contextlib.suppress(OSError):
                    manifest_path.chmod(0o600)
            files_dir = directory / "files"
            for relative, data in contents.items():
                target = files_dir / relative
                target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                if not target.exists():
                    target.write_bytes(data)
                    with contextlib.suppress(OSError):
                        target.chmod(0o600)
        return snapshot_id

    def _workspace_snapshot_for_chat(self, chat_session_id: str) -> str:
        with self._lock:
            existing = self._chat_initial_snapshots.get(chat_session_id)
        if existing is not None:
            return existing
        snapshot_id = self._snapshot_workspace(self._workspace_for(chat_session_id))
        with self._lock:
            self._chat_initial_snapshots.setdefault(chat_session_id, snapshot_id)
            return self._chat_initial_snapshots[chat_session_id]

    def _snapshot_contents(self, snapshot_id: str) -> dict[str, bytes] | None:
        with self._lock:
            cached = self._workspace_snapshots.get(snapshot_id)
        if cached is not None:
            return dict(cached)
        if self._snapshots_dir is None:
            return None
        directory = self._snapshots_dir / snapshot_id
        manifest_path = directory / "manifest.json"
        if not manifest_path.is_file():
            return None
        try:
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        except OSError, json.JSONDecodeError:
            return None
        if not isinstance(manifest, dict):
            return None
        files = manifest.get("files")
        if not isinstance(files, list):
            return None
        contents: dict[str, bytes] = {}
        for item in files:
            if not isinstance(item, dict):
                continue
            relative = item.get("path")
            if not isinstance(relative, str) or not relative:
                continue
            path = directory / "files" / relative
            try:
                contents[relative] = path.read_bytes()
            except OSError:
                return None
        with self._lock:
            self._workspace_snapshots[snapshot_id] = contents
        return dict(contents)

    def _restore_workspace_snapshot(self, snapshot_id: str, target: Path) -> bool:
        contents = self._snapshot_contents(snapshot_id)
        if contents is None:
            return False
        target.mkdir(mode=0o700, parents=True, exist_ok=True)
        for relative, data in sorted(contents.items()):
            path = target / relative
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            path.write_bytes(data)
        return True

    def _journal_append_record(self, record: JournalRecord) -> JournalRecord:
        with self._lock:
            self._journal.append(record)
        self._persist()
        return record

    def _extract_artifacts(
        self, canonical: str, result: object
    ) -> list[dict[str, object]]:
        artifacts: list[dict[str, object]] = []
        if not isinstance(result, dict):
            return artifacts
        result_dict = cast("dict[str, object]", result)
        raw = result_dict.get("artifacts")
        if isinstance(raw, list):
            for item in raw:
                if not isinstance(item, dict):
                    continue
                entry = cast("dict[str, object]", item)
                digest = entry.get("sha256")
                size = entry.get("bytes")
                name = entry.get("name")
                if (
                    isinstance(digest, str)
                    and re.fullmatch(r"[0-9a-f]{64}", digest)
                    and isinstance(size, int)
                    and not isinstance(size, bool)
                    and size >= 0
                    and isinstance(name, str)
                    and name
                ):
                    artifacts.append({"sha256": digest, "bytes": size, "name": name})
        if canonical in {"automata.fs.write", "automata.fs.edit"}:
            digest = result_dict.get("hash")
            size = result_dict.get("bytes")
            path = result_dict.get("path")
            if (
                isinstance(digest, str)
                and re.fullmatch(r"[0-9a-f]{64}", digest)
                and isinstance(size, int)
                and not isinstance(size, bool)
                and size >= 0
                and isinstance(path, str)
                and path
            ):
                artifacts.append({"sha256": digest, "bytes": size, "name": path})
        deduped: dict[tuple[str, str], dict[str, object]] = {}
        for item in artifacts:
            deduped[(str(item["sha256"]), str(item["name"]))] = item
        return [deduped[key] for key in sorted(deduped)]

    def _output_digest_for(self, canonical: str, result: object) -> str | None:
        if canonical not in {
            "automata.terminal.run",
            "automata.terminal.start",
        } or not isinstance(result, dict):
            return None
        data = cast("dict[str, object]", result)
        keys = (
            "stdout_text",
            "stderr_text",
            "last_expression",
            "exception",
            "state",
            "run_state",
            "exit_status",
        )
        selected = {key: data[key] for key in keys if key in data}
        return sha256_json(selected)

    def _record_tool_executed(
        self, chat_session_id: str, terminal_id: str, canonical: str
    ) -> None:
        """Record one successfully executed canonical REPL-Tool per terminal."""
        if not _CANONICAL_TOOL_PATTERN.fullmatch(canonical):
            return
        changed = False
        with self._lock:
            chat = self._chats.get(chat_session_id)
            if chat is None:
                return
            session = chat.terminals.get(terminal_id)
            if session is None:
                return
            if canonical not in session.tools_executed:
                if len(session.tools_executed) >= MAX_TOOLS_EXECUTED:
                    session.tools_executed.pop(0)
                session.tools_executed.append(canonical)
                changed = True
        if changed:
            self._persist()

    def _journal_begin(
        self,
        caller_chat: str,
        caller_terminal: str,
        canonical: str,
        args_redacted: dict[str, object],
        *,
        origin: str,
        json_tool: str | None = None,
        host_call_id: str | None = None,
        replay_mode: str = "none",
        fork_of_chat_session_id: str | None = None,
        layer: int | None = None,
        extra: dict[str, object] | None = None,
    ) -> JournalSpan:
        parent = _CURRENT_SPAN.get()
        if layer is None:
            if parent is not None:
                layer = 3
            elif canonical in {"automata.terminal.run", "automata.terminal.start"}:
                layer = 2
            else:
                layer = 1
        terminal_id = (
            caller_terminal if ID_PATTERN.fullmatch(caller_terminal) else "main"
        )
        args_digest = sha256_json(args_redacted)
        raw_secret_refs: tuple[str, ...] = ()
        if extra is not None:
            extra_refs = extra.get("secret_refs")
            if isinstance(extra_refs, list):
                raw_secret_refs = tuple(
                    str(item) for item in cast("list[object]", extra_refs)
                )
        redacted = bool(raw_secret_refs) or bool(
            self.redactor.secret_refs_in(args_redacted)
        )
        if extra is not None:
            redacted = redacted or bool(extra.get("redacted", False))
        policy_decision = "redact" if redacted else "allow"
        with self._lock:
            self._journal_seq += 1
            seq = self._journal_seq
            span_id = f"a{seq}"
            terminal_digest = str(
                (extra or {}).get("terminal_digest")
                or self._terminal_digest(terminal_id)
            )
            env_digest = str((extra or {}).get("env_digest") or self._env_digest())
            image_digest = str(
                (extra or {}).get("image_digest") or self._image_digest()
            )
            package_digest = str(
                (extra or {}).get("package_digest")
                or sha256_json(self._package_generation_payload())
            )
            workspace_snapshot = str(
                (extra or {}).get("workspace_snapshot")
                or (parent.workspace_snapshot if parent is not None else "")
            )
            generations = self._generation_components()
            if extra is not None and isinstance(extra.get("tool_generation"), int):
                generations["tool"] = {
                    "id": str(
                        extra.get("tool_id") or f"tool-{extra['tool_generation']}"
                    ),
                    "hash": str(extra.get("tool_hash") or ""),
                }
            if extra is not None and isinstance(extra.get("environment_hash"), str):
                env_hash_value = str(extra.get("environment_hash") or "")
                if env_hash_value:
                    generations["environment"] = {
                        "id": f"environment-{env_hash_value[:12]}",
                        "hash": env_hash_value,
                    }
            runtime_controls = self._runtime_controls()
            request_id = host_call_id or f"req-{caller_chat}-{seq}"
            record = JournalRecord(
                seq=seq,
                ts_ms=self._clock(),
                chat_session_id=caller_chat,
                terminal_id=terminal_id,
                canonical=canonical,
                outcome="pending",
                origin=origin,
                kind="intent",
                layer=layer,
                span_id=span_id,
                parent_seq=parent.seq if parent is not None else None,
                status="pending",
                args_redacted=args_redacted,
                args_digest=args_digest,
                result_digest=sha256_json(None),
                output_digest=None,
                generation=self._generation,
                replay_mode=replay_mode,
                fork_of_chat_session_id=fork_of_chat_session_id,
                diverged=False,
                json_tool=json_tool,
                host_call_id=host_call_id,
                request_id=request_id,
                policy_decision=policy_decision,
                result_redacted=None,
                error_redacted=None,
                detail="",
                redacted=redacted,
                terminal_digest=terminal_digest,
                env_digest=env_digest,
                image_digest=image_digest,
                package_digest=package_digest,
                workspace_snapshot=workspace_snapshot,
                generations=generations,
                runtime_controls=runtime_controls,
                secret_refs=raw_secret_refs,
                actor_chat_session_id=caller_chat,
            )
            self._journal.append(record)
        self._persist()
        return JournalSpan(
            seq=seq,
            span_id=span_id,
            chat_session_id=caller_chat,
            actor_chat_session_id=caller_chat,
            terminal_id=terminal_id,
            canonical=canonical,
            layer=layer,
            origin=origin,
            args_redacted=args_redacted,
            args_digest=args_digest,
            redacted=redacted,
            policy_decision=policy_decision,
            generation=self._generation,
            replay_mode=replay_mode,
            fork_of_chat_session_id=fork_of_chat_session_id,
            json_tool=json_tool,
            host_call_id=host_call_id,
            request_id=request_id,
            terminal_digest=terminal_digest,
            env_digest=env_digest,
            image_digest=image_digest,
            package_digest=package_digest,
            workspace_snapshot=workspace_snapshot,
            generations=generations,
            runtime_controls=runtime_controls,
            secret_refs=raw_secret_refs,
        )

    def _journal_finish(
        self,
        span: JournalSpan,
        status: str,
        result: object,
        *,
        detail: str = "",
        error: dict[str, object] | None = None,
        output_digest: str | None = None,
        extra: dict[str, object] | None = None,
    ) -> JournalRecord | None:
        with self._lock:
            if span.finished:
                return None
            span.finished = True
            raw_result_refs = self.redactor.secret_refs_in(result)
            result_redacted = self.redactor.redact(result).value
            result_digest = sha256_json(result_redacted)
            final_output = output_digest
            if final_output is None:
                final_output = self._output_digest_for(span.canonical, result_redacted)
            artifacts = self._extract_artifacts(span.canonical, result_redacted)
            refs = sorted(
                set(raw_result_refs)
                | set(self.redactor.secret_refs_in(result_redacted))
                | set(span.secret_refs)
                | set(self.redactor.secret_refs_in(span.args_redacted))
            )
            redacted_detail, detail_changed = self.redactor.redact_text(detail)
            policy = span.policy_decision
            if refs or self.redactor.redact(result_redacted).redacted:
                policy = "redact"
            if error is not None:
                code = str(error.get("code", ""))
                if code in {
                    "permission.denied",
                    "terminal.read_only",
                    "terminal.forbidden",
                    "automata.policy.shell_forbidden",
                }:
                    policy = "deny"
            run_id = span.run_id
            transcript: list[dict[str, object]] = []
            if isinstance(result_redacted, dict):
                raw_run_id = cast("dict[str, object]", result_redacted).get("run_id")
                if isinstance(raw_run_id, str):
                    run_id = raw_run_id
            if extra is not None:
                if isinstance(extra.get("run_id"), str):
                    run_id = str(extra["run_id"])
                raw_transcript = extra.get("transcript")
                if isinstance(raw_transcript, list):
                    transcript = [
                        copy.deepcopy(cast("dict[str, object]", item))
                        for item in raw_transcript
                        if isinstance(item, dict)
                    ]
            self._journal_seq += 1
            seq = self._journal_seq
            outcome_record = JournalRecord(
                seq=seq,
                ts_ms=self._clock(),
                chat_session_id=span.chat_session_id,
                terminal_id=span.terminal_id,
                canonical=span.canonical,
                outcome=status,
                origin=span.origin,
                detail=redacted_detail,
                arguments=canonical_json(span.args_redacted)[:1024],
                redacted=span.redacted or detail_changed or bool(refs),
                kind="outcome",
                layer=span.layer,
                span_id=span.span_id,
                parent_seq=span.seq,
                status=status,
                run_id=run_id,
                args_redacted=span.args_redacted,
                args_digest=span.args_digest,
                result_digest=result_digest,
                output_digest=final_output,
                generation=span.generation,
                replay_mode=span.replay_mode,
                fork_of_chat_session_id=span.fork_of_chat_session_id,
                diverged=False,
                json_tool=span.json_tool,
                host_call_id=span.host_call_id,
                request_id=span.request_id,
                policy_decision=policy,
                result_redacted=result_redacted,
                error_redacted=error,
                artifacts=tuple(artifacts),
                secret_refs=tuple(refs),
                terminal_digest=span.terminal_digest,
                env_digest=span.env_digest,
                image_digest=span.image_digest,
                package_digest=span.package_digest,
                workspace_snapshot=span.workspace_snapshot,
                generations=span.generations,
                runtime_controls=span.runtime_controls,
                recovered=False,
                transcript=tuple(transcript),
                actor_chat_session_id=span.actor_chat_session_id,
            )
            self._journal.append(outcome_record)
            for artifact in artifacts:
                self._journal_seq += 1
                artifact_seq = self._journal_seq
                artifact_record = JournalRecord(
                    seq=artifact_seq,
                    ts_ms=self._clock(),
                    chat_session_id=span.chat_session_id,
                    terminal_id=span.terminal_id,
                    canonical=span.canonical,
                    outcome="ok",
                    origin=span.origin,
                    detail=f"artifact {artifact['name']}",
                    arguments=canonical_json(artifact)[:1024],
                    redacted=span.redacted or bool(refs),
                    kind="artifact",
                    layer=4,
                    span_id=span.span_id,
                    parent_seq=seq,
                    status="ok",
                    run_id=run_id,
                    args_redacted={},
                    args_digest=sha256_json({}),
                    result_digest=sha256_json(artifact),
                    output_digest=str(artifact["sha256"]),
                    generation=span.generation,
                    replay_mode=span.replay_mode,
                    fork_of_chat_session_id=span.fork_of_chat_session_id,
                    diverged=False,
                    json_tool=span.json_tool,
                    host_call_id=span.host_call_id,
                    request_id=span.request_id,
                    policy_decision=policy,
                    result_redacted=artifact,
                    error_redacted=None,
                    artifacts=(artifact,),
                    secret_refs=tuple(refs),
                    terminal_digest=span.terminal_digest,
                    env_digest=span.env_digest,
                    image_digest=span.image_digest,
                    package_digest=span.package_digest,
                    workspace_snapshot=span.workspace_snapshot,
                    generations=span.generations,
                    runtime_controls=span.runtime_controls,
                    recovered=False,
                    transcript=(),
                    actor_chat_session_id=span.actor_chat_session_id,
                )
                self._journal.append(artifact_record)
        self._persist()
        return outcome_record

    def _recover_pending_journal(self) -> None:
        """Mark intents without outcomes as interrupted after a crash reload."""
        with self._lock:
            intents: dict[str, JournalRecord] = {}
            final_outcomes: set[str] = set()
            for record in self._journal:
                if record.kind == "intent":
                    intents[record.span_id] = record
                elif record.kind == "outcome" and record.status != "pending":
                    final_outcomes.add(record.span_id)
            for span_id, intent in sorted(intents.items()):
                if span_id in final_outcomes:
                    continue
                status = (
                    "interrupted"
                    if intent.canonical.startswith("automata.terminal.")
                    else "unknown"
                )
                recovered_result: dict[str, object] = {
                    "recovered": True,
                    "status": status,
                    "tool": intent.canonical,
                    "action_id": intent.action_id,
                }
                self._journal_seq += 1
                self._journal.append(
                    JournalRecord(
                        seq=self._journal_seq,
                        ts_ms=self._clock(),
                        chat_session_id=intent.chat_session_id,
                        terminal_id=intent.terminal_id,
                        canonical=intent.canonical,
                        outcome=status,
                        origin=intent.origin,
                        detail="recovered in-flight intent after daemon restart; not re-executed",
                        arguments=canonical_json(intent.args_redacted)[:1024],
                        redacted=intent.redacted,
                        kind="outcome",
                        layer=intent.layer,
                        span_id=intent.span_id,
                        parent_seq=intent.seq,
                        status=status,
                        run_id=intent.run_id,
                        args_redacted=intent.args_redacted,
                        args_digest=intent.args_digest,
                        result_digest=sha256_json(recovered_result),
                        output_digest=None,
                        generation=intent.generation,
                        replay_mode=intent.replay_mode,
                        fork_of_chat_session_id=intent.fork_of_chat_session_id,
                        diverged=False,
                        json_tool=intent.json_tool,
                        host_call_id=intent.host_call_id,
                        request_id=intent.request_id,
                        policy_decision=intent.policy_decision,
                        result_redacted=recovered_result,
                        error_redacted={
                            "code": "journal.interrupted",
                            "message": "in-flight action interrupted by daemon restart; not re-executed",
                        },
                        artifacts=(),
                        secret_refs=intent.secret_refs,
                        terminal_digest=intent.terminal_digest,
                        env_digest=intent.env_digest,
                        image_digest=intent.image_digest,
                        package_digest=intent.package_digest,
                        workspace_snapshot=intent.workspace_snapshot,
                        generations=intent.generations,
                        runtime_controls=intent.runtime_controls,
                        recovered=True,
                        transcript=(),
                        actor_chat_session_id=intent.actor_chat_session_id,
                    )
                )

    @property
    def journal(self) -> list[JournalRecord]:
        """Return the immutable action journal in append order."""
        with self._lock:
            return list(self._journal)

    def journal_records(
        self, chat_session_id: str | None = None
    ) -> list[dict[str, object]]:
        """Return schema-valid journal records, optionally for one chat."""
        with self._lock:
            records = [
                record
                for record in self._journal
                if chat_session_id is None or record.chat_session_id == chat_session_id
            ]
        return [record.to_dict() for record in records]

    def _journal_outcomes_for(
        self, chat_session_id: str, *, replay_mode: str | None = "none"
    ) -> list[JournalRecord]:
        with self._lock:
            records = [
                record
                for record in self._journal
                if record.chat_session_id == chat_session_id
                and record.kind == "outcome"
                and record.status != "pending"
                and (replay_mode is None or record.replay_mode == replay_mode)
            ]
        latest: dict[str, JournalRecord] = {}
        for record in records:
            latest[record.span_id] = record
        return sorted(latest.values(), key=lambda record: record.seq)

    def _fork_terminal_id(self, source_id: str, used: set[str]) -> str:
        candidate = f"f_{source_id}"
        if len(candidate) > 32:
            digest = sha256_text(source_id)[:10]
            candidate = f"f_{source_id[:14]}_{digest}"
        if candidate in used or not ID_PATTERN.fullmatch(candidate):
            digest = sha256_text(source_id + "|" + str(len(used)))[:12]
            candidate = f"f_{digest}"
        used.add(candidate)
        return candidate

    @staticmethod
    def _map_run_id(run_id: str | None, terminal_map: dict[str, str]) -> str | None:
        if run_id is None:
            return None
        for old in sorted(terminal_map, key=len, reverse=True):
            new = terminal_map[old]
            if run_id == old or run_id.startswith(old + "-"):
                return new + run_id[len(old) :]
        return run_id

    def _map_transcript_event(
        self,
        event: dict[str, object],
        *,
        fork_chat: str,
        terminal_id: str,
        run_id: str | None,
    ) -> dict[str, object]:
        mapped = copy.deepcopy(event)
        mapped["chat_session_id"] = fork_chat
        mapped["terminal_id"] = terminal_id
        if run_id is not None:
            mapped["run_id"] = run_id
        return mapped

    @staticmethod
    def _strip_timing(value: object) -> object:
        timing = {
            "created_at_ms",
            "started_at_ms",
            "ended_at_ms",
            "terminated_at_ms",
            "generated_at_ms",
            "ts_ms",
        }
        if isinstance(value, dict):
            return {
                key: TerminalHost._strip_timing(item)
                for key, item in cast("dict[str, object]", value).items()
                if key not in timing
            }
        if isinstance(value, list):
            return [
                TerminalHost._strip_timing(item) for item in cast("list[object]", value)
            ]
        return value

    def _normalized_result_digest(self, value: object) -> str:
        return sha256_json(self._strip_timing(value))

    def _check_replay_generation(
        self, records: list[JournalRecord], *, require_match: bool = False
    ) -> None:
        for record in records:
            if not record.generation:
                raise AutomataToolError(
                    "journal.missing_generation",
                    f"action {record.action_id} has no recorded generation",
                )
            if require_match and record.generation != self._generation:
                raise AutomataToolError(
                    "journal.generation_mismatch",
                    f"action {record.action_id} generation {record.generation!r} "
                    f"does not match current {self._generation!r}",
                )

    def review_replay(
        self, caller_chat: str, chat_session_id: str | None = None
    ) -> dict[str, object]:
        """Reconstruct exact model-visible results from the journal only."""
        if not _valid_chat_id(caller_chat):
            raise AutomataToolError(
                "terminal.invalid_argument", "caller_chat must be a valid chat id"
            )
        target = chat_session_id or caller_chat
        if not _valid_chat_id(target):
            raise AutomataToolError(
                "terminal.invalid_argument", "chat_session_id must be valid"
            )
        if self._workspace_for(caller_chat) != self._workspace_for(target):
            raise AutomataToolError(
                "permission.denied",
                f"chat {target!r} is outside caller workspace scope",
            )
        with self._lock:
            exists = target in self._chats or any(
                record.chat_session_id == target for record in self._journal
            )
        if not exists:
            raise AutomataToolError(
                "terminal.not_found", f"unknown chat session {target!r}"
            )
        outcomes = self._journal_outcomes_for(target, replay_mode=None)
        self._check_replay_generation(outcomes)
        actions: list[dict[str, object]] = []
        results: list[dict[str, object]] = []
        errors: list[dict[str, object]] = []
        diffs: list[dict[str, object]] = []
        artifacts: list[dict[str, object]] = []
        transcript: list[dict[str, object]] = []
        transcripts: dict[str, list[dict[str, object]]] = {}
        for record in outcomes:
            result = copy.deepcopy(record.result_redacted)
            artifact_list = [dict(item) for item in record.artifacts]
            entry: dict[str, object] = {
                "action_id": record.action_id,
                "seq": record.seq,
                "intent_seq": record.parent_seq,
                "tool": record.canonical,
                "terminal_id": record.terminal_id,
                "run_id": record.run_id,
                "layer": record.layer,
                "status": record.status,
                "args_redacted": copy.deepcopy(record.args_redacted),
                "result": result,
                "result_digest": record.result_digest,
                "output_digest": record.output_digest,
                "artifacts": artifact_list,
                "secret_refs": list(record.secret_refs),
                "policy_decision": record.policy_decision,
                "replay_mode": "exact_recorded",
                "fork_of_chat_session_id": None,
                "diverged": False,
            }
            actions.append(entry)
            if record.status == "ok":
                results.append(
                    {
                        "action_id": record.action_id,
                        "tool": record.canonical,
                        "result": result,
                    }
                )
            else:
                errors.append(
                    {
                        "action_id": record.action_id,
                        "tool": record.canonical,
                        "status": record.status,
                        "error": copy.deepcopy(record.error_redacted),
                        "detail": record.detail,
                        "result": result,
                    }
                )
            for artifact in artifact_list:
                artifacts.append(
                    {
                        "action_id": record.action_id,
                        "sha256": artifact.get("sha256"),
                        "bytes": artifact.get("bytes"),
                        "name": artifact.get("name"),
                    }
                )
            for event in record.transcript:
                copied = copy.deepcopy(event)
                transcript.append(copied)
                terminal_id = str(copied.get("terminal_id", record.terminal_id))
                transcripts.setdefault(terminal_id, []).append(copied)
            if isinstance(result, dict):
                result_dict = cast("dict[str, object]", result)
                if "diff" in result_dict:
                    diffs.append(
                        {
                            "action_id": record.action_id,
                            "tool": record.canonical,
                            "path": result_dict.get("path"),
                            "diff": copy.deepcopy(result_dict.get("diff")),
                        }
                    )
                elif record.canonical in {
                    "automata.fs.write",
                    "automata.fs.edit",
                }:
                    diffs.append(
                        {
                            "action_id": record.action_id,
                            "tool": record.canonical,
                            "path": result_dict.get("path"),
                            "sha256": result_dict.get("hash"),
                            "bytes": result_dict.get("bytes"),
                        }
                    )
        return {
            "schema": "automata.terminal-replay.v1",
            "mode": "exact_recorded",
            "replay_mode": "exact_recorded",
            "chat_session_id": target,
            "caller_chat_session_id": caller_chat,
            "read_only": caller_chat != target,
            "generation": self._generation,
            "recorded_generations": sorted({record.generation for record in outcomes}),
            "action_count": len(actions),
            "actions": actions,
            "results": results,
            "errors": errors,
            "diffs": diffs,
            "artifacts": artifacts,
            "transcript": transcript,
            "transcripts": transcripts,
            "model_visible_results": results,
            "diverged": False,
        }

    def fork_recorded_replay(  # noqa: PLR0915
        self,
        source_chat: str,
        fork_chat: str,
        *,
        caller_chat: str | None = None,
        terminal_map: dict[str, str] | None = None,
    ) -> dict[str, object]:
        """Replay a chat into a new fork using fixed recorded tool responses."""
        caller = caller_chat or source_chat
        if caller != source_chat:
            raise AutomataToolError(
                "permission.denied", "journal fork requires the owning chat"
            )
        if not _valid_chat_id(source_chat) or not _valid_chat_id(fork_chat):
            raise AutomataToolError(
                "journal.invalid_argument", "source and fork chat ids must be valid"
            )
        if fork_chat == source_chat:
            raise AutomataToolError(
                "journal.replay_conflict", "fork chat id must differ from source"
            )
        with self._lock:
            source_exists = source_chat in self._chats or any(
                record.chat_session_id == source_chat for record in self._journal
            )
            if not source_exists:
                raise AutomataToolError(
                    "terminal.not_found", f"unknown chat session {source_chat!r}"
                )
            if fork_chat in self._chats or any(
                record.chat_session_id == fork_chat for record in self._journal
            ):
                raise AutomataToolError(
                    "journal.replay_conflict",
                    f"fork chat {fork_chat!r} already exists",
                )
            source_records = [
                record
                for record in self._journal
                if record.chat_session_id == source_chat
                and record.kind in {"intent", "outcome"}
                and record.replay_mode == "none"
            ]
            source_state = self._chats.get(source_chat)
        if not source_records:
            raise AutomataToolError(
                "journal.not_found",
                f"chat {source_chat!r} has no journal actions to fork",
            )
        original_digest = canonical_json(
            [record.to_dict() for record in source_records]
        )
        source_outcomes = self._journal_outcomes_for(source_chat, replay_mode="none")
        self._check_replay_generation(source_outcomes)
        terminal_ids: set[str] = set()
        if source_state is not None:
            terminal_ids.update(source_state.terminals)
            terminal_ids.update(source_state.tombstones)
        for record in source_records:
            terminal_ids.add(record.terminal_id)
        terminal_ids = {
            terminal_id
            for terminal_id in terminal_ids
            if ID_PATTERN.fullmatch(terminal_id)
        }
        used: set[str] = set()
        mapping: dict[str, str] = {}
        for source_id in sorted(terminal_ids):
            mapping[source_id] = self._fork_terminal_id(source_id, used)
        if terminal_map is not None:
            for source_id, new_id in terminal_map.items():
                if not ID_PATTERN.fullmatch(new_id):
                    raise AutomataToolError(
                        "journal.invalid_argument",
                        f"invalid fork terminal id {new_id!r}",
                    )
                if new_id in mapping.values() and mapping.get(source_id) != new_id:
                    raise AutomataToolError(
                        "journal.invalid_argument",
                        f"duplicate fork terminal id {new_id!r}",
                    )
                if new_id == source_id:
                    raise AutomataToolError(
                        "journal.invalid_argument",
                        "fork terminal ids must be new ids",
                    )
                mapping[source_id] = new_id
        if len(set(mapping.values())) != len(mapping):
            raise AutomataToolError(
                "journal.invalid_argument", "fork terminal ids must be unique"
            )
        fork_state = _ChatState(fork_chat)
        if source_state is not None:
            fork_state.limits = dict(source_state.limits)
            fork_state.policy_profile = source_state.policy_profile
        for source_id, new_id in sorted(mapping.items()):
            source_session = (
                source_state.terminals.get(source_id)
                if source_state is not None
                else None
            )
            state = "idle"
            if source_session is not None and source_session.state in {
                "idle",
                "exited",
                "interrupted",
            }:
                state = source_session.state
            fork_session = TerminalSession(
                id=new_id,
                chat_session_id=fork_chat,
                kind=source_session.kind if source_session is not None else "python",
                purpose=source_session.purpose if source_session is not None else "",
                created_at_ms=(
                    source_session.created_at_ms
                    if source_session is not None
                    else self._clock()
                ),
                namespace=fresh_terminal_globals(),
                state=state,
            )
            fork_state.terminals[new_id] = fork_session
        if source_state is not None:
            for old_id, tombstone in source_state.tombstones.items():
                new_id = mapping.get(old_id)
                if new_id is None:
                    continue
                new_ref = f"{fork_chat}-{tombstone.transcript_ref}"
                fork_state.tombstones[new_id] = Tombstone(
                    id=new_id,
                    chat_session_id=fork_chat,
                    kind=tombstone.kind,
                    reason=tombstone.reason,
                    terminated_at_ms=tombstone.terminated_at_ms,
                    transcript_ref=new_ref,
                )
                old_transcript = self._transcripts.get(tombstone.transcript_ref)
                if old_transcript is not None:
                    self._transcripts[new_ref] = [
                        self._map_transcript_event(
                            event,
                            fork_chat=fork_chat,
                            terminal_id=new_id,
                            run_id=self._map_run_id(
                                cast("str | None", event.get("run_id")), mapping
                            ),
                        )
                        for event in old_transcript
                    ]
        intent_map: dict[str, tuple[int, str]] = {}
        source_seq_to_span: dict[int, tuple[int, str]] = {}
        action_entries: list[dict[str, object]] = []
        action_map: dict[str, str] = {}
        with self._lock:
            for source_record in source_records:
                if source_record.kind == "intent":
                    self._journal_seq += 1
                    new_seq = self._journal_seq
                    new_span = f"a{new_seq}"
                    intent_map[source_record.span_id] = (new_seq, new_span)
                    source_seq_to_span[source_record.seq] = (new_seq, new_span)
                    mapped_terminal = mapping.get(
                        source_record.terminal_id, source_record.terminal_id
                    )
                    parent_new: int | None = None
                    if source_record.parent_seq is not None:
                        parent_new = source_seq_to_span.get(
                            source_record.parent_seq, (None, "")
                        )[0]
                    mapped_run = self._map_run_id(source_record.run_id, mapping)
                    self._journal.append(
                        JournalRecord(
                            seq=new_seq,
                            ts_ms=self._clock(),
                            chat_session_id=fork_chat,
                            terminal_id=mapped_terminal,
                            canonical=source_record.canonical,
                            outcome="pending",
                            origin=source_record.origin,
                            detail="",
                            arguments=canonical_json(source_record.args_redacted)[
                                :1024
                            ],
                            redacted=source_record.redacted,
                            kind="intent",
                            layer=source_record.layer,
                            span_id=new_span,
                            parent_seq=parent_new,
                            status="pending",
                            run_id=mapped_run,
                            args_redacted=copy.deepcopy(source_record.args_redacted),
                            args_digest=source_record.args_digest,
                            result_digest=sha256_json(None),
                            output_digest=None,
                            generation=source_record.generation,
                            replay_mode="fork_replay",
                            fork_of_chat_session_id=source_chat,
                            diverged=False,
                            json_tool=source_record.json_tool,
                            host_call_id=source_record.host_call_id,
                            request_id=source_record.request_id,
                            policy_decision=source_record.policy_decision,
                            result_redacted=None,
                            error_redacted=None,
                            artifacts=(),
                            secret_refs=source_record.secret_refs,
                            terminal_digest=source_record.terminal_digest,
                            env_digest=source_record.env_digest,
                            image_digest=source_record.image_digest,
                            package_digest=source_record.package_digest,
                            workspace_snapshot=source_record.workspace_snapshot,
                            generations=copy.deepcopy(source_record.generations),
                            runtime_controls=copy.deepcopy(
                                source_record.runtime_controls
                            ),
                            recovered=False,
                            transcript=(),
                            actor_chat_session_id=fork_chat,
                        )
                    )
                    continue
                mapped_span = intent_map.get(source_record.span_id)
                if mapped_span is None:
                    self._journal_seq += 1
                    new_intent_seq = self._journal_seq
                    mapped_span = (new_intent_seq, f"a{new_intent_seq}")
                    intent_map[source_record.span_id] = mapped_span
                new_intent_seq, new_span = mapped_span
                self._journal_seq += 1
                new_seq = self._journal_seq
                mapped_terminal = mapping.get(
                    source_record.terminal_id, source_record.terminal_id
                )
                mapped_run = self._map_run_id(source_record.run_id, mapping)
                mapped_transcript = [
                    self._map_transcript_event(
                        event,
                        fork_chat=fork_chat,
                        terminal_id=mapped_terminal,
                        run_id=mapped_run,
                    )
                    for event in source_record.transcript
                ]
                self._journal.append(
                    JournalRecord(
                        seq=new_seq,
                        ts_ms=self._clock(),
                        chat_session_id=fork_chat,
                        terminal_id=mapped_terminal,
                        canonical=source_record.canonical,
                        outcome=source_record.outcome,
                        origin=source_record.origin,
                        detail=source_record.detail,
                        arguments=canonical_json(source_record.args_redacted)[:1024],
                        redacted=source_record.redacted,
                        kind="outcome",
                        layer=source_record.layer,
                        span_id=new_span,
                        parent_seq=new_intent_seq,
                        status=source_record.status,
                        run_id=mapped_run,
                        args_redacted=copy.deepcopy(source_record.args_redacted),
                        args_digest=source_record.args_digest,
                        result_digest=source_record.result_digest,
                        output_digest=source_record.output_digest,
                        generation=source_record.generation,
                        replay_mode="fork_replay",
                        fork_of_chat_session_id=source_chat,
                        diverged=False,
                        json_tool=source_record.json_tool,
                        host_call_id=source_record.host_call_id,
                        request_id=source_record.request_id,
                        policy_decision=source_record.policy_decision,
                        result_redacted=copy.deepcopy(source_record.result_redacted),
                        error_redacted=copy.deepcopy(source_record.error_redacted),
                        artifacts=source_record.artifacts,
                        secret_refs=source_record.secret_refs,
                        terminal_digest=source_record.terminal_digest,
                        env_digest=source_record.env_digest,
                        image_digest=source_record.image_digest,
                        package_digest=source_record.package_digest,
                        workspace_snapshot=source_record.workspace_snapshot,
                        generations=copy.deepcopy(source_record.generations),
                        runtime_controls=copy.deepcopy(source_record.runtime_controls),
                        recovered=source_record.recovered,
                        transcript=tuple(mapped_transcript),
                        actor_chat_session_id=fork_chat,
                    )
                )
                for artifact in source_record.artifacts:
                    self._journal_seq += 1
                    artifact_seq = self._journal_seq
                    self._journal.append(
                        JournalRecord(
                            seq=artifact_seq,
                            ts_ms=self._clock(),
                            chat_session_id=fork_chat,
                            terminal_id=mapped_terminal,
                            canonical=source_record.canonical,
                            outcome="ok",
                            origin=source_record.origin,
                            detail=f"artifact {artifact['name']}",
                            arguments=canonical_json(artifact)[:1024],
                            redacted=source_record.redacted,
                            kind="artifact",
                            layer=4,
                            span_id=new_span,
                            parent_seq=new_seq,
                            status="ok",
                            run_id=mapped_run,
                            args_redacted={},
                            args_digest=sha256_json({}),
                            result_digest=sha256_json(artifact),
                            output_digest=str(artifact["sha256"]),
                            generation=source_record.generation,
                            replay_mode="fork_replay",
                            fork_of_chat_session_id=source_chat,
                            diverged=False,
                            json_tool=source_record.json_tool,
                            host_call_id=source_record.host_call_id,
                            request_id=source_record.request_id,
                            policy_decision=source_record.policy_decision,
                            result_redacted=copy.deepcopy(artifact),
                            error_redacted=None,
                            artifacts=(dict(artifact),),
                            secret_refs=source_record.secret_refs,
                            terminal_digest=source_record.terminal_digest,
                            env_digest=source_record.env_digest,
                            image_digest=source_record.image_digest,
                            package_digest=source_record.package_digest,
                            workspace_snapshot=source_record.workspace_snapshot,
                            generations=copy.deepcopy(source_record.generations),
                            runtime_controls=copy.deepcopy(
                                source_record.runtime_controls
                            ),
                            recovered=False,
                            transcript=(),
                            actor_chat_session_id=fork_chat,
                        )
                    )
                action_map[source_record.action_id] = new_span
                fork_session = fork_state.terminals.get(mapped_terminal)
                result = source_record.result_redacted
                if fork_session is not None and isinstance(result, dict):
                    result_dict = cast("dict[str, object]", result)
                    if source_record.canonical == "automata.terminal.run":
                        run_copy = copy.deepcopy(result_dict)
                        run_copy["terminal_id"] = mapped_terminal
                        if mapped_run is not None:
                            run_copy["run_id"] = mapped_run
                        fork_session.runs.append(run_copy)
                        for event in mapped_transcript:
                            fork_session.event_seq += 1
                            event_copy = copy.deepcopy(event)
                            event_copy["seq"] = fork_session.event_seq
                            event_copy["cursor"] = f"c0:{fork_session.event_seq}"
                            fork_session.events.append(event_copy)
                        if fork_session.event_seq:
                            fork_session.cursor = f"c0:{fork_session.event_seq}"
                        fork_session.unread += 1
                    elif source_record.canonical == "automata.terminal.start":
                        run_copy = copy.deepcopy(result_dict)
                        run_copy["id"] = mapped_terminal
                        run_copy["terminal_id"] = mapped_terminal
                        fork_session.program_result = run_copy
                        for event in mapped_transcript:
                            fork_session.event_seq += 1
                            event_copy = copy.deepcopy(event)
                            event_copy["seq"] = fork_session.event_seq
                            event_copy["cursor"] = f"c0:{fork_session.event_seq}"
                            fork_session.events.append(event_copy)
                        if fork_session.event_seq:
                            fork_session.cursor = f"c0:{fork_session.event_seq}"
                    elif source_record.canonical == "automata.terminal.update":
                        purpose = result_dict.get("purpose")
                        if isinstance(purpose, str):
                            fork_session.purpose = purpose
                action_entries.append(
                    {
                        "source_action_id": source_record.action_id,
                        "replay_action_id": new_span,
                        "source_seq": source_record.seq,
                        "replay_seq": new_seq,
                        "tool": source_record.canonical,
                        "status": source_record.status,
                        "terminal_id": mapped_terminal,
                        "run_id": mapped_run,
                        "arguments": copy.deepcopy(source_record.args_redacted),
                        "response": copy.deepcopy(source_record.result_redacted),
                        "result_digest": source_record.result_digest,
                        "output_digest": source_record.output_digest,
                        "fixed": True,
                    }
                )
            self._chats[fork_chat] = fork_state
        self._persist()
        with self._lock:
            after_digest = canonical_json(
                [
                    record.to_dict()
                    for record in self._journal
                    if record.chat_session_id == source_chat
                    and record.kind in {"intent", "outcome"}
                    and record.replay_mode == "none"
                ]
            )
        report: dict[str, object] = {
            "schema": "automata.terminal-fork-replay.v1",
            "mode": "fork_replay",
            "replay_mode": "fork_replay",
            "source_chat_session_id": source_chat,
            "fork_chat_session_id": fork_chat,
            "terminal_map": mapping,
            "action_map": action_map,
            "actions": action_entries,
            "original_journal_unchanged": original_digest == after_digest,
            "original_journal_digest": after_digest,
            "diverged": False,
        }
        with self._lock:
            self._replay_reports[fork_chat] = report
        return copy.deepcopy(report)

    def replay_recorded_tool(
        self,
        caller_chat: str,
        fork_chat: str,
        action_id: str,
        arguments: dict[str, object] | None = None,
    ) -> dict[str, object]:
        """Return one fixed recorded response from a fork without executing tools."""
        if caller_chat != fork_chat:
            raise AutomataToolError(
                "permission.denied", "recorded replay responses require the fork chat"
            )
        with self._lock:
            fork_exists = fork_chat in self._chats
            if not fork_exists:
                raise AutomataToolError(
                    "terminal.not_found", f"unknown fork chat {fork_chat!r}"
                )
            report = self._replay_reports.get(fork_chat)
            resolved_id = action_id
            if isinstance(report, dict):
                action_map = report.get("action_map")
                if isinstance(action_map, dict):
                    mapped = action_map.get(action_id)
                    if isinstance(mapped, str):
                        resolved_id = mapped
            record = next(
                (
                    item
                    for item in reversed(self._journal)
                    if item.chat_session_id == fork_chat
                    and item.kind == "outcome"
                    and item.span_id == resolved_id
                ),
                None,
            )
        if record is None:
            raise AutomataToolError(
                "journal.not_found", f"no recorded action {action_id!r} in fork"
            )
        if arguments is not None:
            redacted_args = cast(
                "dict[str, object]", self.redactor.redact(arguments).value
            )
            if sha256_json(redacted_args) != record.args_digest:
                raise AutomataToolError(
                    "journal.replay_mismatch",
                    "arguments do not match the recorded action",
                )
        return {
            "schema": "automata.terminal-recorded-response.v1",
            "action_id": record.action_id,
            "source_action_id": action_id if resolved_id != action_id else None,
            "tool": record.canonical,
            "status": record.status,
            "response": copy.deepcopy(record.result_redacted),
            "result_digest": record.result_digest,
            "output_digest": record.output_digest,
            "fixed": True,
        }

    def _generation_diffs(
        self, recorded: object, current: object
    ) -> list[dict[str, object]]:
        diffs: list[dict[str, object]] = []
        recorded_map = recorded if isinstance(recorded, dict) else {}
        current_map = current if isinstance(current, dict) else {}
        for component in (
            "config",
            "provider",
            "plugin",
            "tool",
            "environment",
        ):
            rec = cast("dict[str, object]", recorded_map).get(component)
            cur = cast("dict[str, object]", current_map).get(component)
            valid_rec = (
                isinstance(rec, dict)
                and isinstance(cast("dict[str, object]", rec).get("id"), str)
                and bool(cast("dict[str, object]", rec).get("id"))
                and isinstance(cast("dict[str, object]", rec).get("hash"), str)
                and bool(cast("dict[str, object]", rec).get("hash"))
            )
            if not valid_rec:
                diffs.append(
                    {
                        "component": component,
                        "reason": "missing",
                        "recorded": copy.deepcopy(rec),
                        "current": copy.deepcopy(cur),
                    }
                )
                continue
            if not isinstance(cur, dict) or (
                cast("dict[str, object]", rec).get("id")
                != cast("dict[str, object]", cur).get("id")
                or cast("dict[str, object]", rec).get("hash")
                != cast("dict[str, object]", cur).get("hash")
            ):
                diffs.append(
                    {
                        "component": component,
                        "reason": "mismatch",
                        "recorded": copy.deepcopy(rec),
                        "current": copy.deepcopy(cur),
                    }
                )
        return diffs

    def _live_audit_records(
        self,
        source_record: JournalRecord,
        fork_chat: str,
        snapshot_id: str,
        replay_result: object,
        replayed_output: str | None,
        diverged: bool,
        *,
        generation: str | None = None,
        generations: dict[str, dict[str, str]] | None = None,
        runtime_controls: dict[str, int | None] | None = None,
        env_digest: str | None = None,
        image_digest: str | None = None,
        package_digest: str | None = None,
        transcript: list[dict[str, object]] | None = None,
    ) -> str:
        replay_redacted = self.redactor.redact(replay_result).value
        refs = sorted(
            set(self.redactor.secret_refs_in(replay_redacted))
            | set(source_record.secret_refs)
        )
        artifacts = self._extract_artifacts(source_record.canonical, replay_redacted)
        replay_generation = generation or self._generation
        replay_generations = (
            copy.deepcopy(generations)
            if generations is not None
            else self._generation_components()
        )
        replay_controls = (
            copy.deepcopy(runtime_controls)
            if runtime_controls is not None
            else self._runtime_controls()
        )
        replay_env = env_digest or self._env_digest()
        replay_image = image_digest or self._image_digest()
        replay_package = package_digest or sha256_json(
            self._package_generation_payload()
        )
        replay_transcript = tuple(copy.deepcopy(item) for item in (transcript or []))
        with self._lock:
            self._journal_seq += 1
            intent_seq = self._journal_seq
            span_id = f"a{intent_seq}"
            self._journal.append(
                JournalRecord(
                    seq=intent_seq,
                    ts_ms=self._clock(),
                    chat_session_id=fork_chat,
                    terminal_id=source_record.terminal_id,
                    canonical=source_record.canonical,
                    outcome="pending",
                    origin=source_record.origin,
                    detail="",
                    arguments=canonical_json(source_record.args_redacted)[:1024],
                    redacted=source_record.redacted,
                    kind="intent",
                    layer=source_record.layer,
                    span_id=span_id,
                    parent_seq=None,
                    status="pending",
                    run_id=source_record.run_id,
                    args_redacted=copy.deepcopy(source_record.args_redacted),
                    args_digest=source_record.args_digest,
                    result_digest=sha256_json(None),
                    output_digest=None,
                    generation=replay_generation,
                    replay_mode="live_reexecution",
                    fork_of_chat_session_id=source_record.chat_session_id,
                    diverged=False,
                    json_tool=source_record.json_tool,
                    host_call_id=source_record.host_call_id,
                    request_id=source_record.request_id,
                    policy_decision=source_record.policy_decision,
                    result_redacted=None,
                    error_redacted=None,
                    artifacts=(),
                    secret_refs=tuple(refs),
                    terminal_digest=source_record.terminal_digest,
                    env_digest=replay_env,
                    image_digest=replay_image,
                    package_digest=replay_package,
                    workspace_snapshot=snapshot_id,
                    generations=replay_generations,
                    runtime_controls=replay_controls,
                    recovered=False,
                    transcript=(),
                    actor_chat_session_id=fork_chat,
                )
            )
            self._journal_seq += 1
            outcome_seq = self._journal_seq
            run_id = source_record.run_id
            if isinstance(replay_redacted, dict):
                raw_run_id = cast("dict[str, object]", replay_redacted).get("run_id")
                if isinstance(raw_run_id, str):
                    run_id = raw_run_id
            self._journal.append(
                JournalRecord(
                    seq=outcome_seq,
                    ts_ms=self._clock(),
                    chat_session_id=fork_chat,
                    terminal_id=source_record.terminal_id,
                    canonical=source_record.canonical,
                    outcome="error" if diverged else "ok",
                    origin=source_record.origin,
                    detail="diverged during live re-execution" if diverged else "",
                    arguments=canonical_json(source_record.args_redacted)[:1024],
                    redacted=source_record.redacted or bool(refs),
                    kind="outcome",
                    layer=source_record.layer,
                    span_id=span_id,
                    parent_seq=intent_seq,
                    status="error" if diverged else "ok",
                    run_id=run_id,
                    args_redacted=copy.deepcopy(source_record.args_redacted),
                    args_digest=source_record.args_digest,
                    result_digest=sha256_json(replay_redacted),
                    output_digest=replayed_output,
                    generation=replay_generation,
                    replay_mode="live_reexecution",
                    fork_of_chat_session_id=source_record.chat_session_id,
                    diverged=diverged,
                    json_tool=source_record.json_tool,
                    host_call_id=source_record.host_call_id,
                    request_id=source_record.request_id,
                    policy_decision=source_record.policy_decision,
                    result_redacted=replay_redacted,
                    error_redacted=None,
                    artifacts=tuple(artifacts),
                    secret_refs=tuple(refs),
                    terminal_digest=source_record.terminal_digest,
                    env_digest=replay_env,
                    image_digest=replay_image,
                    package_digest=replay_package,
                    workspace_snapshot=snapshot_id,
                    generations=replay_generations,
                    runtime_controls=replay_controls,
                    recovered=False,
                    transcript=replay_transcript,
                    actor_chat_session_id=fork_chat,
                )
            )
            for artifact in artifacts:
                self._journal_seq += 1
                artifact_seq = self._journal_seq
                self._journal.append(
                    JournalRecord(
                        seq=artifact_seq,
                        ts_ms=self._clock(),
                        chat_session_id=fork_chat,
                        terminal_id=source_record.terminal_id,
                        canonical=source_record.canonical,
                        outcome="ok",
                        origin=source_record.origin,
                        detail=f"artifact {artifact['name']}",
                        arguments=canonical_json(artifact)[:1024],
                        redacted=source_record.redacted or bool(refs),
                        kind="artifact",
                        layer=4,
                        span_id=span_id,
                        parent_seq=outcome_seq,
                        status="ok",
                        run_id=run_id,
                        args_redacted={},
                        args_digest=sha256_json({}),
                        result_digest=sha256_json(artifact),
                        output_digest=str(artifact["sha256"]),
                        generation=replay_generation,
                        replay_mode="live_reexecution",
                        fork_of_chat_session_id=source_record.chat_session_id,
                        diverged=False,
                        json_tool=source_record.json_tool,
                        host_call_id=source_record.host_call_id,
                        request_id=source_record.request_id,
                        policy_decision=source_record.policy_decision,
                        result_redacted=copy.deepcopy(artifact),
                        error_redacted=None,
                        artifacts=(dict(artifact),),
                        secret_refs=tuple(refs),
                        terminal_digest=source_record.terminal_digest,
                        env_digest=replay_env,
                        image_digest=replay_image,
                        package_digest=replay_package,
                        workspace_snapshot=snapshot_id,
                        generations=replay_generations,
                        runtime_controls=replay_controls,
                        recovered=False,
                        transcript=(),
                        actor_chat_session_id=fork_chat,
                    )
                )
        self._persist()
        return span_id

    def live_reexecution(  # noqa: PLR0915
        self,
        source_chat: str,
        fork_chat: str,
        *,
        caller_chat: str | None = None,
        authorize_secrets: bool = False,
    ) -> dict[str, object]:
        """Re-execute recorded actions in fresh terminals from a snapshot."""
        caller = caller_chat or source_chat
        if caller != source_chat:
            raise AutomataToolError(
                "permission.denied", "live re-execution requires the owning chat"
            )
        if not _valid_chat_id(source_chat) or not _valid_chat_id(fork_chat):
            raise AutomataToolError(
                "journal.invalid_argument", "source and fork chat ids must be valid"
            )
        if fork_chat == source_chat:
            raise AutomataToolError(
                "journal.replay_conflict", "fork chat id must differ from source"
            )
        with self._lock:
            source_exists = source_chat in self._chats or any(
                record.chat_session_id == source_chat for record in self._journal
            )
            if not source_exists:
                raise AutomataToolError(
                    "terminal.not_found", f"unknown chat session {source_chat!r}"
                )
            if fork_chat in self._chats or any(
                record.chat_session_id == fork_chat for record in self._journal
            ):
                raise AutomataToolError(
                    "journal.replay_conflict",
                    f"fork chat {fork_chat!r} already exists",
                )
            source_records = [
                record
                for record in self._journal
                if record.chat_session_id == source_chat
                and record.kind in {"intent", "outcome"}
                and record.replay_mode == "none"
            ]
        original_digest = canonical_json(
            [record.to_dict() for record in source_records]
        )
        outcomes = self._journal_outcomes_for(source_chat, replay_mode="none")
        self._check_replay_generation(outcomes)
        top_level = [record for record in outcomes if record.layer != 3]
        if not top_level:
            raise AutomataToolError(
                "journal.not_found",
                f"chat {source_chat!r} has no top-level actions to re-execute",
            )
        current_generations = self._generation_components()
        generation_mismatch = [
            record for record in top_level if record.generation != self._generation
        ]
        if generation_mismatch:
            divergences: list[dict[str, object]] = []
            for record in generation_mismatch:
                gen_diffs = self._generation_diffs(
                    record.generations, current_generations
                )
                reasons = ["generation_mismatch"]
                if any(item["reason"] == "missing" for item in gen_diffs):
                    reasons.append("generation_missing")
                entry: dict[str, object] = {
                    "action_id": record.action_id,
                    "source_seq": record.seq,
                    "tool": record.canonical,
                    "terminal_id": record.terminal_id,
                    "run_id": record.run_id,
                    "reason": "generation_mismatch",
                    "recorded_generation": record.generation,
                    "current_generation": self._generation,
                    "recorded_generations": copy.deepcopy(record.generations),
                    "current_generations": copy.deepcopy(current_generations),
                    "generation_component_diffs": gen_diffs,
                    "recorded_output_digest": record.output_digest,
                    "replayed_output_digest": None,
                    "recorded_result_digest": record.result_digest,
                    "replayed_result_digest": None,
                }
                entry["diagnostics"] = diagnose_action(
                    record,
                    replayed_result=None,
                    replayed_output_digest=None,
                    replayed_result_digest=None,
                    reasons=reasons,
                )
                divergences.append(entry)
            report: dict[str, object] = {
                "schema": "automata.terminal-live-reexecution.v1",
                "mode": "live_reexecution",
                "replay_mode": "live_reexecution",
                "source_chat_session_id": source_chat,
                "fork_chat_session_id": fork_chat,
                "workspace_snapshot": "",
                "recorded_generation": sorted(
                    {record.generation for record in top_level}
                ),
                "current_generation": self._generation,
                "generation_components": copy.deepcopy(current_generations),
                "runtime_controls": self._runtime_controls(),
                "authorize_secrets": authorize_secrets,
                "diverged": True,
                "action_ids": [record.action_id for record in top_level],
                "actions": [],
                "divergences": divergences,
                "matched_count": 0,
                "diverged_count": len(divergences),
                "skipped_count": 0,
                "original_journal_unchanged": True,
            }
            with self._lock:
                self._replay_reports[fork_chat] = report
            return copy.deepcopy(report)
        snapshot_id = ""
        for record in sorted(
            top_level,
            key=lambda item: (0 if item.layer == 2 else 1, item.seq),
        ):
            if record.workspace_snapshot:
                snapshot_id = record.workspace_snapshot
                break
        if not snapshot_id:
            raise AutomataToolError(
                "journal.missing_snapshot",
                f"chat {source_chat!r} has no workspace snapshot reference",
            )
        recorded_controls = top_level[0].runtime_controls
        replay_controls: dict[str, int | None] = {
            "random_seed": recorded_controls.get("random_seed", self._random_seed),
            "fixed_time_ms": recorded_controls.get(
                "fixed_time_ms", self._fixed_time_ms
            ),
        }
        temp_root = tempfile.mkdtemp(prefix="automata-live-")
        fresh_ws = Path(temp_root) / "workspace"
        fresh_state = Path(temp_root) / "state"
        report_actions: list[dict[str, object]] = []
        divergences = []
        matched_count = 0
        skipped_count = 0
        skip_tools = {
            "automata.terminal.read",
            "automata.terminal.wait",
            "automata.terminal.notify",
            "automata.terminal.status",
            "automata.terminal.list",
            "automata.terminal.interrupt",
        }
        fresh: TerminalHost | None = None
        try:
            if not self._restore_workspace_snapshot(snapshot_id, fresh_ws):
                raise AutomataToolError(
                    "journal.missing_snapshot",
                    f"workspace snapshot {snapshot_id!r} is unavailable",
                )
            fresh = TerminalHost(
                fresh_ws,
                state_dir=fresh_state,
                yield_ms=0,
                packages=self._package_descriptors,
                bundled_tools=self.bundled_tools,
                secrets=self.redactor.configured_secrets(),
                random_seed=replay_controls["random_seed"],
                fixed_time_ms=replay_controls["fixed_time_ms"],
            )
            fresh_generations = fresh._generation_components()
            if fresh._generation != self._generation:
                divergences = [
                    {
                        "action_id": record.action_id,
                        "source_seq": record.seq,
                        "tool": record.canonical,
                        "terminal_id": record.terminal_id,
                        "run_id": record.run_id,
                        "reason": "generation_mismatch",
                        "recorded_generation": record.generation,
                        "current_generation": fresh._generation,
                        "recorded_generations": copy.deepcopy(record.generations),
                        "current_generations": copy.deepcopy(fresh_generations),
                        "generation_component_diffs": self._generation_diffs(
                            record.generations, fresh_generations
                        ),
                        "recorded_output_digest": record.output_digest,
                        "replayed_output_digest": None,
                        "recorded_result_digest": record.result_digest,
                        "replayed_result_digest": None,
                    }
                    for record in top_level
                ]
            else:
                for record in top_level:
                    action_entry: dict[str, object] = {
                        "action_id": record.action_id,
                        "source_seq": record.seq,
                        "tool": record.canonical,
                        "layer": record.layer,
                        "terminal_id": record.terminal_id,
                        "run_id": record.run_id,
                        "recorded_output_digest": record.output_digest,
                        "recorded_result_digest": record.result_digest,
                        "replayed_output_digest": None,
                        "replayed_result_digest": None,
                        "recorded_generations": copy.deepcopy(record.generations),
                        "replayed_generations": copy.deepcopy(fresh_generations),
                        "runtime_controls": copy.deepcopy(record.runtime_controls),
                        "executed": False,
                        "match": None,
                        "diverged": False,
                    }
                    gen_diffs = self._generation_diffs(
                        record.generations, fresh_generations
                    )
                    if gen_diffs:
                        reasons = sorted(
                            {
                                "generation_missing"
                                if item["reason"] == "missing"
                                else "generation_mismatch"
                                for item in gen_diffs
                            }
                        )
                        action_entry["status"] = "diverged"
                        action_entry["diverged"] = True
                        action_entry["reason"] = reasons[0]
                        action_entry["generation_component_diffs"] = gen_diffs
                        divergence = {
                            **action_entry,
                            "recorded_result": copy.deepcopy(record.result_redacted),
                            "replayed_result": None,
                        }
                        divergence["diagnostics"] = diagnose_action(
                            record,
                            replayed_result=None,
                            replayed_output_digest=None,
                            replayed_result_digest=None,
                            reasons=reasons,
                        )
                        divergences.append(divergence)
                        report_actions.append(action_entry)
                        continue
                    if record.canonical in skip_tools:
                        action_entry["status"] = "skipped"
                        action_entry["match"] = True
                        skipped_count += 1
                        report_actions.append(action_entry)
                        continue
                    dispatch_args = copy.deepcopy(record.args_redacted)
                    if record.secret_refs:
                        if not authorize_secrets:
                            action_entry["status"] = "diverged"
                            action_entry["diverged"] = True
                            action_entry["reason"] = "secret_ref_unauthorized"
                            divergence = {
                                **action_entry,
                                "recorded_result": copy.deepcopy(
                                    record.result_redacted
                                ),
                                "replayed_result": None,
                            }
                            divergence["diagnostics"] = diagnose_action(
                                record,
                                replayed_result=None,
                                replayed_output_digest=None,
                                replayed_result_digest=None,
                                reasons=["secret_ref_unauthorized"],
                            )
                            divergences.append(divergence)
                            report_actions.append(action_entry)
                            continue
                        restored = self.redactor.unredact(
                            record.args_redacted, record.secret_refs
                        )
                        if not isinstance(restored, dict):
                            action_entry["status"] = "diverged"
                            action_entry["diverged"] = True
                            action_entry["reason"] = "secret_ref_unresolved"
                            divergence = {
                                **action_entry,
                                "recorded_result": copy.deepcopy(
                                    record.result_redacted
                                ),
                                "replayed_result": None,
                            }
                            divergence["diagnostics"] = diagnose_action(
                                record,
                                replayed_result=None,
                                replayed_output_digest=None,
                                replayed_result_digest=None,
                                reasons=["secret_ref_unresolved"],
                            )
                            divergences.append(divergence)
                            report_actions.append(action_entry)
                            continue
                        dispatch_args = cast("dict[str, object]", restored)
                        action_entry["secrets_authorized"] = True
                    replay_status = "ok"
                    try:
                        replay_result = fresh.dispatch(
                            source_chat,
                            "main",
                            record.canonical,
                            copy.deepcopy(dispatch_args),
                            origin="live_replay",
                        )
                        replay_redacted = fresh.redactor.redact(replay_result).value
                    except AutomataToolError as error:
                        replay_status = "error"
                        replay_redacted = {
                            "error": {
                                "code": error.code,
                                "message": error.message,
                            }
                        }
                    fresh_outcomes = fresh._journal_outcomes_for(
                        source_chat, replay_mode=None
                    )
                    replayed_transcript = (
                        [dict(item) for item in fresh_outcomes[-1].transcript]
                        if fresh_outcomes
                        else []
                    )
                    replayed_output = fresh._output_digest_for(
                        record.canonical, replay_redacted
                    )
                    replayed_result_digest = sha256_json(replay_redacted)
                    replayed_norm = self._normalized_result_digest(replay_redacted)
                    recorded_norm = self._normalized_result_digest(
                        record.result_redacted
                    )
                    if (
                        record.canonical
                        in {"automata.terminal.run", "automata.terminal.start"}
                        and record.output_digest is not None
                    ):
                        matched = replayed_output == record.output_digest
                        reason = "output_hash_mismatch"
                    else:
                        matched = replayed_norm == recorded_norm
                        reason = "result_hash_mismatch"
                    action_entry["executed"] = True
                    action_entry["replayed_output_digest"] = replayed_output
                    action_entry["replayed_result_digest"] = replayed_result_digest
                    action_entry["match"] = matched
                    action_entry["status"] = "matched" if matched else "diverged"
                    action_entry["diverged"] = not matched
                    audit_action_id = self._live_audit_records(
                        record,
                        fork_chat,
                        snapshot_id,
                        replay_redacted,
                        replayed_output,
                        not matched,
                        generation=fresh._generation,
                        generations=fresh_generations,
                        runtime_controls=replay_controls,
                        env_digest=fresh._env_digest(),
                        image_digest=fresh._image_digest(),
                        package_digest=sha256_json(fresh._package_generation_payload()),
                        transcript=replayed_transcript,
                    )
                    action_entry["replay_action_id"] = audit_action_id
                    if matched:
                        matched_count += 1
                    else:
                        action_entry["reason"] = reason
                        divergence = {
                            **action_entry,
                            "reason": reason,
                            "recorded_result": copy.deepcopy(record.result_redacted),
                            "replayed_result": copy.deepcopy(replay_redacted),
                        }
                        divergence["diagnostics"] = diagnose_action(
                            record,
                            replayed_result=replay_redacted,
                            replayed_output_digest=replayed_output,
                            replayed_result_digest=replayed_result_digest,
                            replayed_transcript=replayed_transcript,
                            reasons=[reason],
                            replayed_status=replay_status,
                        )
                        divergences.append(divergence)
                    report_actions.append(action_entry)
        finally:
            if fresh is not None:  # ty: ignore[redundant-condition-strict]
                fresh.close()
            shutil.rmtree(temp_root, ignore_errors=True)
        with self._lock:
            after_digest = canonical_json(
                [
                    record.to_dict()
                    for record in self._journal
                    if record.chat_session_id == source_chat
                    and record.kind in {"intent", "outcome"}
                    and record.replay_mode == "none"
                ]
            )
        report = {
            "schema": "automata.terminal-live-reexecution.v1",
            "mode": "live_reexecution",
            "replay_mode": "live_reexecution",
            "source_chat_session_id": source_chat,
            "fork_chat_session_id": fork_chat,
            "workspace_snapshot": snapshot_id,
            "recorded_generation": sorted({record.generation for record in top_level}),
            "current_generation": self._generation,
            "generation_components": copy.deepcopy(current_generations),
            "runtime_controls": replay_controls,
            "authorize_secrets": authorize_secrets,
            "diverged": bool(divergences),
            "action_ids": [record.action_id for record in top_level],
            "actions": report_actions,
            "divergences": divergences,
            "matched_count": matched_count,
            "diverged_count": len(divergences),
            "skipped_count": skipped_count,
            "original_journal_unchanged": original_digest == after_digest,
        }
        with self._lock:
            self._replay_reports[fork_chat] = report
        return copy.deepcopy(report)

    # ------------------------------------------------------------ dispatch

    def dispatch(  # noqa: PLR0915
        self,
        caller_chat_session_id: str,
        caller_terminal_id: str,
        method: str,
        arguments: dict[str, object] | None = None,
        *,
        origin: str = "automata",
        json_tool: str | None = None,
        host_call_id: str | None = None,
        replay_mode: str = "none",
        fork_of_chat_session_id: str | None = None,
        layer: int | None = None,
    ) -> object:
        """Validate and run one canonical tool, journaling intent and outcome."""
        snapshot = self._current_repl_tools()
        spec = TOOLS_BY_CANONICAL.get(method)
        if spec is None:
            meta = snapshot.tools.get(method)
            spec = meta.spec if meta is not None else None
        raw_arguments = dict(arguments or {})
        redacted_args_result = self.redactor.redact(raw_arguments)
        args_value = redacted_args_result.value
        args_redacted = (
            cast("dict[str, object]", args_value)
            if isinstance(args_value, dict)
            else {}
        )
        arguments_redacted = redacted_args_result.redacted
        raw_args_refs = self.redactor.secret_refs_in(raw_arguments)
        extra: dict[str, object] | None = {
            "tool_generation": snapshot.generation,
            "tool_hash": snapshot.hash,
            "tool_id": snapshot.id,
            "package_digest": snapshot.hash,
        }
        parent_span = _CURRENT_SPAN.get()
        if spec is not None:
            assert extra is not None  # noqa: S101
            if method in {
                "automata.terminal.run",
                "automata.terminal.start",
            }:
                self._ensure_chat(caller_chat_session_id)
                raw_id = args_redacted.get("id", "main")
                terminal_id = raw_id if isinstance(raw_id, str) else "main"
                raw_kind = args_redacted.get("kind", "python")
                kind = raw_kind if isinstance(raw_kind, str) else "python"
                snapshot_id = (
                    parent_span.workspace_snapshot
                    if parent_span is not None and parent_span.workspace_snapshot
                    else self._workspace_snapshot_for_chat(caller_chat_session_id)
                )
                extra.update(
                    {
                        "terminal_digest": self._terminal_digest(terminal_id, kind),
                        "env_digest": self._env_digest(),
                        "image_digest": self._image_digest(),
                        "package_digest": snapshot.hash,
                        "workspace_snapshot": snapshot_id,
                        "redacted": arguments_redacted,
                        "secret_refs": raw_args_refs,
                    }
                )
            else:
                snapshot_id = (
                    parent_span.workspace_snapshot
                    if parent_span is not None and parent_span.workspace_snapshot
                    else self._workspace_snapshot_for_chat(caller_chat_session_id)
                )
                extra.update(
                    {
                        "workspace_snapshot": snapshot_id,
                        "redacted": arguments_redacted,
                        "secret_refs": raw_args_refs,
                    }
                )
        if method in {
            "automata.terminal.run",
            "automata.terminal.start",
            "automata.terminal.wait",
            "automata.terminal.read",
            "automata.terminal.status",
            "automata.terminal.update",
        }:
            chat_state = self._chats.get(caller_chat_session_id)
            target_id = args_redacted.get("id", caller_terminal_id)
            target_session = (
                chat_state.terminals.get(target_id)
                if chat_state is not None and isinstance(target_id, str)
                else None
            )
            if target_session is not None and target_session.environment is not None:
                extra["environment_generation"] = target_session.environment.get(
                    "generation", 0
                )
                extra["environment_hash"] = target_session.environment.get("hash", "")
        span = self._journal_begin(
            caller_chat_session_id,
            caller_terminal_id,
            method,
            args_redacted,
            origin=origin,
            json_tool=json_tool,
            host_call_id=host_call_id,
            replay_mode=replay_mode,
            fork_of_chat_session_id=fork_of_chat_session_id,
            layer=layer,
            extra=extra,
        )
        if spec is None:
            if method in snapshot.removed:
                code = "tool.removed"
                message = snapshot.removed[method]
            else:
                code = "tool.unknown"
                message = f"unknown automata tool {method!r}"
            detail = code
            error: dict[str, object] = {"code": code, "message": message}
            self._journal_finish(
                span,
                "refused",
                {"error": error},
                detail=detail,
                error=error,
            )
            catalog = tuple(sorted(set(TOOLS_BY_CANONICAL) | set(snapshot.tools)))
            raise AutomataToolError(code, message, catalog=catalog)
        token = _CURRENT_SPAN.set(span)
        try:
            if (
                self._repl_tools_allowed is not None
                and method in snapshot.tools
                and method not in self._repl_tools_allowed
            ):
                raise AutomataToolError(
                    "permission.denied",
                    f"{method} is not permitted in the current REPL-Tools generation",
                    catalog=tuple(sorted(self._repl_tools_allowed)),
                )
            if (
                caller_chat_session_id in self._read_only_chats
                and spec.module != "terminal"
                and spec.name
                not in {
                    "read",
                    "list",
                    "stat",
                    "status",
                    "repo_info",
                    "log",
                    "diff",
                    "show",
                    "branch_list",
                    "worktree_list",
                    "search",
                    "resolve_many",
                    "node",
                    "outline",
                    "info",
                    "validate",
                    "list_projects",
                    "show_project",
                    "resolve_path",
                    "list_items",
                    "show_item",
                }
            ):
                raise AutomataToolError(
                    "terminal.read_only",
                    f"{method} is not allowed for a read-only observer",
                )
            bound = _bind_arguments(spec, raw_arguments)
            if spec.module == "terminal":
                result = self._call_terminal(
                    caller_chat_session_id,
                    caller_terminal_id,
                    spec.name,
                    bound,
                )
            elif spec.module == "fs":
                result = self._call_fs(caller_chat_session_id, spec.name, bound)
            elif spec.module == "environment":
                result = self._call_environment(bound)
            else:
                result = self._call_domain(
                    spec,
                    bound,
                    self._workspace_for(caller_chat_session_id),
                    snapshot=snapshot,
                )
            record_terminal = caller_terminal_id
            if spec.module == "terminal" and spec.name != "create":
                requested_id = bound.get("id")
                if isinstance(requested_id, str) and ID_PATTERN.fullmatch(requested_id):
                    record_terminal = requested_id
            self._record_tool_executed(caller_chat_session_id, record_terminal, method)
        except AutomataToolError as error:
            outcome = (
                "refused"
                if error.code
                in {
                    "tool.unknown",
                    "tool.removed",
                    "permission.denied",
                    "terminal.read_only",
                    "terminal.forbidden",
                    "automata.policy.shell_forbidden",
                }
                else "error"
            )
            redacted_message, changed = self.redactor.redact_text(error.message)
            error_payload: dict[str, object] = {
                "code": error.code,
                "message": redacted_message,
            }
            self._journal_finish(
                span,
                outcome,
                {"error": error_payload},
                detail=f"{error.code}: {redacted_message}",
                error=error_payload,
            )
            if changed:
                raise AutomataToolError(
                    error.code, redacted_message, catalog=error.catalog
                ) from error
            raise
        except BaseException as error:
            redacted_error, _changed = self.redactor.redact_text(
                f"{type(error).__name__}: {error}"
            )
            error_payload: dict[str, object] = {
                "code": "tool.failed",
                "message": redacted_error,
            }
            self._journal_finish(
                span,
                "error",
                {"error": error_payload},
                detail=redacted_error,
                error=error_payload,
            )
            message = f"{method} failed: {redacted_error}"
            raise AutomataToolError("tool.failed", message) from error
        finally:
            _CURRENT_SPAN.reset(token)
        redacted_result = self.redactor.redact(result).value
        if (
            method == "automata.terminal.run"
            and isinstance(redacted_result, dict)
            and cast("dict[str, object]", redacted_result).get("state") == "running"
            and not span.finished
        ):
            return redacted_result
        status = "ok"
        if isinstance(redacted_result, dict):
            result_dict = cast("dict[str, object]", redacted_result)
            if result_dict.get("state") == "error":
                status = "error"
            elif result_dict.get("run_state") in {"cancelled", "killed"}:
                status = "interrupted"
        if not span.finished:
            self._journal_finish(span, status, redacted_result)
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
            span = self._journal_begin(
                caller_chat_session_id,
                caller_terminal_id,
                json_tool,
                {},
                origin="json",
                json_tool=json_tool,
                host_call_id=host_call_id,
            )
            error: dict[str, object] = {
                "code": "tool.unknown",
                "message": f"unknown terminal JSON tool {json_tool!r}",
            }
            self._journal_finish(
                span,
                "refused",
                {"error": error},
                detail="tool.unknown",
                error=error,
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
                json_tool=json_tool,
                host_call_id=host_call_id,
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

    def _fs_for_chat(self, caller_chat: str) -> tuple[WorkspaceFs, Path]:
        root = self._workspace_for(caller_chat).resolve()
        key = str(root)
        with self._lock:
            fs = self._fs_by_root.get(key)
            if fs is None:
                fs = WorkspaceFs(root, authorize=self._authorize)
                self._fs_by_root[key] = fs
        return fs, root

    def _refresh_derived_after_mutation(
        self, caller_chat: str, paths: list[str]
    ) -> dict[str, object]:
        root = self._workspace_for(caller_chat).resolve()
        index_path = root / ".automata" / "knowledge" / "index.sqlite"
        knowledge: dict[str, object] = {
            "index_present": index_path.is_file(),
            "stale": False,
            "refreshed": False,
            "paths": paths,
        }
        if index_path.is_file():
            try:
                packages = self._packages_or_load(root, "knowledge")
                package = packages.get("knowledge")
                refresh_tool = (
                    package.tools.get("refresh") if package is not None else None
                )
                if refresh_tool is None:
                    raise RuntimeError("knowledge package is unavailable")
                refresh_result = refresh_tool()
                result_dict = (
                    cast("dict[str, object]", refresh_result)
                    if isinstance(refresh_result, dict)
                    else {}
                )
                knowledge.update(
                    {
                        "stale": False,
                        "refreshed": True,
                        "revision": result_dict.get("revision"),
                        "updated_files": result_dict.get("updated_files"),
                        "removed_files": result_dict.get("removed_files"),
                    }
                )
            except Exception as error:  # noqa: BLE001 - derived refresh is reported
                knowledge.update(
                    {
                        "stale": True,
                        "refreshed": False,
                        "error": f"{type(error).__name__}: {error}",
                    }
                )
        derived = {"knowledge": knowledge}
        with self._lock:
            self._derived_state[caller_chat] = derived
        return derived

    def _emit_diff_event(
        self, caller_chat: str, result: dict[str, object]
    ) -> dict[str, object] | None:
        span = _CURRENT_SPAN.get()
        terminal_id = span.terminal_id if span is not None else MAIN_ID
        with self._lock:
            chat = self._chats.get(caller_chat)
            session = chat.terminals.get(terminal_id) if chat is not None else None
            if session is None:
                return None
            payload: dict[str, object] = {
                "cell": "diff",
                "summary": result.get("summary"),
                "path": result.get("path"),
                "diff": result.get("diff"),
                "diff_truncated": result.get("diff_truncated"),
                "sha256": result.get("hash"),
                "formatted": result.get("formatted"),
                "lint": result.get("lint"),
            }
            redacted_payload = cast(
                "dict[str, object]", self.redactor.redact(payload).value
            )
            run_id = session.active_run_id or (
                span.run_id if span is not None else None
            )
            cursor = self._append_event(
                session,
                "semantic_cell",
                run_id,
                payload_extra=redacted_payload,
            )
            event_seq = session.event_seq
            self._condition.notify_all()
            return {
                "seq": event_seq,
                "cursor": cursor,
                "kind": "semantic_cell",
                "cell": "diff",
            }

    def _call_fs(
        self, caller_chat: str, name: str, arguments: dict[str, object]
    ) -> object:
        fs, _root = self._fs_for_chat(caller_chat)
        if name == "list":
            return fs.list_entries(arguments["path"])
        if name == "read":
            return fs.read(arguments["path"], arguments["offset"], arguments["limit"])
        if name == "write":
            result = fs.write(arguments["path"], arguments["content"])
            result["derived"] = self._refresh_derived_after_mutation(
                caller_chat, [str(result.get("path", ""))]
            )
            return result
        if name == "edit":
            result = fs.edit(
                arguments["path"],
                arguments["old"],
                arguments["new"],
                arguments["count"],
            )
            result["derived"] = self._refresh_derived_after_mutation(
                caller_chat, [str(result.get("path", ""))]
            )
            event = self._emit_diff_event(caller_chat, result)
            if event is not None:
                result["event"] = event
            return result
        if name == "delete":
            result = fs.delete(arguments["path"], arguments["recursive"])
            result["derived"] = self._refresh_derived_after_mutation(
                caller_chat, [str(result.get("path", ""))]
            )
            return result
        if name == "move":
            result = fs.move(arguments["source"], arguments["destination"])
            result["derived"] = self._refresh_derived_after_mutation(
                caller_chat,
                [
                    str(result.get("source", "")),
                    str(result.get("destination", "")),
                ],
            )
            return result
        if name == "stat":
            return fs.stat(arguments["path"])
        raise AutomataToolError("tool.unknown", f"unknown automata.fs.{name}")

    def _call_domain(
        self,
        spec: ToolSpec,
        arguments: dict[str, object],
        workspace_root: Path | None = None,
        *,
        snapshot: ReplToolsSnapshot | None = None,
    ) -> object:
        active = snapshot or self._current_repl_tools()
        if (
            workspace_root is None
            or workspace_root.resolve() == self.workspace_root.resolve()
        ):
            packages = active.packages
        else:
            packages = self._packages_or_load(workspace_root, spec.module)
        package = packages.get(spec.module)
        if package is None:
            raise AutomataToolError(
                "tool.unavailable",
                f"no REPL-Tool package is installed for automata.{spec.module}",
                catalog=tuple(sorted(set(TOOLS_BY_CANONICAL) | set(active.tools))),
            )
        function = package.tools.get(spec.name)
        if function is None:
            canonical = f"automata.{spec.module}.{spec.name}"
            if canonical in active.removed:
                raise AutomataToolError(
                    "tool.removed",
                    active.removed[canonical],
                    catalog=tuple(
                        sorted(
                            item
                            for item in active.tools
                            if item.startswith(f"automata.{spec.module}.")
                        )
                    ),
                )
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

    @contextlib.contextmanager
    def _deterministic_context(self) -> Generator[None]:
        """Apply optional seeded random and fixed clock services per run."""
        if self._random_seed is not None:
            random.seed(self._random_seed)
        with _fixed_time_context(self._fixed_time_ms):
            yield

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
            repl_tools_provider=self._repl_tools_provider,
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
                if deadline is not None and _REAL_MONOTONIC() >= deadline:
                    raise _RunTimedOutError
            return trace

        sys.settrace(trace)  # ty: ignore[invalid-argument-type]
        try:
            with (
                self._deterministic_context(),
                bind_context(context),
                terminal_run_guard(),
                _route_stdio(stream),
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
        prepared_environment = self._prepare_environment_argument(
            arguments.get("environment")
        )
        session = TerminalSession(
            id=terminal_id,
            chat_session_id=caller_chat,
            kind=str(kind),
            purpose=purpose,
            created_at_ms=self._clock(),
            namespace=fresh_terminal_globals(),
            environment=(
                prepared_environment[0] if prepared_environment is not None else None
            ),
            environment_env=(
                prepared_environment[1] if prepared_environment is not None else None
            ),
        )
        chat.terminals[terminal_id] = session
        summary = session.summary(caller_chat)
        self._record_delta(caller_chat, "created", summary)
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
        for existing in self._subscriptions:
            if (
                existing.get("active")
                and existing.get("terminal_id") == session.id
                and existing.get("owner_chat_session_id") == session.chat_session_id
                and existing.get("caller_chat_session_id") == caller_chat
                and existing.get("run_id") == run_id
                and bool(existing.get("read_only", False)) == read_only
            ):
                return existing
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
            semantic_events: list[str] = ["timeout"] if timed_out else []
            for event in session.events:
                if (
                    event.get("run_id") != run_id
                    or event.get("kind") != "semantic_cell"
                ):
                    continue
                payload = event.get("payload")
                cell = payload.get("cell") if isinstance(payload, dict) else None
                if isinstance(cell, str) and cell and cell not in semantic_events:
                    semantic_events.append(cell)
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
                semantic_events,
            )
            session.runs.append(run)
            transcript = [
                copy.deepcopy(event)
                for event in session.events
                if event.get("run_id") == run_id
            ]
            journal_span = cast("JournalSpan | None", outcome.get("journal_span"))
            if journal_span is not None:
                journal_status = {
                    "ok": "ok",
                    "error": "error",
                    "cancelled": "interrupted",
                    "killed": "interrupted",
                }.get(run_state, "ok")
                self._journal_finish(
                    journal_span,
                    journal_status,
                    run,
                    extra={"run_id": run_id, "transcript": transcript},
                )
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
            if session.state == "interrupted":
                self._transition(session, "idle")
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
            self._record_delta(
                session.chat_session_id,
                "state",
                session.summary(caller_chat),
            )
            deadline = _REAL_MONOTONIC() + timeout_ms / 1000.0
        completion = threading.Event()
        outcome: dict[str, object] = {}
        journal_span = _CURRENT_SPAN.get()
        if journal_span is not None:
            journal_span.run_id = run_id
        outcome["journal_span"] = journal_span

        def worker() -> None:
            with self._lock:
                session.run_thread_id = threading.get_ident()
            token = _CURRENT_SPAN.set(journal_span)
            try:
                raw = self._execute_python(session, tree, deadline, run_event)
            except BaseException as error:  # noqa: BLE001 - finalize as error
                raw = ("", None, f"{type(error).__name__}: {error}", False, False)
            finally:
                _CURRENT_SPAN.reset(token)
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
            deadline = _REAL_MONOTONIC() + timeout_ms / 1000.0
            while self._is_running(session):
                if self._turn_cancelled.get(caller_chat, False):
                    cancelled = True
                    break
                remaining = deadline - _REAL_MONOTONIC()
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
            deadline = _REAL_MONOTONIC() + 2.0
            while session.active_run_id is not None:
                remaining = deadline - _REAL_MONOTONIC()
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
        reason = self.redactor.redact_text(
            self._check_text(arguments["reason"], "reason", MAX_REASON_CHARS)
        )[0]
        ref = self.redactor.redact_text(
            self._check_text(
                arguments["transcript_ref"],
                "transcript_ref",
                MAX_TRANSCRIPT_REF_CHARS,
            )
        )[0]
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
            refusal = self._repl_tool_bash_refusal(arguments.get("argv"))
            if refusal is not None:
                raise AutomataToolError("automata.policy.shell_forbidden", refusal)
            prepared_environment = self._prepare_environment_argument(
                arguments.get("environment")
            )
            if prepared_environment is not None:
                run_environment = prepared_environment[0]
                run_environment_env = prepared_environment[1]
            elif (
                session.environment is not None and session.environment_env is not None
            ):
                run_environment = session.environment
                run_environment_env = session.environment_env
            else:
                run_environment = None
                run_environment_env = None
            try:
                request = validate_program_request(
                    arguments["argv"],
                    workspace_root=self.workspace_root,
                    cwd=arguments["cwd"],
                    env=arguments["env"],
                    stdin=arguments["stdin"],
                    base_env=run_environment_env,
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
                "environment": copy.deepcopy(run_environment),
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
                "environment": copy.deepcopy(run_environment),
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
            "generated_from": self.redactor.redact_text(generated_from)[0],
            "sequence": self._journal_seq,
            "compacting": bool(self._compacting.get(target_chat, False)),
            "terminals": terminals,
            "tombstones": tombstones,
            "subscriptions": subscriptions,
            "pending_notifications": pending_notifications,
            "budget": budget,
        }
        if generated_from == "compaction":
            snapshot["tool_catalog"] = sorted(
                set(TOOLS_BY_CANONICAL) | set(self._current_repl_tools().tools)
            )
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
        return snapshot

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

    def compaction_restore(
        self, caller_chat: str, chat_session_id: str | None = None
    ) -> dict[str, object]:
        """Return the compaction snapshot, tool catalog and prompt to restore."""
        snapshot = self.snapshot(
            caller_chat,
            chat_session_id,
            generated_from="compaction",
        )
        return {
            "schema": "automata.terminal-compaction-restore.v1",
            "snapshot": snapshot,
            "tool_catalog": sorted(
                set(TOOLS_BY_CANONICAL) | set(self._current_repl_tools().tools)
            ),
            "prompt": prompt_text() + "\n\n" + self._current_repl_tools().prompt,
        }

    def derived_state(self, caller_chat: str) -> dict[str, object]:
        """Return the last derived-index state observed for one chat."""
        with self._lock:
            return copy.deepcopy(self._derived_state.get(caller_chat, {}))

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
            with suspend_terminal_run_guard():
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
