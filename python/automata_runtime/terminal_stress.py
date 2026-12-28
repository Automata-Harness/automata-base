# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: C901, D102, D103, D107, EM101, EM102, PLR0912, PLR0913, PLR0915, PLR2004, S101, S311, SLF001, TRY003
"""T-15 randomized terminal stress harness, tracing and invariant checks."""

from __future__ import annotations

import argparse
import contextlib
import copy
import hashlib
import json
import pathlib
import random
import shutil
import sys
import tempfile
import threading
import time
import tomllib
from dataclasses import dataclass, field
from typing import Any, cast

from automata_runtime.automata_api import AutomataToolError
from automata_runtime.automata_api_spec import MODULES, TOOLS_BY_CANONICAL
from automata_runtime.journal import canonical_json, validate_journal_records
from automata_runtime.repl_tools_generation import stage_snapshot
from automata_runtime.terminal_host import TerminalHost

SCHEMA = "automata.terminal-stress.v1"
RELOAD_SCHEMA = "automata.terminal-reload-stress.v1"


def as_dict(value: object) -> dict[str, object]:
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    assert isinstance(value, list)
    return cast("list[object]", value)


def as_int(value: object) -> int:
    assert isinstance(value, int)
    assert not isinstance(value, bool)
    return value


class TraceRecorder:
    """Structured sequence/cursor/event-id trace for one stress schedule."""

    def __init__(self, schedule_id: str, seed: int) -> None:
        self.schedule_id = schedule_id
        self.seed = seed
        self.seq = 0
        self.events: list[dict[str, object]] = []

    def record(
        self,
        kind: str,
        *,
        chat: str = "",
        terminal_id: str | None = None,
        cursor: str | None = None,
        event_id: int | None = None,
        run_id: str | None = None,
        generation: str | None = None,
        detail: dict[str, object] | None = None,
    ) -> dict[str, object]:
        self.seq += 1
        entry: dict[str, object] = {
            "trace_seq": self.seq,
            "kind": kind,
            "chat": chat,
            "terminal_id": terminal_id,
            "cursor": cursor,
            "event_id": event_id,
            "run_id": run_id,
            "generation": generation,
            "detail": copy.deepcopy(detail or {}),
        }
        self.events.append(entry)
        return entry

    def digest(self) -> str:
        payload = canonical_json(
            {
                "schedule_id": self.schedule_id,
                "seed": self.seed,
                "events": self.events,
            }
        )
        return hashlib.sha256(payload.encode("utf-8")).hexdigest()


@dataclass(slots=True)
class StressInvariantChecker:
    """Checks sequence, cursor, notification and snapshot invariants."""

    failures: list[str] = field(default_factory=list)
    last_delta_seq: dict[str, int] = field(default_factory=dict)
    delivered_ids: set[int] = field(default_factory=set)
    observed_runs: dict[str, set[str]] = field(default_factory=dict)

    def fail(self, message: str) -> None:
        self.failures.append(message)

    def _validate_delta_list(self, chat: str, deltas: list[dict[str, object]]) -> int:
        previous = 0
        for delta in deltas:
            seq = as_int(delta.get("seq"))
            if seq <= previous:
                self.fail(f"delta seq not strictly ordered for {chat}: {seq}")
            previous = seq
        return previous

    def observe_deltas(
        self, host: TerminalHost, chat: str, *, consume: bool = False
    ) -> list[dict[str, object]]:
        deltas = host.pending_deltas(chat)
        if deltas:
            first = as_int(deltas[0].get("seq"))
            previous = self.last_delta_seq.get(chat, 0)
            if first <= previous:
                self.fail(f"delta seq reused for {chat}: {first} after {previous}")
            self._validate_delta_list(chat, deltas)
            self.last_delta_seq[chat] = as_int(deltas[-1].get("seq"))
        if consume and deltas:
            consumed = host.pending_deltas(chat, consume=True)
            if consumed != deltas:
                self.fail(f"delta consume mismatch for {chat}")
            if host.pending_deltas(chat):
                self.fail(f"delta consume left pending events for {chat}")
        return deltas

    def observe_notifications(self, host: TerminalHost, caller: str) -> None:
        pending = host.notifications_for(caller)
        seen: set[int] = set()
        for event in pending:
            event_id = as_int(event.get("seq"))
            if event_id in seen:
                self.fail(f"duplicate pending notification {event_id} for {caller}")
            seen.add(event_id)
            payload = as_dict(event.get("payload"))
            if as_int(payload.get("event_id")) != event_id:
                self.fail(f"notification payload event_id mismatch {event_id}")

    def deliver(self, host: TerminalHost, caller: str) -> list[dict[str, object]]:
        delivered = host.deliver_notifications(caller)
        for event in delivered:
            event_id = as_int(event.get("seq"))
            if event_id in self.delivered_ids:
                self.fail(f"duplicate delivered notification {event_id}")
            self.delivered_ids.add(event_id)
            payload = as_dict(event.get("payload"))
            if payload.get("origin") != "terminal_host":
                self.fail(f"notification {event_id} missing origin")
        if host.notifications_for(caller):
            # Pending events may exist for another chat or a later queue.
            pass
        return delivered

    def check_host(
        self,
        host: TerminalHost,
        recorder: TraceRecorder,
        label: str,
        *,
        chat: str = "owner",
    ) -> None:
        try:
            validate_journal_records([record.to_dict() for record in host.journal])
        except Exception as error:  # noqa: BLE001 - reported invariant failure
            self.fail(f"{label}: journal invalid: {error}")
        for record in host.journal:
            if record.generations and set(record.generations) != {
                "config",
                "provider",
                "plugin",
                "tool",
                "environment",
            }:
                self.fail(f"{label}: incomplete generations on {record.action_id}")
        for chat_id, state in sorted(host._chats.items()):
            for terminal_id, session in sorted(state.terminals.items()):
                seqs = [as_int(event.get("seq")) for event in session.events]
                if seqs != list(range(1, len(seqs) + 1)):
                    self.fail(
                        f"{label}: non-contiguous events on {chat_id}/{terminal_id}: {seqs}"
                    )
                if session.event_seq != len(seqs):
                    self.fail(f"{label}: event_seq {session.event_seq} != {len(seqs)}")
                expected_cursor = f"c0:{session.event_seq}" if seqs else "c0"
                if session.cursor != expected_cursor:
                    self.fail(f"{label}: cursor {session.cursor} != {expected_cursor}")
                for event in session.events:
                    if event.get("cursor") != f"c0:{event.get('seq')}":
                        self.fail(f"{label}: event cursor mismatch on {terminal_id}")
                    recorder.record(
                        "terminal_event",
                        chat=chat_id,
                        terminal_id=terminal_id,
                        cursor=str(event.get("cursor")),
                        event_id=as_int(event.get("seq")),
                        run_id=cast("str | None", event.get("run_id")),
                        generation=host._generation,
                        detail={
                            "kind": event.get("kind"),
                            "state": session.state,
                        },
                    )
                run_ids = [str(run.get("run_id")) for run in session.runs]
                if len(run_ids) != len(set(run_ids)):
                    self.fail(
                        f"{label}: duplicate run summary on {chat_id}/{terminal_id}"
                    )
                if session.unread < 0:
                    self.fail(f"{label}: negative unread on {terminal_id}")
            self.observe_notifications(host, chat_id)
            self._validate_delta_list(chat_id, host.pending_deltas(chat_id))
            snapshot = host.snapshot(chat_id, generated_from="compaction")
            rows = [as_dict(item) for item in as_list(snapshot.get("terminals") or [])]
            if [str(row.get("id")) for row in rows] != sorted(state.terminals):
                self.fail(f"{label}: snapshot terminals mismatch for {chat_id}")
            pending_snapshot = as_list(snapshot.get("pending_notifications") or [])
            pending_live = [
                event
                for target, event in host._notification_recipients
                if target == chat_id and event.get("chat_session_id") == chat_id
            ]
            if canonical_json(pending_snapshot) != canonical_json(pending_live):
                self.fail(f"{label}: snapshot pending mismatch for {chat_id}")
            if snapshot.get("sequence") != host._journal_seq:
                self.fail(f"{label}: snapshot sequence mismatch")
            expected_catalog = sorted(
                set(TOOLS_BY_CANONICAL) | set(host._current_repl_tools().tools)
            )
            if snapshot.get("tool_catalog") != expected_catalog:
                self.fail(f"{label}: compaction tool catalog mismatch")
        recorder.record(
            "check",
            chat=chat,
            generation=host._generation,
            detail={"label": label, "failures": len(self.failures)},
        )


def _wait_for_state(
    host: TerminalHost, chat: str, terminal_id: str, state: str, timeout: float = 2.0
) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        session = host._chats[chat].terminals.get(terminal_id)
        if session is not None and session.state == state:
            return
        time.sleep(0.002)
    raise AssertionError(f"{terminal_id} never reached {state}")


def _wait_thread(thread: threading.Thread, timeout: float = 3.0) -> None:
    thread.join(timeout=timeout)
    if thread.is_alive():
        raise AssertionError("stress worker thread did not finish")


def _copy_state_dir(source: pathlib.Path, target: pathlib.Path) -> None:
    if target.exists():
        shutil.rmtree(target)
    shutil.copytree(source, target)


def _run_long_and_wait(
    host: TerminalHost,
    recorder: TraceRecorder,
    checker: StressInvariantChecker,
    *,
    chat: str,
    terminal_id: str,
    action: str = "interrupt",
    observer: bool = False,
) -> str:
    run = as_dict(
        host.call_json_tool(
            chat,
            "main",
            "terminal_run",
            {
                "id": terminal_id,
                "code": "while True:\n    pass",
                "timeout_ms": 5000,
            },
        )
    )
    run_id = str(run.get("run_id"))
    recorder.record(
        "run_start",
        chat=chat,
        terminal_id=terminal_id,
        cursor=cast("str | None", run.get("cursor")),
        run_id=run_id,
        generation=host._generation,
        detail={"state": run.get("state")},
    )
    if run.get("state") != "running":
        checker.fail(f"long run on {terminal_id} did not yield running: {run}")
    host.call_json_tool(chat, "main", "terminal_notify", {"id": terminal_id})
    if observer:
        host.call_json_tool("obs", "obs", "terminal_notify", {"id": terminal_id})
    if action == "interrupt":
        host.call_json_tool(chat, "main", "terminal_interrupt", {"id": terminal_id})
    else:
        host.call_json_tool(
            chat,
            "main",
            "terminal_terminate",
            {
                "id": terminal_id,
                "reason": "stress terminate",
                "transcript_ref": f"t-{terminal_id}",
            },
        )
    wait = as_dict(
        host.call_json_tool(
            chat,
            "main",
            "terminal_wait",
            {"id": terminal_id, "timeout_ms": 3000},
        )
    )
    recorder.record(
        "run_finish",
        chat=chat,
        terminal_id=terminal_id,
        cursor=cast("str | None", wait.get("cursor")),
        run_id=run_id,
        generation=host._generation,
        detail={"state": wait.get("state"), "met": wait.get("met")},
    )
    return run_id


def run_schedule(
    seed: int,
    *,
    schedule_id: str | None = None,
    base_dir: pathlib.Path | None = None,
) -> dict[str, object]:
    """Run one randomized schedule across compaction, resume and completion."""
    sid = schedule_id or f"s{seed}"
    rng = random.Random(seed)
    recorder = TraceRecorder(sid, seed)
    checker = StressInvariantChecker()
    operations: list[str] = []
    temp_ctx = tempfile.TemporaryDirectory(
        prefix=f"automata-stress-{seed}-", dir=base_dir
    )
    root = pathlib.Path(temp_ctx.name)
    ws = root / "ws"
    ws.mkdir()
    state = root / "state"
    stateful = seed % 10 == 0
    host = TerminalHost(
        ws,
        state_dir=state if stateful else None,
        workspaces={"owner": ws, "obs": ws},
        yield_ms=15,
        pending_notification_limit=3,
    )
    try:
        for terminal_id in ("alpha", "beta"):
            host.call_json_tool("owner", "main", "terminal_create", {"id": terminal_id})
        recorder.record("start", generation=host._generation)
        operations.append("create")
        begin = as_dict(host.begin_compaction("owner"))
        if begin.get("compacting") is not True:
            checker.fail("begin_compaction did not mark compacting")
        operations.append("begin_compaction")
        host.end_compaction("owner")
        operations.append("end_compaction")
        checker.check_host(host, recorder, "after-compaction", chat="owner")

        # A synchronous quick completion with notification and cursor read.
        target = rng.choice(["alpha", "beta"])
        marker = f"seed-{seed}-quick"
        quick = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_run",
                {"id": target, "code": f"print({marker!r})"},
            )
        )
        run_id = str(quick.get("run_id"))
        recorder.record(
            "quick_run",
            chat="owner",
            terminal_id=target,
            cursor=cast("str | None", quick.get("cursor")),
            run_id=run_id,
            generation=host._generation,
            detail={"state": quick.get("state")},
        )
        if quick.get("state") != "ok":
            checker.fail(f"quick run failed: {quick}")
        operations.append("quick_run")
        host.call_json_tool(
            "owner", "main", "terminal_notify", {"id": target, "run_id": run_id}
        )
        if rng.random() < 0.5:
            host.call_json_tool(
                "obs", "obs", "terminal_notify", {"id": target, "run_id": run_id}
            )
        operations.append("notify")
        read = as_dict(
            host.call_json_tool(
                "owner", "main", "terminal_read", {"id": target, "cursor": None}
            )
        )
        if marker not in str(read.get("text")):
            checker.fail(f"terminal_read missed marker {marker}: {read}")
        second_read = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_read",
                {"id": target, "cursor": read.get("cursor")},
            )
        )
        if str(second_read.get("text")):
            checker.fail("terminal_read duplicated already-read text")
        operations.append("read")
        if rng.random() < 0.6:
            checker.observe_deltas(host, "owner", consume=True)
            operations.append("consume_deltas")
        if rng.random() < 0.5:
            checker.deliver(host, "owner")
            operations.append("deliver_owner")
        if rng.random() < 0.5:
            checker.deliver(host, "obs")
            operations.append("deliver_obs")
        for _ in range(rng.randint(1, 3)):
            host.begin_compaction("owner")
            host.compaction_restore("owner")
            host.end_compaction("owner")
        operations.append("repeated_compaction")
        checker.check_host(host, recorder, "mid", chat="owner")

        concurrent = seed % 4 == 0
        if concurrent:
            results: dict[str, dict[str, object]] = {}

            def run_long(terminal_id: str) -> None:
                results[terminal_id] = as_dict(
                    host.call_json_tool(
                        "owner",
                        "main",
                        "terminal_run",
                        {
                            "id": terminal_id,
                            "code": "while True:\n    pass",
                            "timeout_ms": 5000,
                        },
                    )
                )

            threads = [
                threading.Thread(target=run_long, args=("alpha",)),
                threading.Thread(target=run_long, args=("beta",)),
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                _wait_thread(thread)
            for terminal_id in ("alpha", "beta"):
                if results[terminal_id].get("state") != "running":
                    checker.fail(f"concurrent run not running: {results[terminal_id]}")
                host.call_json_tool(
                    "owner", "main", "terminal_notify", {"id": terminal_id}
                )
            for terminal_id in ("alpha", "beta"):
                host.call_json_tool(
                    "owner", "main", "terminal_interrupt", {"id": terminal_id}
                )
                host.call_json_tool(
                    "owner",
                    "main",
                    "terminal_wait",
                    {"id": terminal_id, "timeout_ms": 3000},
                )
            operations.append("concurrent_completion")
            checker.check_host(host, recorder, "after-concurrent", chat="owner")

        restart_kind = "none"
        if stateful and (seed // 10) % 2 == 0:
            restart_kind = "crash_running"
            host.call_json_tool("owner", "main", "terminal_create", {"id": "gamma"})
            long_run = as_dict(
                host.call_json_tool(
                    "owner",
                    "main",
                    "terminal_run",
                    {
                        "id": "gamma",
                        "code": "while True:\n    pass",
                        "timeout_ms": 5000,
                    },
                )
            )
            if long_run.get("state") != "running":
                checker.fail("crash schedule run did not yield running")
            host.call_json_tool("owner", "main", "terminal_notify", {"id": "gamma"})
            host.begin_compaction("owner")
            crash_state = root / "crash-state"
            _copy_state_dir(state, crash_state)
            host.call_json_tool("owner", "main", "terminal_interrupt", {"id": "gamma"})
            host.call_json_tool(
                "owner",
                "main",
                "terminal_wait",
                {"id": "gamma", "timeout_ms": 3000},
            )
            host.close()
            host = TerminalHost(
                ws,
                state_dir=crash_state,
                workspaces={"owner": ws, "obs": ws},
                yield_ms=15,
                pending_notification_limit=3,
            )
            snap = as_dict(host.snapshot("owner", generated_from="compaction"))
            if snap.get("compacting") is not True:
                checker.fail("compaction flag lost across crash reload")
            rows = {
                str(as_dict(row).get("id")): as_dict(row)
                for row in as_list(snap.get("terminals") or [])
            }
            if rows.get("gamma", {}).get("state") != "interrupted":
                checker.fail("running terminal not interrupted on reload")
            if not host.notifications_for("owner"):
                checker.fail("active subscription got no interrupted notification")
            operations.append("crash_reload")
        elif stateful:
            restart_kind = "clean_reload"
            host.begin_compaction("owner")
            host.close()
            host = TerminalHost(
                ws,
                state_dir=state,
                workspaces={"owner": ws, "obs": ws},
                yield_ms=15,
                pending_notification_limit=3,
            )
            snap = as_dict(host.snapshot("owner", generated_from="compaction"))
            if snap.get("compacting") is not True:
                checker.fail("compaction flag lost across clean reload")
            if not any(
                as_dict(row).get("state") == "interrupted"
                for row in as_list(snap.get("terminals") or [])
            ):
                checker.fail("clean reload did not interrupt live terminals")
            operations.append("clean_reload")
        if restart_kind != "none":
            host.call_json_tool("owner", "main", "terminal_create", {"id": "post"})
            post = as_dict(
                host.call_json_tool(
                    "owner",
                    "main",
                    "terminal_run",
                    {"id": "post", "code": "print('post-reload')"},
                )
            )
            if post.get("state") != "ok":
                checker.fail(f"post-reload run failed: {post}")
            operations.append("post_reload_run")

        checker.check_host(host, recorder, "final", chat="owner")
        checker.observe_deltas(host, "owner", consume=True)
        checker.observe_deltas(host, "obs", consume=True)
        for caller in ("owner", "obs"):
            delivered = checker.deliver(host, caller)
            recorder.record(
                "deliver",
                chat=caller,
                detail={"count": len(delivered)},
            )
            if checker.deliver(host, caller):
                checker.fail(f"duplicate delivery for {caller}")
        snapshot = as_dict(host.snapshot("owner"))
        recorder.record(
            "final_snapshot",
            chat="owner",
            generation=host._generation,
            detail={
                "terminals": [
                    {
                        "id": as_dict(row).get("id"),
                        "state": as_dict(row).get("state"),
                        "unread": as_dict(row).get("unread"),
                    }
                    for row in as_list(snapshot.get("terminals") or [])
                ],
                "pending_notifications": len(
                    as_list(snapshot.get("pending_notifications") or [])
                ),
            },
        )
    except BaseException as error:  # noqa: BLE001 - captured in trace
        checker.fail(f"exception: {type(error).__name__}: {error}")
    finally:
        try:
            host.close()
        finally:
            temp_ctx.cleanup()
    result: dict[str, object] = {
        "schema": SCHEMA,
        "schedule_id": sid,
        "seed": seed,
        "operations": operations,
        "failures": checker.failures,
        "trace_digest": recorder.digest(),
        "trace_event_count": len(recorder.events),
        "trace": recorder.events,
    }
    return result


class ReloadStageError(RuntimeError):
    """Typed failure for a staged reload that must leave old generation."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message


@dataclass(slots=True)
class StagedReload:
    """One immutable staged reload candidate; not visible until commit."""

    config_text: str | None = None
    provider_text: str | None = None
    package_descriptors: list[dict[str, object]] | None = None
    packages: dict[str, Any] | None = None
    permissions: dict[str, object] | None = None


class ReloadController:
    """Atomic staged generation swaps for T-15 reload-under-load stress."""

    def __init__(self, workspace_root: pathlib.Path) -> None:
        self.workspace_root = workspace_root
        self.host: TerminalHost | None = None
        self.lock = threading.RLock()
        self.policy: dict[str, object] = {
            "deny_writes": False,
            "deny_write_paths": [],
            "deny_read_paths": [],
        }
        self.generation_number = 0
        self.retired_packages: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, object]] = []

    def attach(self, host: TerminalHost) -> None:
        self.host = host
        self.lock = host._lock

    def authorize(self, action: str, relative: str) -> None:
        with self.lock:
            if action in {"fs.write", "fs.edit", "fs.delete"}:
                if self.policy.get("deny_writes"):
                    raise AutomataToolError(
                        "permission.denied",
                        f"{action} on {relative} denied by current generation",
                    )
                denied_writes = [
                    str(item)
                    for item in as_list(self.policy.get("deny_write_paths") or [])
                ]
                if relative in denied_writes:
                    raise AutomataToolError(
                        "permission.denied",
                        f"{action} on {relative} denied by current generation",
                    )
            if action in {"fs.read", "fs.list", "fs.stat"}:
                denied_reads = [
                    str(item)
                    for item in as_list(self.policy.get("deny_read_paths") or [])
                ]
                if relative in denied_reads:
                    raise AutomataToolError(
                        "permission.denied",
                        f"{action} on {relative} denied by current generation",
                    )

    def _validate_descriptors(self, descriptors: object) -> list[dict[str, object]]:
        if not isinstance(descriptors, list) or not descriptors:
            raise ReloadStageError(
                "plugin.invalid_manifest",
                "package descriptors must be a non-empty list",
            )
        validated: list[dict[str, object]] = []
        for raw in descriptors:
            if not isinstance(raw, dict):
                raise ReloadStageError(
                    "plugin.invalid_manifest", "package descriptor must be an object"
                )
            package = as_dict(raw)
            namespace = package.get("namespace")
            directory = package.get("directory")
            tools = package.get("tools")
            if not isinstance(namespace, str) or namespace not in MODULES:
                raise ReloadStageError(
                    "plugin.invalid_manifest", f"invalid namespace {namespace!r}"
                )
            if not isinstance(directory, str) or not pathlib.Path(directory).is_dir():
                raise ReloadStageError(
                    "plugin.invalid_manifest",
                    f"missing package directory {directory!r}",
                )
            if not isinstance(tools, list) or not tools:
                raise ReloadStageError(
                    "plugin.invalid_manifest", "package needs a non-empty tools list"
                )
            for item in tools:
                if not isinstance(item, dict):
                    raise ReloadStageError(
                        "plugin.invalid_manifest", "tool entry must be an object"
                    )
                tool = as_dict(item)
                for key in ("name", "module", "attribute"):
                    if not isinstance(tool.get(key), str) or not tool.get(key):
                        raise ReloadStageError(
                            "plugin.invalid_manifest", f"tool missing {key}"
                        )
            validated.append(copy.deepcopy(package))
        return validated

    @staticmethod
    def _close_packages(packages: dict[str, Any]) -> None:
        for package in packages.values():
            tools = getattr(package, "tools", {})
            if not isinstance(tools, dict):
                continue
            for tool in cast("dict[str, object]", tools).values():
                worker = getattr(tool, "_worker", None)
                if worker is not None:
                    with contextlib.suppress(Exception):
                        worker._close()

    def stage(
        self,
        *,
        config_text: str | None = None,
        provider_text: str | None = None,
        package_descriptors: list[dict[str, object]] | None = None,
        permissions: dict[str, object] | None = None,
    ) -> StagedReload:
        if config_text is not None:
            try:
                tomllib.loads(config_text)
            except tomllib.TOMLDecodeError as error:
                raise ReloadStageError(
                    "config.invalid", f"config.toml: {error}"
                ) from error
        if provider_text is not None:
            try:
                tomllib.loads(provider_text)
            except tomllib.TOMLDecodeError as error:
                raise ReloadStageError(
                    "provider.invalid", f"providers.toml: {error}"
                ) from error
        staged_packages: dict[str, Any] | None = None
        validated: list[dict[str, object]] | None = None
        if package_descriptors is not None:
            validated = self._validate_descriptors(package_descriptors)
            host = self.host
            if host is None:
                raise ReloadStageError("generation.not_ready", "host not attached")
            try:
                staged_packages = host._build_packages(
                    copy.deepcopy(validated), self.workspace_root.resolve()
                )
            except Exception as error:
                raise ReloadStageError(
                    "plugin.stage_failed",
                    f"{type(error).__name__}: {error}",
                ) from error
            expected_namespaces = {str(item.get("namespace")) for item in validated}
            if not expected_namespaces <= set(staged_packages):
                self._close_packages(staged_packages)
                raise ReloadStageError(
                    "plugin.stage_failed",
                    "staged package did not bind every requested namespace",
                )
        if permissions is not None:
            allowed = {"deny_writes", "deny_write_paths", "deny_read_paths"}
            if set(permissions) - allowed:
                raise ReloadStageError(
                    "permission.invalid", "unknown permission policy field"
                )
        return StagedReload(
            config_text=config_text,
            provider_text=provider_text,
            package_descriptors=validated,
            packages=staged_packages,
            permissions=copy.deepcopy(permissions) if permissions is not None else None,
        )

    def commit(self, stage: StagedReload) -> dict[str, object]:
        host = self.host
        if host is None:
            raise ReloadStageError("generation.not_ready", "host not attached")
        with self.lock:
            old_config = None
            old_provider = None
            config_path = self.workspace_root / ".automata" / "config.toml"
            provider_path = self.workspace_root / ".automata" / "providers.toml"
            if stage.config_text is not None and config_path.is_file():
                old_config = config_path.read_bytes()
            if stage.provider_text is not None and provider_path.is_file():
                old_provider = provider_path.read_bytes()
            old_packages: Any = (
                host._packages_by_root.get(str(host.workspace_root.resolve()))
                or host._packages
            )
            old_snapshot = host._repl_tools_snapshot
            old_descriptors = copy.deepcopy(host._package_descriptors)
            old_generation = host._generation
            old_policy = copy.deepcopy(self.policy)
            try:
                config_path.parent.mkdir(parents=True, exist_ok=True)
                for path, text in (
                    (config_path, stage.config_text),
                    (provider_path, stage.provider_text),
                ):
                    if text is None:
                        continue
                    temporary = path.with_name(path.name + ".reload.tmp")
                    temporary.write_text(text, encoding="utf-8")
                    temporary.replace(path)
                if stage.package_descriptors is not None and stage.packages is not None:
                    new_snapshot = stage_snapshot(
                        copy.deepcopy(stage.package_descriptors),
                        workspace_root=host.workspace_root,
                        session_dir=host.session_dir,
                        generation=old_snapshot.generation + 1,
                        previous=old_snapshot,
                        strict=False,
                        trusted=host._repl_tools_trusted,
                    )
                    self._close_packages(stage.packages)
                    host._package_descriptors = copy.deepcopy(stage.package_descriptors)
                    host._repl_tools_snapshot = new_snapshot
                    host._packages = new_snapshot.packages
                    host._packages_by_root = {
                        str(host.workspace_root.resolve()): new_snapshot.packages
                    }
                    host._package_generation_cache = None
                    host._generation = host._compute_generation()
                    if old_packages is not None:
                        self.retired_packages.append(old_packages)
                if stage.permissions is not None:
                    self.policy = copy.deepcopy(stage.permissions)
                self.generation_number += 1
                self.diagnostics.append(
                    {
                        "event": "generation.committed",
                        "generation": self.generation_number,
                        "host_generation": host._generation,
                        "components": copy.deepcopy(host._generation_components()),
                    }
                )
                return {
                    "generation": self.generation_number,
                    "old_host_generation": old_generation,
                    "host_generation": host._generation,
                    "components": copy.deepcopy(host._generation_components()),
                }
            except Exception:
                host._package_descriptors = old_descriptors
                host._repl_tools_snapshot = old_snapshot
                if old_packages is not None:
                    host._packages = old_packages
                    host._packages_by_root = {
                        str(host.workspace_root.resolve()): old_packages
                    }
                host._generation = old_generation
                host._package_generation_cache = None
                self.policy = old_policy
                if old_config is not None:
                    config_path.write_bytes(old_config)
                if old_provider is not None:
                    provider_path.write_bytes(old_provider)
                raise

    def close_retired(self) -> None:
        with self.lock:
            retired = self.retired_packages
            self.retired_packages = []
        for packages in retired:
            self._close_packages(packages)


def _wait_for_file(path: pathlib.Path, timeout: float = 5.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            return
        time.sleep(0.002)
    raise AssertionError(f"stress file {path} was not created")


def _reload_package(
    root: pathlib.Path,
    seed: int,
    version: str,
    *,
    broken: str | None = None,
) -> list[dict[str, object]]:
    package = root / f"reload-{version}-{seed}"
    package.mkdir(parents=True, exist_ok=True)
    module = f"reload_{version}_{seed}"
    if broken == "syntax":
        (package / f"{module}.py").write_text(
            "def list_items(:\n    return {}\n", encoding="utf-8"
        )
    elif broken == "import":
        (package / f"{module}.py").write_text(
            "raise RuntimeError('broken import')\n", encoding="utf-8"
        )
    else:
        (package / f"{module}.py").write_text(
            "import os, pathlib, time\n"
            "def list_items():\n"
            f"    return {{'items': [], 'version': {version!r}}}\n"
            "def show_item(item_id):\n"
            "    root = pathlib.Path(os.environ['AUTOMATA_WORKSPACE_ROOT'])\n"
            "    (root / 'slow.ready').write_text('ready', encoding='utf-8')\n"
            "    deadline = time.monotonic() + 5.0\n"
            "    while not (root / 'slow.go').exists():\n"
            "        if time.monotonic() >= deadline:\n"
            "            raise RuntimeError('slow timeout')\n"
            "        time.sleep(0.002)\n"
            f"    return {{'version': {version!r}, 'item_id': item_id}}\n",
            encoding="utf-8",
        )
    tools: list[dict[str, object]] = []
    if broken is None:
        tools = [
            {
                "name": "list_items",
                "module": module,
                "attribute": "list_items",
                "description": "reload fixture version",
            },
            {
                "name": "show_item",
                "module": module,
                "attribute": "show_item",
                "description": "reload fixture slow call",
            },
        ]
    else:
        tools = [
            {
                "name": "list_items",
                "module": module,
                "attribute": "list_items",
                "description": "broken reload fixture",
            }
        ]
    return [
        {
            "name": "todo",
            "namespace": "todo",
            "description": f"reload fixture {version}",
            "directory": str(package.resolve()),
            "permissions": {
                "filesystem": [{"access": "write", "path": "."}],
                "network": False,
                "subprocess": False,
            },
            "tools": tools,
        }
    ]


def run_reload_schedule(
    seed: int,
    *,
    schedule_id: str | None = None,
    base_dir: pathlib.Path | None = None,
) -> dict[str, object]:
    """Run one randomized reload-under-load schedule across generation swaps."""
    sid = schedule_id or f"r{seed}"
    recorder = TraceRecorder(sid, seed)
    failures: list[str] = []
    operations: list[str] = []
    temp_ctx = tempfile.TemporaryDirectory(
        prefix=f"automata-reload-{seed}-", dir=base_dir, ignore_cleanup_errors=True
    )
    root = pathlib.Path(temp_ctx.name)
    ws = root / "ws"
    (ws / ".automata").mkdir(parents=True)
    (ws / ".automata" / "config.toml").write_text(
        f"model = 'v1-{seed}'\n", encoding="utf-8"
    )
    (ws / ".automata" / "providers.toml").write_text(
        f"provider = 'v1-{seed}'\n", encoding="utf-8"
    )
    state = root / "state"
    controller = ReloadController(ws)
    host = TerminalHost(
        ws,
        state_dir=state,
        workspaces={"owner": ws, "obs": ws},
        yield_ms=0,
        packages=_reload_package(root, seed, "v1"),
        authorize=controller.authorize,
        pending_notification_limit=8,
    )
    controller.attach(host)
    module_names: list[str] = [f"reload_v1_{seed}", f"reload_v2_{seed}"]
    try:
        host.call_json_tool("owner", "main", "terminal_create", {"id": "alpha"})
        host.call_json_tool("owner", "main", "terminal_create", {"id": "beta"})
        initial_write = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_run",
                {"id": "beta", "code": "automata.fs.write('allowed.txt', 'before')"},
            )
        )
        if initial_write.get("state") != "ok":
            failures.append(f"initial allowed write failed: {initial_write}")
        old_components = copy.deepcopy(host._generation_components())
        old_generation = host._generation
        operations.append("initial")
        host.begin_compaction("owner")
        operations.append("begin_compaction")

        # A failed plugin/tool stage must leave the old generation callable.
        broken_kind = (
            "manifest" if seed % 3 == 0 else ("syntax" if seed % 3 == 1 else "import")
        )
        broken_descriptors = (
            [{"namespace": "todo", "directory": str(root), "tools": []}]
            if broken_kind == "manifest"
            else _reload_package(root, seed, "broken", broken=broken_kind)
        )
        try:
            controller.stage(package_descriptors=broken_descriptors)
            failures.append("failed stage unexpectedly succeeded")
        except ReloadStageError as error:
            recorder.record(
                "stage_failed",
                chat="owner",
                generation=old_generation,
                detail={"code": error.code, "kind": broken_kind},
            )
        if host._generation != old_generation:
            failures.append("failed stage changed committed generation")
        old_version = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_run",
                {"id": "beta", "code": "automata.todo.list_items()"},
            )
        )
        if "v1" not in str(old_version.get("last_expression")) + str(
            old_version.get("stdout_text")
        ):
            failures.append(f"old tool unavailable after failed stage: {old_version}")
        operations.append("failed_stage")

        slow_result: dict[str, object] = {}

        def run_slow() -> None:
            slow_result.update(
                as_dict(
                    host.call_json_tool(
                        "owner",
                        "main",
                        "terminal_run",
                        {
                            "id": "alpha",
                            "code": "automata.todo.show_item('old')",
                        },
                    )
                )
            )

        slow_thread = threading.Thread(target=run_slow)
        slow_thread.start()
        _wait_for_file(ws / "slow.ready")
        slow_status = as_dict(
            host.call_json_tool("owner", "main", "terminal_status", {"id": "alpha"})
        )
        if slow_status.get("state") != "running":
            failures.append(f"slow run not running: {slow_status}")
        operations.append("slow_old_call")
        old_spans = {
            record.span_id
            for record in host.journal
            if record.chat_session_id == "owner"
        }
        recorder.record(
            "slow_started",
            chat="owner",
            terminal_id="alpha",
            run_id=cast("str | None", slow_status.get("active_run_id")),
            generation=old_generation,
        )

        config_text = f"model = 'v2-{seed}'\nreload = 2\n" if seed % 2 == 0 else None
        provider_text = (
            f"provider = 'v2-{seed}'\nreload = 2\n" if seed % 3 != 0 else None
        )
        if config_text is None and provider_text is None:
            config_text = f"model = 'v2-{seed}'\nreload = 2\n"
        new_descriptors = _reload_package(root, seed, "v2")
        policy: dict[str, object] = (
            {"deny_writes": True, "deny_write_paths": [], "deny_read_paths": []}
            if seed % 2 == 0
            else {
                "deny_writes": False,
                "deny_write_paths": ["allowed.txt"],
                "deny_read_paths": [],
            }
        )
        staged = controller.stage(
            config_text=config_text,
            provider_text=provider_text,
            package_descriptors=new_descriptors,
            permissions=policy,
        )
        committed = controller.commit(staged)
        new_components = copy.deepcopy(host._generation_components())
        new_generation = host._generation
        if new_generation == old_generation:
            failures.append("plugin commit did not change host generation")
        if config_text is not None and (
            new_components["config"]["hash"] == old_components["config"]["hash"]
        ):
            failures.append("config component did not change")
        if provider_text is not None and (
            new_components["provider"]["hash"] == old_components["provider"]["hash"]
        ):
            failures.append("provider component did not change")
        if new_components["plugin"]["hash"] == old_components["plugin"]["hash"]:
            failures.append("plugin component did not change")
        operations.append("commit_generation")
        recorder.record(
            "generation_committed",
            chat="owner",
            generation=new_generation,
            detail={"commit": committed},
        )
        commit_seq = host._journal_seq

        # New calls use the committed generation while the old call drains.
        new_call = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_run",
                {"id": "beta", "code": "automata.todo.list_items()"},
            )
        )
        if "v2" not in str(new_call.get("last_expression")) + str(
            new_call.get("stdout_text")
        ):
            failures.append(f"new tool generation not used: {new_call}")
        denied = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_run",
                {"id": "beta", "code": "automata.fs.write('allowed.txt', 'after')"},
            )
        )
        if denied.get("state") != "error" or "permission.denied" not in str(
            denied.get("exception")
        ):
            failures.append(f"tightened permission not enforced: {denied}")
        if (ws / "allowed.txt").read_text(encoding="utf-8") != "before":
            failures.append("denied write mutated workspace")
        host.call_json_tool("obs", "obs", "terminal_notify", {"id": "alpha"})
        snapshot = as_dict(host.snapshot("owner", generated_from="compaction"))
        rows = {
            str(as_dict(row).get("id")): as_dict(row)
            for row in as_list(snapshot.get("terminals") or [])
        }
        if rows.get("alpha", {}).get("state") != "running":
            failures.append("old call not still running at compaction snapshot")
        operations.append("new_call_and_permission")
        recorder.record(
            "new_call",
            chat="owner",
            terminal_id="beta",
            run_id=cast("str | None", new_call.get("run_id")),
            generation=new_generation,
            detail={"denied_state": denied.get("state")},
        )

        (ws / "slow.go").write_text("go", encoding="utf-8")
        _wait_thread(slow_thread, timeout=5.0)
        old_run = as_dict(slow_result)
        if old_run.get("state") != "ok" or "v1" not in str(
            old_run.get("last_expression")
        ):
            failures.append(f"old in-flight call did not finish on v1: {old_run}")
        controller.close_retired()
        operations.append("drain_old")
        post_old = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_run",
                {"id": "alpha", "code": "automata.todo.list_items()"},
            )
        )
        if "v2" not in str(post_old.get("last_expression")) + str(
            post_old.get("stdout_text")
        ):
            failures.append(f"same terminal did not use new tool: {post_old}")

        # Journal generations must be coherent: old spans keep old components,
        # new actions carry the new committed components.
        for record in host.journal:
            gens = record.generations
            if record.span_id in old_spans:
                if gens.get("plugin") != old_components["plugin"]:
                    failures.append(
                        f"old span {record.span_id} mixed plugin generation"
                    )
                if gens.get("config") != old_components["config"]:
                    failures.append(
                        f"old span {record.span_id} mixed config generation"
                    )
            elif record.seq > commit_seq:
                if gens.get("plugin") != new_components["plugin"]:
                    failures.append(
                        f"new record {record.span_id} has stale plugin generation"
                    )
                if gens.get("config") != new_components["config"]:
                    failures.append(
                        f"new record {record.span_id} has stale config generation"
                    )

        if seed % 5 == 0:
            host.call_json_tool("owner", "main", "terminal_create", {"id": "gamma"})
            crash_run: dict[str, object] = {}

            def run_crash_loop() -> None:
                crash_run.update(
                    as_dict(
                        host.call_json_tool(
                            "owner",
                            "main",
                            "terminal_run",
                            {
                                "id": "gamma",
                                "code": "while True:\n    pass",
                                "timeout_ms": 5000,
                            },
                        )
                    )
                )

            crash_thread = threading.Thread(target=run_crash_loop)
            crash_thread.start()
            _wait_for_state(host, "owner", "gamma", "running")
            host.call_json_tool("owner", "main", "terminal_notify", {"id": "gamma"})
            crash_state = root / "crash-state"
            _copy_state_dir(state, crash_state)
            host.call_json_tool("owner", "main", "terminal_interrupt", {"id": "gamma"})
            _wait_thread(crash_thread, timeout=5.0)
            host.close()
            host = TerminalHost(
                ws,
                state_dir=crash_state,
                workspaces={"owner": ws, "obs": ws},
                yield_ms=0,
                packages=new_descriptors,
                authorize=controller.authorize,
                pending_notification_limit=8,
            )
            controller.attach(host)
            resumed = as_dict(host.snapshot("owner", generated_from="compaction"))
            resumed_rows = {
                str(as_dict(row).get("id")): as_dict(row)
                for row in as_list(resumed.get("terminals") or [])
            }
            if resumed_rows.get("gamma", {}).get("state") != "interrupted":
                failures.append("reload crash terminal not interrupted")
            if resumed.get("compacting") is not True:
                failures.append("compaction flag lost across reload")
            host.call_json_tool("owner", "main", "terminal_create", {"id": "post"})
            post_reload = as_dict(
                host.call_json_tool(
                    "owner",
                    "main",
                    "terminal_run",
                    {"id": "post", "code": "automata.todo.list_items()"},
                )
            )
            if "v2" not in str(post_reload.get("last_expression")) + str(
                post_reload.get("stdout_text")
            ):
                failures.append(f"post-reload tool generation wrong: {post_reload}")
            operations.append("crash_reload")
        else:
            host.end_compaction("owner")
            operations.append("end_compaction")

        snapshot = as_dict(host.snapshot("owner"))
        recorder.record(
            "final",
            chat="owner",
            generation=host._generation,
            detail={
                "terminals": [
                    {
                        "id": as_dict(row).get("id"),
                        "state": as_dict(row).get("state"),
                    }
                    for row in as_list(snapshot.get("terminals") or [])
                ],
                "generation_number": controller.generation_number,
                "operations": operations,
            },
        )
    except BaseException as error:  # noqa: BLE001 - captured in trace
        failures.append(f"exception: {type(error).__name__}: {error}")
    finally:
        try:
            controller.close_retired()
            host.close()
        finally:
            for module_name in module_names:
                sys.modules.pop(module_name, None)
            temp_ctx.cleanup()
    return {
        "schema": RELOAD_SCHEMA,
        "schedule_id": sid,
        "seed": seed,
        "operations": operations,
        "failures": failures,
        "trace_digest": recorder.digest(),
        "trace_event_count": len(recorder.events),
        "trace": recorder.events,
    }


def run_stress(
    schedules: int,
    *,
    start_seed: int = 0,
    base_dir: pathlib.Path | None = None,
    trace_out: pathlib.Path | None = None,
    sample_out: pathlib.Path | None = None,
) -> dict[str, object]:
    """Run many randomized schedules and optionally archive traces."""
    failures: list[dict[str, object]] = []
    summaries: list[dict[str, object]] = []
    trace_handle = None
    if trace_out is not None:
        trace_out.parent.mkdir(parents=True, exist_ok=True)
        trace_handle = trace_out.open("w", encoding="utf-8")
    try:
        for offset in range(schedules):
            seed = start_seed + offset
            result = run_schedule(seed, schedule_id=f"s{seed}", base_dir=base_dir)
            summary = {
                "schedule_id": result["schedule_id"],
                "seed": seed,
                "operations": result["operations"],
                "failures": result["failures"],
                "trace_digest": result["trace_digest"],
                "trace_event_count": result["trace_event_count"],
            }
            summaries.append(summary)
            if trace_handle is not None:
                trace_handle.write(canonical_json(result) + "\n")
            if result["failures"]:
                failures.append(result)
            if sample_out is not None and offset == 0:
                sample_out.parent.mkdir(parents=True, exist_ok=True)
                sample_out.write_text(
                    json.dumps(result, sort_keys=True, indent=2) + "\n",
                    encoding="utf-8",
                )
    finally:
        if trace_handle is not None:
            trace_handle.close()
    return {
        "schema": SCHEMA,
        "schedules": schedules,
        "start_seed": start_seed,
        "passed": schedules - len(failures),
        "failed": len(failures),
        "failures": failures,
        "summaries": summaries,
    }


def run_reload_stress(
    schedules: int,
    *,
    start_seed: int = 0,
    base_dir: pathlib.Path | None = None,
    trace_out: pathlib.Path | None = None,
    sample_out: pathlib.Path | None = None,
) -> dict[str, object]:
    """Run randomized reload-under-load schedules and archive traces."""
    failures: list[dict[str, object]] = []
    summaries: list[dict[str, object]] = []
    trace_handle = None
    if trace_out is not None:
        trace_out.parent.mkdir(parents=True, exist_ok=True)
        trace_handle = trace_out.open("w", encoding="utf-8")
    try:
        for offset in range(schedules):
            seed = start_seed + offset
            result = run_reload_schedule(
                seed, schedule_id=f"r{seed}", base_dir=base_dir
            )
            summary = {
                "schedule_id": result["schedule_id"],
                "seed": seed,
                "operations": result["operations"],
                "failures": result["failures"],
                "trace_digest": result["trace_digest"],
                "trace_event_count": result["trace_event_count"],
            }
            summaries.append(summary)
            if trace_handle is not None:
                trace_handle.write(canonical_json(result) + "\n")
            if result["failures"]:
                failures.append(result)
            if sample_out is not None and offset == 0:
                sample_out.parent.mkdir(parents=True, exist_ok=True)
                sample_out.write_text(
                    json.dumps(result, sort_keys=True, indent=2) + "\n",
                    encoding="utf-8",
                )
    finally:
        if trace_handle is not None:
            trace_handle.close()
    return {
        "schema": RELOAD_SCHEMA,
        "schedules": schedules,
        "start_seed": start_seed,
        "passed": schedules - len(failures),
        "failed": len(failures),
        "failures": failures,
        "summaries": summaries,
    }


def main(argv: list[str] | None = None) -> int:
    """CLI for randomized terminal and reload stress schedules."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--schedules", type=int, default=1000)
    parser.add_argument("--reload-schedules", type=int, default=0)
    parser.add_argument("--start-seed", type=int, default=0)
    parser.add_argument("--trace-out", type=pathlib.Path)
    parser.add_argument("--reload-trace-out", type=pathlib.Path)
    parser.add_argument("--sample-out", type=pathlib.Path)
    parser.add_argument("--reload-sample-out", type=pathlib.Path)
    parser.add_argument("--summary-out", type=pathlib.Path)
    parser.add_argument("--fail-fast", action="store_true")
    args = parser.parse_args(argv)
    result = run_stress(
        args.schedules,
        start_seed=args.start_seed,
        trace_out=args.trace_out,
        sample_out=args.sample_out,
    )
    reload_result: dict[str, object] = {
        "schema": RELOAD_SCHEMA,
        "schedules": 0,
        "passed": 0,
        "failed": 0,
        "failures": [],
        "summaries": [],
    }
    if args.reload_schedules > 0:
        reload_result = run_reload_stress(
            args.reload_schedules,
            start_seed=args.start_seed,
            trace_out=args.reload_trace_out,
            sample_out=args.reload_sample_out,
        )
    total_failed = int(str(result["failed"])) + int(str(reload_result["failed"]))
    summary = {
        "schema": SCHEMA,
        "schedules": result["schedules"],
        "start_seed": result["start_seed"],
        "passed": result["passed"],
        "failed": result["failed"],
        "failures": (
            as_list(result["failures"])[:5] if args.fail_fast else result["failures"]
        ),
        "trace_digests": [
            as_dict(item)["trace_digest"] for item in as_list(result["summaries"])
        ],
        "reload": {
            "schema": reload_result["schema"],
            "schedules": reload_result["schedules"],
            "passed": reload_result["passed"],
            "failed": reload_result["failed"],
            "failures": (
                as_list(reload_result["failures"])[:5]
                if args.fail_fast
                else reload_result["failures"]
            ),
            "trace_digests": [
                as_dict(item)["trace_digest"]
                for item in as_list(reload_result["summaries"])
            ],
        },
    }
    payload = json.dumps(summary, sort_keys=True, indent=2) + "\n"
    if args.summary_out is not None:
        args.summary_out.parent.mkdir(parents=True, exist_ok=True)
        args.summary_out.write_text(payload, encoding="utf-8")
    sys.stdout.write(payload)
    return 0 if total_failed == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
