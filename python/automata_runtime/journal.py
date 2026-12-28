# SPDX-License-Identifier: MIT OR Apache-2.0
"""Append-only terminal action journal schema and record validation (T-11).

The journal is the authoritative audit and replay source for terminal work.
Every record is a closed JSON object matching the schema fixture
(fixtures/repl-terminals/journal.schema.json, schema id
automata.terminal-journal.v1). Intents are appended before execution and
outcomes after; records are immutable once appended.
"""

from __future__ import annotations

import copy
import hashlib
import json
import re
from dataclasses import dataclass, field
from typing import Any, cast

JOURNAL_SCHEMA = "automata.terminal-journal.v1"
TOOL_PATTERN = re.compile(
    r"^(automata\.[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*|terminal_[a-z_]+)$"
)
ID_PATTERN = re.compile(r"^[a-z][a-z0-9_-]{0,31}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
KINDS = frozenset({"intent", "outcome", "artifact"})
STATUSES = frozenset({"pending", "ok", "error", "refused", "interrupted", "unknown"})
REPLAY_MODES = frozenset({"none", "exact_recorded", "fork_replay", "live_reexecution"})
POLICY_DECISIONS = frozenset({"allow", "deny", "redact"})
MAX_LAYER = 4
REQUIRED_FIELDS = frozenset(
    {
        "schema",
        "seq",
        "ts_ms",
        "chat_session_id",
        "actor",
        "tool",
        "terminal_id",
        "run_id",
        "args_redacted",
        "args_digest",
        "result_digest",
        "output_digest",
        "generation",
        "replay_mode",
        "fork_of_chat_session_id",
        "diverged",
    }
)
OPTIONAL_FIELDS = frozenset(
    {
        "kind",
        "layer",
        "span_id",
        "parent_seq",
        "status",
        "outcome",
        "origin",
        "json_tool",
        "host_call_id",
        "request_id",
        "policy_decision",
        "result_redacted",
        "error_redacted",
        "detail",
        "artifacts",
        "secret_refs",
        "terminal_digest",
        "env_digest",
        "image_digest",
        "package_digest",
        "workspace_snapshot",
        "recovered",
        "transcript",
        "generations",
        "runtime_controls",
    }
)
ALL_FIELDS = REQUIRED_FIELDS | OPTIONAL_FIELDS


class JournalSchemaError(ValueError):
    """Raised when a journal record does not match the closed schema."""


def canonical_json(value: object) -> str:
    """Render deterministic compact JSON for digests and byte comparisons."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def sha256_text(text: str) -> str:
    """Return the lowercase SHA-256 hex digest of UTF-8 text."""
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def sha256_json(value: object) -> str:
    """Return the SHA-256 hex digest of canonical JSON."""
    return sha256_text(canonical_json(value))


def _is_int(value: object) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _require(condition: object, message: str) -> None:
    if not condition:
        raise JournalSchemaError(message)


def validate_journal_dict(data: object) -> None:  # noqa: C901, PLR0912, PLR0915
    """Validate one closed journal record dictionary against the schema."""
    _require(isinstance(data, dict), "journal record must be an object")
    record = cast("dict[str, Any]", data)
    missing = REQUIRED_FIELDS - set(record)
    _require(not missing, f"journal record missing required fields: {sorted(missing)}")
    unexpected = set(record) - ALL_FIELDS
    _require(
        not unexpected,
        f"journal record has unexpected fields: {sorted(unexpected)}",
    )
    _require(record.get("schema") == JOURNAL_SCHEMA, "journal schema id mismatch")
    seq = record.get("seq")
    _require(_is_int(seq) and int(cast("int", seq)) >= 1, "seq must be integer >= 1")
    ts_ms = record.get("ts_ms")
    _require(
        _is_int(ts_ms) and int(cast("int", ts_ms)) >= 0,
        "ts_ms must be integer >= 0",
    )
    chat = record.get("chat_session_id")
    _require(isinstance(chat, str) and bool(chat), "chat_session_id must be non-empty")
    actor = record.get("actor")
    _require(isinstance(actor, dict), "actor must be an object")
    actor_dict = cast("dict[str, Any]", actor)
    _require(
        set(actor_dict) == {"chat_session_id", "terminal_id"},
        "actor must contain chat_session_id and terminal_id only",
    )
    actor_chat = actor_dict.get("chat_session_id")
    _require(
        isinstance(actor_chat, str) and bool(actor_chat),
        "actor.chat_session_id must be non-empty",
    )
    actor_terminal = actor_dict.get("terminal_id")
    _require(
        actor_terminal is None
        or (
            isinstance(actor_terminal, str)
            and bool(ID_PATTERN.fullmatch(actor_terminal))
        ),
        "actor.terminal_id must be null or a terminal slug",
    )
    tool = record.get("tool")
    _require(
        isinstance(tool, str) and bool(TOOL_PATTERN.fullmatch(tool)),
        "tool must be a canonical automata tool or terminal JSON twin",
    )
    terminal_id = record.get("terminal_id")
    _require(
        isinstance(terminal_id, str) and bool(ID_PATTERN.fullmatch(terminal_id)),
        "terminal_id must be a terminal slug",
    )
    run_id = record.get("run_id")
    _require(run_id is None or isinstance(run_id, str), "run_id must be string or null")
    _require(
        isinstance(record.get("args_redacted"), dict), "args_redacted must be object"
    )
    for key in ("args_digest", "result_digest"):
        value = record.get(key)
        _require(
            isinstance(value, str) and bool(HEX64.fullmatch(value)),
            f"{key} must be a 64-character hex digest",
        )
    output_digest = record.get("output_digest")
    _require(
        output_digest is None
        or (isinstance(output_digest, str) and bool(HEX64.fullmatch(output_digest))),
        "output_digest must be null or a 64-character hex digest",
    )
    generation = record.get("generation")
    _require(isinstance(generation, str) and bool(generation), "generation is required")
    _require(record.get("replay_mode") in REPLAY_MODES, "invalid replay_mode")
    fork_of = record.get("fork_of_chat_session_id")
    _require(
        fork_of is None or isinstance(fork_of, str),
        "fork_of_chat_session_id must be string or null",
    )
    _require(isinstance(record.get("diverged"), bool), "diverged must be boolean")
    if "kind" in record:
        _require(record.get("kind") in KINDS, "invalid kind")
    if "layer" in record:
        layer = record.get("layer")
        _require(
            _is_int(layer) and 1 <= int(cast("int", layer)) <= MAX_LAYER,
            "invalid layer",
        )
    if "span_id" in record:
        span_id = record.get("span_id")
        _require(
            isinstance(span_id, str) and bool(span_id), "span_id must be non-empty"
        )
    if "parent_seq" in record:
        parent_seq = record.get("parent_seq")
        _require(
            parent_seq is None
            or (_is_int(parent_seq) and int(cast("int", parent_seq)) >= 1),
            "parent_seq must be null or integer >= 1",
        )
    if "status" in record:
        _require(record.get("status") in STATUSES, "invalid status")
    if "outcome" in record:
        _require(
            record.get("outcome") is None or isinstance(record.get("outcome"), str),
            "outcome must be string or null",
        )
    if "origin" in record:
        origin = record.get("origin")
        _require(isinstance(origin, str) and bool(origin), "origin must be non-empty")
    for key in ("json_tool", "host_call_id", "request_id"):
        if key in record:
            value = record.get(key)
            _require(
                value is None or isinstance(value, str), f"{key} must be string or null"
            )
    if "policy_decision" in record:
        _require(
            record.get("policy_decision") in POLICY_DECISIONS,
            "invalid policy_decision",
        )
    if "error_redacted" in record:
        value = record.get("error_redacted")
        _require(
            value is None or isinstance(value, dict),
            "error_redacted must be object or null",
        )
    if "detail" in record:
        _require(isinstance(record.get("detail"), str), "detail must be string")
    if "artifacts" in record:
        artifacts = record.get("artifacts")
        _require(isinstance(artifacts, list), "artifacts must be a list")
        for item in cast("list[object]", artifacts):
            _require(isinstance(item, dict), "artifact entry must be object")
            entry = cast("dict[str, Any]", item)
            _require(
                set(entry) == {"sha256", "bytes", "name"},
                "artifact entry needs sha256, bytes and name only",
            )
            digest = entry.get("sha256")
            _require(
                isinstance(digest, str) and bool(HEX64.fullmatch(digest)),
                "artifact sha256 must be 64 hex characters",
            )
            size = entry.get("bytes")
            _require(
                _is_int(size) and int(cast("int", size)) >= 0, "artifact bytes invalid"
            )
            name = entry.get("name")
            _require(
                isinstance(name, str) and bool(name), "artifact name must be non-empty"
            )
    if "secret_refs" in record:
        refs = record.get("secret_refs")
        _require(isinstance(refs, list), "secret_refs must be a list")
        _require(
            all(
                isinstance(item, str) and bool(item)
                for item in cast("list[object]", refs)
            ),
            "secret_refs entries must be non-empty strings",
        )
    for key in (
        "terminal_digest",
        "env_digest",
        "image_digest",
        "package_digest",
        "workspace_snapshot",
    ):
        if key in record:
            _require(isinstance(record.get(key), str), f"{key} must be a string")
    if "recovered" in record:
        _require(isinstance(record.get("recovered"), bool), "recovered must be boolean")
    if "transcript" in record:
        transcript = record.get("transcript")
        _require(isinstance(transcript, list), "transcript must be a list")
        _require(
            all(isinstance(item, dict) for item in cast("list[object]", transcript)),
            "transcript entries must be objects",
        )
    if "generations" in record:
        generations = record.get("generations")
        _require(isinstance(generations, dict), "generations must be an object")
        for key, entry in cast("dict[str, object]", generations).items():
            _require(
                isinstance(key, str) and bool(key), "generation key must be non-empty"
            )
            _require(isinstance(entry, dict), "generation entry must be an object")
            item = cast("dict[str, object]", entry)
            _require(
                set(item) == {"id", "hash"}, "generation entry needs id and hash only"
            )
            _require(
                isinstance(item.get("id"), str) and bool(item.get("id")),
                "generation id invalid",
            )
            value = item.get("hash")
            _require(
                isinstance(value, str) and bool(HEX64.fullmatch(value)),
                "generation hash must be 64 hex characters",
            )
    if "runtime_controls" in record:
        controls = record.get("runtime_controls")
        _require(isinstance(controls, dict), "runtime_controls must be an object")
        control_map = cast("dict[str, object]", controls)
        _require(
            set(control_map) <= {"random_seed", "fixed_time_ms"},
            "runtime_controls has unexpected fields",
        )
        seed = control_map.get("random_seed")
        _require(
            seed is None or _is_int(seed),
            "runtime_controls.random_seed must be int or null",
        )
        fixed_time = control_map.get("fixed_time_ms")
        _require(
            fixed_time is None
            or (_is_int(fixed_time) and int(cast("int", fixed_time)) >= 0),
            "runtime_controls.fixed_time_ms must be non-negative int or null",
        )


def validate_journal_records(records: list[dict[str, object]]) -> None:
    """Validate sequence ordering, closed schema and causal parent links."""
    seen: dict[int, dict[str, object]] = {}
    spans: set[str] = set()
    for raw in records:
        validate_journal_dict(raw)
        seq = cast("int", raw["seq"])
        _require(seq not in seen, f"duplicate journal sequence {seq}")
        if seen:
            previous = max(seen)
            _require(seq > previous, "journal sequence must be strictly increasing")
        parent = raw.get("parent_seq")
        if parent is not None:
            parent_int = cast("int", parent)
            _require(
                parent_int in seen,
                f"parent_seq {parent_int} must refer to an earlier record",
            )
        span_id = raw.get("span_id")
        if isinstance(span_id, str):
            if raw.get("kind") == "intent":
                _require(span_id not in spans, f"duplicate intent span_id {span_id}")
                spans.add(span_id)
            elif raw.get("kind") == "outcome":
                _require(span_id in spans, f"outcome span_id {span_id} has no intent")
        seen[seq] = raw


@dataclass(frozen=True, slots=True)
class JournalRecord:
    """One immutable append-only journal record."""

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
    kind: str = "outcome"
    layer: int = 1
    span_id: str = ""
    parent_seq: int | None = None
    status: str = "ok"
    run_id: str | None = None
    args_redacted: dict[str, object] = field(default_factory=dict)
    args_digest: str = ""
    result_digest: str = ""
    output_digest: str | None = None
    generation: str = "gen-1"
    replay_mode: str = "none"
    fork_of_chat_session_id: str | None = None
    diverged: bool = False
    json_tool: str | None = None
    host_call_id: str | None = None
    request_id: str | None = None
    policy_decision: str = "allow"
    result_redacted: object = None
    error_redacted: dict[str, object] | None = None
    artifacts: tuple[dict[str, object], ...] = ()
    secret_refs: tuple[str, ...] = ()
    terminal_digest: str = ""
    env_digest: str = ""
    image_digest: str = ""
    package_digest: str = ""
    workspace_snapshot: str = ""
    recovered: bool = False
    transcript: tuple[dict[str, object], ...] = ()
    generations: dict[str, dict[str, str]] = field(default_factory=dict)
    runtime_controls: dict[str, int | None] = field(default_factory=dict)
    actor_chat_session_id: str = ""

    @property
    def action_id(self) -> str:
        """Return the stable action span id used by replay reports."""
        return self.span_id or f"a{self.seq}"

    def schema_tool(self) -> str:
        """Return the schema-safe tool name for this record."""
        if TOOL_PATTERN.fullmatch(self.canonical):
            return self.canonical
        return "terminal_unknown"

    def to_dict(self) -> dict[str, object]:
        """Serialize this record to the closed journal schema object."""
        actor_chat = self.actor_chat_session_id or self.chat_session_id
        actor_terminal: str | None = (
            self.terminal_id if ID_PATTERN.fullmatch(self.terminal_id) else None
        )
        safe_terminal = (
            self.terminal_id if ID_PATTERN.fullmatch(self.terminal_id) else "main"
        )
        data: dict[str, object] = {
            "schema": JOURNAL_SCHEMA,
            "seq": self.seq,
            "ts_ms": self.ts_ms,
            "chat_session_id": self.chat_session_id,
            "actor": {
                "chat_session_id": actor_chat,
                "terminal_id": actor_terminal,
            },
            "tool": self.schema_tool(),
            "terminal_id": safe_terminal,
            "run_id": self.run_id,
            "args_redacted": self.args_redacted,
            "args_digest": self.args_digest or sha256_json(self.args_redacted),
            "result_digest": self.result_digest or sha256_json(self.result_redacted),
            "output_digest": self.output_digest,
            "generation": self.generation or "gen-1",
            "replay_mode": self.replay_mode,
            "fork_of_chat_session_id": self.fork_of_chat_session_id,
            "diverged": self.diverged,
            "kind": self.kind,
            "layer": self.layer,
            "span_id": self.span_id or f"a{self.seq}",
            "parent_seq": self.parent_seq,
            "status": self.status,
            "outcome": self.outcome,
            "origin": self.origin,
            "json_tool": self.json_tool,
            "host_call_id": self.host_call_id,
            "request_id": self.request_id,
            "policy_decision": self.policy_decision,
            "result_redacted": self.result_redacted,
            "error_redacted": self.error_redacted,
            "detail": self.detail,
            "artifacts": [dict(item) for item in self.artifacts],
            "secret_refs": list(self.secret_refs),
            "terminal_digest": self.terminal_digest,
            "env_digest": self.env_digest,
            "image_digest": self.image_digest,
            "package_digest": self.package_digest,
            "workspace_snapshot": self.workspace_snapshot,
            "recovered": self.recovered,
            "transcript": [dict(item) for item in self.transcript],
            "generations": copy.deepcopy(self.generations),
            "runtime_controls": copy.deepcopy(self.runtime_controls),
        }
        validate_journal_dict(data)
        return data

    @classmethod
    def from_dict(cls, data: dict[str, object]) -> JournalRecord:
        """Parse one persisted schema-valid journal record."""
        validate_journal_dict(data)
        actor = cast("dict[str, object]", data["actor"])
        actor_terminal = actor.get("terminal_id")
        terminal_id = str(
            data.get("terminal_id")
            or (actor_terminal if isinstance(actor_terminal, str) else "main")
        )
        raw_artifacts = data.get("artifacts", [])
        artifacts = tuple(
            dict(cast("dict[str, object]", item))
            for item in cast("list[object]", raw_artifacts)
            if isinstance(item, dict)
        )
        raw_refs = data.get("secret_refs", [])
        refs = tuple(str(item) for item in cast("list[object]", raw_refs))
        raw_transcript = data.get("transcript", [])
        transcript = tuple(
            dict(cast("dict[str, object]", item))
            for item in cast("list[object]", raw_transcript)
            if isinstance(item, dict)
        )
        raw_generations = data.get("generations", {})
        generations: dict[str, dict[str, str]] = {}
        if isinstance(raw_generations, dict):
            for key, value in cast("dict[str, object]", raw_generations).items():
                if isinstance(value, dict):
                    generations[str(key)] = {
                        "id": str(cast("dict[str, object]", value).get("id", "")),
                        "hash": str(cast("dict[str, object]", value).get("hash", "")),
                    }
        raw_controls = data.get("runtime_controls", {})
        runtime_controls: dict[str, int | None] = {}
        if isinstance(raw_controls, dict):
            controls = cast("dict[str, object]", raw_controls)
            seed = controls.get("random_seed")
            fixed = controls.get("fixed_time_ms")
            runtime_controls = {
                "random_seed": seed
                if isinstance(seed, int) and not isinstance(seed, bool)
                else None,
                "fixed_time_ms": fixed
                if isinstance(fixed, int) and not isinstance(fixed, bool)
                else None,
            }
        tool = str(data.get("tool", ""))
        return cls(
            seq=int(cast("int", data["seq"])),
            ts_ms=int(cast("int", data["ts_ms"])),
            chat_session_id=str(data["chat_session_id"]),
            terminal_id=terminal_id,
            canonical=tool,
            outcome=str(data.get("outcome") or ""),
            origin=str(data.get("origin") or "automata"),
            detail=str(data.get("detail") or ""),
            arguments=canonical_json(data.get("args_redacted", {})),
            redacted=bool(data.get("policy_decision") == "redact"),
            kind=str(data.get("kind") or "outcome"),
            layer=int(cast("int", data.get("layer") or 1)),
            span_id=str(data.get("span_id") or f"a{data['seq']}"),
            parent_seq=(
                int(cast("int", data["parent_seq"]))
                if data.get("parent_seq") is not None
                else None
            ),
            status=str(data.get("status") or "ok"),
            run_id=(str(data["run_id"]) if data.get("run_id") is not None else None),
            args_redacted=cast("dict[str, object]", data.get("args_redacted", {})),
            args_digest=str(data.get("args_digest") or ""),
            result_digest=str(data.get("result_digest") or ""),
            output_digest=(
                str(data["output_digest"])
                if data.get("output_digest") is not None
                else None
            ),
            generation=str(data.get("generation") or "gen-1"),
            replay_mode=str(data.get("replay_mode") or "none"),
            fork_of_chat_session_id=(
                str(data["fork_of_chat_session_id"])
                if data.get("fork_of_chat_session_id") is not None
                else None
            ),
            diverged=bool(data.get("diverged", False)),
            json_tool=(
                str(data["json_tool"]) if data.get("json_tool") is not None else None
            ),
            host_call_id=(
                str(data["host_call_id"])
                if data.get("host_call_id") is not None
                else None
            ),
            request_id=(
                str(data["request_id"]) if data.get("request_id") is not None else None
            ),
            policy_decision=str(data.get("policy_decision") or "allow"),
            result_redacted=data.get("result_redacted"),
            error_redacted=cast("dict[str, object] | None", data.get("error_redacted")),
            artifacts=artifacts,
            secret_refs=refs,
            terminal_digest=str(data.get("terminal_digest") or ""),
            env_digest=str(data.get("env_digest") or ""),
            image_digest=str(data.get("image_digest") or ""),
            package_digest=str(data.get("package_digest") or ""),
            workspace_snapshot=str(data.get("workspace_snapshot") or ""),
            recovered=bool(data.get("recovered", False)),
            transcript=transcript,
            generations=generations,
            runtime_controls=runtime_controls,
            actor_chat_session_id=str(
                actor.get("chat_session_id") or data["chat_session_id"]
            ),
        )
