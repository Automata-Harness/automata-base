# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: E731, S311
"""T-21 deterministic property suite for terminal core contracts."""

from __future__ import annotations

import json
import os
import pathlib
import random
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.journal import (
    JournalRecord,
    JournalSchemaError,
    validate_journal_dict,
    validate_journal_records,
)
from automata_runtime.terminal_host import TerminalHost
from automata_runtime.terminal_sandbox import (
    TerminalSandboxError,
    validate_source,
)
from automata_runtime.terminal_state import (
    RUN_STATES,
    TERMINAL_STATES,
    StateTransitionError,
    can_transition,
    run_can_transition,
    run_transition,
    transition,
    valid_run_transitions,
    valid_terminal_transitions,
)

SEED_BASE = int(os.environ.get("AUTOMATA_PROPERTY_SEED", "2100"))


def as_dict(value: object) -> dict[str, object]:
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    assert isinstance(value, list)
    return cast("list[object]", value)


def make_host(tmp_path: pathlib.Path, *, seed: int = 0) -> TerminalHost:
    ws = tmp_path / f"ws-{seed}"
    ws.mkdir(parents=True, exist_ok=True)
    return TerminalHost(ws, state_dir=tmp_path / f"state-{seed}", yield_ms=0)


def test_state_machine_exhaustive_and_random_walks_never_enter_invalid_transition() -> (
    None
):
    expected_terminal = {
        ("idle", "running"),
        ("idle", "terminated"),
        ("idle", "interrupted"),
        ("running", "idle"),
        ("running", "exited"),
        ("running", "interrupted"),
        ("running", "terminated"),
        ("exited", "running"),
        ("exited", "terminated"),
        ("exited", "interrupted"),
        ("interrupted", "idle"),
        ("interrupted", "terminated"),
    }
    assert set(valid_terminal_transitions()) == expected_terminal
    for current in TERMINAL_STATES:
        for target in TERMINAL_STATES:
            allowed = (current, target) in expected_terminal
            assert can_transition(current, target) is allowed
            if allowed:
                assert transition(current, target) == target
            else:
                with pytest.raises(StateTransitionError):
                    transition(current, target)
    rng = random.Random(SEED_BASE + 1)
    for _ in range(50):
        current = "idle"
        for _ in range(20):
            target = rng.choice(TERMINAL_STATES)
            if can_transition(current, target):
                current = transition(current, target)
            else:
                with pytest.raises(StateTransitionError):
                    transition(current, target)
        assert current in TERMINAL_STATES
    expected_run = {
        ("running", "ok"),
        ("running", "error"),
        ("running", "cancelled"),
        ("running", "killed"),
    }
    assert set(valid_run_transitions()) == expected_run
    for current in RUN_STATES:
        for target in RUN_STATES:
            allowed = (current, target) in expected_run
            assert run_can_transition(current, target) is allowed
            if allowed:
                assert run_transition(current, target) == target
            else:
                with pytest.raises(StateTransitionError):
                    run_transition(current, target)


def test_id_grammar_default_main_and_tombstone_properties(
    tmp_path: pathlib.Path,
) -> None:
    host = make_host(tmp_path)
    rng = random.Random(SEED_BASE + 2)
    valid_chars = "abcdefghijklmnopqrstuvwxyz0123456789_-"
    for _ in range(10):
        length = rng.randint(1, 40)
        candidate = rng.choice("abcdefghijklmnopqrstuvwxyz") + "".join(
            rng.choice(valid_chars) for _ in range(length - 1)
        )
        if length <= 32:
            created = as_dict(
                host.call_json_tool(
                    "chat", "main", "terminal_create", {"id": candidate}
                )
            )
            assert created["id"] == candidate
            with pytest.raises(AutomataToolError) as duplicate:
                host.call_json_tool(
                    "chat", "main", "terminal_create", {"id": candidate}
                )
            assert duplicate.value.code == "terminal.id_exists"
        else:
            with pytest.raises(AutomataToolError) as invalid:
                host.call_json_tool(
                    "chat", "main", "terminal_create", {"id": candidate}
                )
            assert invalid.value.code == "terminal.invalid_id"
    for bad in ("", "1abc", "A", "a/b", "a b", "a.b", "x" * 33, "main"):
        bad_args: dict[str, object] = {"id": bad}
        with pytest.raises(AutomataToolError) as invalid:
            host.call_json_tool("chat", "main", "terminal_create", bad_args)
        assert invalid.value.code == "terminal.invalid_id"
    assert "main" in host._chats["chat"].terminals
    host.call_json_tool(
        "chat",
        "main",
        "terminal_terminate",
        {"id": "main", "reason": "retire", "transcript_ref": "t-main"},
    )
    with pytest.raises(AutomataToolError) as reserved:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "main"})
    assert reserved.value.code == "terminal.invalid_id"
    retired_cases: list[tuple[str, dict[str, object]]] = [
        ("terminal_run", {"id": "main", "code": "1"}),
        ("terminal_status", {"id": "main"}),
    ]
    for tool, args in retired_cases:
        with pytest.raises(AutomataToolError) as retired:
            host.call_json_tool("chat", "main", tool, args)
        assert retired.value.code == "terminal.terminated"
    host.close()


def test_ordered_batch_preserves_slots_and_side_effects_in_order(
    tmp_path: pathlib.Path,
) -> None:
    rng = random.Random(SEED_BASE + 3)
    for trial in range(12):
        host = make_host(tmp_path, seed=trial)
        ids = [f"t{trial}_{index}" for index in range(rng.randint(1, 4))]
        calls: list[object] = [
            {
                "tool": "terminal_create",
                "args": {"id": terminal_id},
                "call_id": f"batch-{trial}-{index}",
            }
            for index, terminal_id in enumerate(ids)
        ]
        unknown_index = rng.randint(0, len(calls))
        calls.insert(
            unknown_index,
            {"tool": "terminal_unknown", "args": {}, "call_id": f"bad-{trial}"},
        )
        outcomes = host.process_batch("chat", calls)
        assert [as_dict(item)["index"] for item in outcomes] == list(range(len(calls)))
        for index, outcome in enumerate(outcomes):
            entry = as_dict(outcome)
            if index == unknown_index:
                assert entry["ok"] is False
                assert as_dict(entry["error"])["code"] == "tool.unknown"
            else:
                assert entry["ok"] is True
                assert as_dict(entry["result"])["id"] in ids
        snapshot = as_dict(host.snapshot("chat"))
        snapshot_ids = {
            str(as_dict(row)["id"]) for row in as_list(snapshot["terminals"])
        }
        assert set(ids) <= snapshot_ids
        host.close()


def test_idempotency_reuses_result_and_does_not_duplicate_journal_spans(
    tmp_path: pathlib.Path,
) -> None:
    host = make_host(tmp_path)
    rng = random.Random(SEED_BASE + 4)
    for index in range(10):
        call_id = f"idem-{index}"
        code = f"print('{rng.randint(0, 10**9)}')"
        first = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "main", "code": code},
                host_call_id=call_id,
            )
        )
        journal_before = len(host.journal)
        run_count_before = len(host._chats["chat"].terminals["main"].runs)
        second = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "main", "code": code},
                host_call_id=call_id,
            )
        )
        assert second == first
        assert len(host.journal) == journal_before
        assert len(host._chats["chat"].terminals["main"].runs) == run_count_before
    host.close()


def test_cursor_slices_reconstruct_output_exactly_once_for_random_chunks(
    tmp_path: pathlib.Path,
) -> None:
    host = make_host(tmp_path)
    host.call_json_tool("chat", "main", "terminal_status", {"id": "main"})
    rng = random.Random(SEED_BASE + 5)
    for _index in range(8):
        size = rng.randint(20, 300)
        text = "".join(rng.choice("abcXYZ0123") for _ in range(size))
        start_cursor = host._chats["chat"].terminals["main"].cursor
        run = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "main", "code": f"print({text!r})"},
            )
        )
        assert run["state"] == "ok"
        expected = str(run["stdout_text"])
        pieces: list[str] = []
        cursor: object = start_cursor
        seen_cursors: list[str] = []
        while True:
            limit = rng.randint(1, 32)
            read = as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_read",
                    {"id": "main", "cursor": cursor, "limit": limit},
                )
            )
            piece = str(read["text"])
            pieces.append(piece)
            new_cursor = str(read["cursor"])
            if new_cursor == cursor:
                break
            if seen_cursors:
                assert int(new_cursor.split(":")[1].split(":", maxsplit=1)[0]) >= int(
                    seen_cursors[-1].split(":")[1].split(":", maxsplit=1)[0]
                )
            seen_cursors.append(new_cursor)
            cursor = new_cursor
            if not piece:
                break
        assert "".join(pieces) == expected
        final = as_dict(
            host.call_json_tool(
                "chat", "main", "terminal_read", {"id": "main", "cursor": cursor}
            )
        )
        assert str(final["text"]) == ""
    session = host._chats["chat"].terminals["main"]
    seqs = [int(str(event["seq"])) for event in session.events]
    assert seqs == sorted(set(seqs))
    assert session.cursor == f"c0:{session.event_seq}"
    host.close()


def test_snapshot_budget_ordering_and_fixed_clock_determinism(
    tmp_path: pathlib.Path,
) -> None:
    rng = random.Random(SEED_BASE + 6)
    fixed_clock = lambda: 1_700_000_000_000
    for trial in range(4):
        ws = tmp_path / f"snap-ws-{trial}"
        ws.mkdir()
        host = TerminalHost(
            ws,
            state_dir=tmp_path / f"snap-state-{trial}",
            clock=fixed_clock,
            yield_ms=0,
        )
        ids = ["main"]
        for index in range(rng.randint(1, 10)):
            terminal_id = f"snap_{index}"
            host.call_json_tool(
                "chat",
                "main",
                "terminal_create",
                {"id": terminal_id, "purpose": f"purpose {index}"},
            )
            ids.append(terminal_id)
        for max_chars in (1024, 2048, 4096):
            snapshot = as_dict(host.snapshot("chat", max_chars=max_chars))
            compact = json.dumps(snapshot, sort_keys=True, separators=(",", ":"))
            assert len(compact) <= max_chars
            budget = as_dict(snapshot["budget"])
            assert budget["used_chars"] == len(compact)
            assert budget["max_chars"] == max_chars
            rows = [as_dict(row) for row in as_list(snapshot["terminals"])]
            assert [str(row["id"]) for row in rows] == sorted(ids)[: len(rows)]
            assert all(row["created_at_ms"] == 1_700_000_000_000 for row in rows)
            assert snapshot["generated_at_ms"] == 1_700_000_000_000
        first = as_dict(host.snapshot("chat"))
        second = as_dict(host.snapshot("chat"))
        assert json.dumps(first, sort_keys=True) == json.dumps(second, sort_keys=True)
        host.close()


def test_journal_record_roundtrip_and_schema_rejection_properties() -> None:
    rng = random.Random(SEED_BASE + 7)
    statuses = ("ok", "error", "refused", "interrupted", "unknown")
    modes = ("none", "exact_recorded", "fork_replay", "live_reexecution")
    for seq in range(1, 16):
        tool = rng.choice(
            (
                "automata.terminal.run",
                "automata.fs.edit",
                "automata.todo.list_items",
                "terminal_status",
            )
        )
        record = JournalRecord(
            seq=seq,
            ts_ms=rng.randint(0, 2_000_000_000),
            chat_session_id=rng.choice(("chat", "obs", "owner")),
            terminal_id=rng.choice(("main", "worker", "alpha")),
            canonical=tool,
            outcome=rng.choice(statuses),
            origin="property",
            detail="detail",
            arguments="{}",
            redacted=rng.choice((True, False)),
            kind="outcome",
            layer=rng.randint(1, 4),
            span_id=f"a{seq}",
            parent_seq=seq - 1 if seq > 1 and rng.random() < 0.5 else None,
            status=rng.choice(statuses),
            run_id=f"main-run_{seq}" if rng.random() < 0.5 else None,
            args_redacted={"id": "main"},
            args_digest="a" * 64,
            result_digest="b" * 64,
            output_digest=("c" * 64) if rng.random() < 0.5 else None,
            generation=f"gen-{rng.randint(1, 5)}",
            replay_mode=rng.choice(modes),
            fork_of_chat_session_id="chat" if rng.random() < 0.5 else None,
            diverged=rng.choice((True, False)),
            policy_decision=rng.choice(("allow", "deny", "redact")),
            result_redacted={"value": rng.randint(0, 100)},
            error_redacted={"code": "tool.failed"} if rng.random() < 0.2 else None,
            artifacts=(
                {"sha256": "d" * 64, "bytes": rng.randint(0, 999), "name": "out.txt"},
            ),
            secret_refs=("secret-1",) if rng.random() < 0.3 else (),
            terminal_digest="e" * 64,
            env_digest="f" * 64,
            image_digest="1" * 64,
            package_digest="2" * 64,
            workspace_snapshot="ws-abc",
            recovered=rng.choice((True, False)),
            transcript=({"seq": 1, "kind": "output"},),
            generations={
                "config": {"id": "config-1", "hash": "3" * 64},
                "provider": {"id": "provider-1", "hash": "4" * 64},
                "plugin": {"id": "plugin-1", "hash": "5" * 64},
                "tool": {"id": "tool-1", "hash": "6" * 64},
                "environment": {"id": "env-1", "hash": "7" * 64},
            },
            runtime_controls={"random_seed": 1, "fixed_time_ms": 1000},
            actor_chat_session_id="chat",
        )
        data = record.to_dict()
        validate_journal_dict(data)
        assert JournalRecord.from_dict(data).to_dict() == data
        invalid = dict(data)
        invalid["unexpected"] = True
        with pytest.raises(JournalSchemaError):
            validate_journal_dict(invalid)
        invalid_tool = dict(data)
        invalid_tool["tool"] = "tools.bad"
        with pytest.raises(JournalSchemaError):
            validate_journal_dict(invalid_tool)
    valid_records = [
        JournalRecord(
            seq=1,
            ts_ms=1,
            chat_session_id="chat",
            terminal_id="main",
            canonical="terminal_status",
            outcome="pending",
            kind="intent",
            span_id="a1",
            parent_seq=None,
            status="pending",
        ).to_dict(),
        JournalRecord(
            seq=2,
            ts_ms=2,
            chat_session_id="chat",
            terminal_id="main",
            canonical="terminal_status",
            outcome="ok",
            kind="outcome",
            span_id="a1",
            parent_seq=1,
            status="ok",
        ).to_dict(),
    ]
    validate_journal_records(valid_records)


def test_notification_coalescing_and_dedupe_properties(
    tmp_path: pathlib.Path,
) -> None:
    rng = random.Random(SEED_BASE + 8)
    for trial in range(6):
        limit = rng.randint(1, 4)
        ws = tmp_path / f"notify-ws-{trial}"
        ws.mkdir()
        host = TerminalHost(
            ws,
            state_dir=tmp_path / f"notify-state-{trial}",
            yield_ms=0,
            pending_notification_limit=limit,
        )
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
        total_queued = 0
        for index in range(rng.randint(2, 8)):
            run = as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_run",
                    {"id": "worker", "code": f"print({index})"},
                )
            )
            for _ in range(rng.randint(1, 3)):
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_notify",
                    {"id": "worker", "run_id": run["run_id"]},
                )
                total_queued += 1
            assert host.notification_pending_count("chat") <= limit
            assert (
                host.notification_pending_count("chat")
                + host.notification_coalesced("chat")
                == total_queued
            )
        delivered = host.deliver_notifications("chat")
        assert len(delivered) == min(limit, total_queued)
        event_ids = [int(str(as_dict(event)["seq"])) for event in delivered]
        assert event_ids == sorted(set(event_ids))
        assert host.deliver_notifications("chat") == []
        assert host.notification_pending_count("chat") == 0
        host.close()


def test_ownership_decision_matrix_property(tmp_path: pathlib.Path) -> None:
    ws = tmp_path / "ws"
    other_ws = tmp_path / "other"
    ws.mkdir()
    other_ws.mkdir()
    host = TerminalHost(
        ws,
        state_dir=tmp_path / "state",
        workspaces={"owner": ws, "obs": ws, "other": other_ws},
        yield_ms=0,
    )
    host.call_json_tool("owner", "main", "terminal_create", {"id": "worker"})
    host.call_json_tool("owner", "main", "terminal_create", {"id": "dead"})
    host.call_json_tool(
        "owner",
        "main",
        "terminal_terminate",
        {"id": "dead", "reason": "done", "transcript_ref": "t-dead"},
    )
    rng = random.Random(SEED_BASE + 9)
    read_tools = ("terminal_status", "terminal_read", "terminal_wait")
    for _ in range(30):
        tool = rng.choice(read_tools)
        args: dict[str, object] = {"id": "worker"}
        if tool == "terminal_wait":
            args["timeout_ms"] = 0
        owner_view = as_dict(host.call_json_tool("owner", "main", tool, args))
        observer_view = as_dict(host.call_json_tool("obs", "obs", tool, args))
        assert owner_view.get("read_only") is not True
        assert observer_view.get("read_only") is True
        with pytest.raises(AutomataToolError) as other:
            host.call_json_tool("other", "other", tool, args)
        assert other.value.code == "permission.denied"
        with pytest.raises(AutomataToolError) as tombstone:
            host.call_json_tool("owner", "main", tool, {"id": "dead"})
        assert tombstone.value.code == "terminal.terminated"
    for caller in ("obs", "other"):
        with pytest.raises(AutomataToolError) as denied:
            host.call_json_tool(
                caller,
                caller,
                "terminal_run",
                {"id": "worker", "code": "1"},
            )
        assert denied.value.code == "permission.denied"
    assert host._chats["owner"].terminals["worker"].runs == []
    host.close()


def test_shell_ast_policy_property_obfuscated_forbidden_and_safe_strings() -> None:
    rng = random.Random(SEED_BASE + 10)
    forbidden = [
        "import os",
        "from subprocess import Popen",
        "import ctypes",
        "getattr(__builtins__, 'eval')('1')",
        "().__class__.__base__.__subclasses__()",
        "globals()",
        "import importlib",
        "import automata_runtime.terminal_host",
    ]
    for source in forbidden:
        for prefix in ("", "# comment\n", "\n\n"):
            with pytest.raises(TerminalSandboxError) as caught:
                validate_source(prefix + source)
            assert caught.value.code == "automata.policy.shell_forbidden"
    for _ in range(30):
        words = " ".join(
            rng.choice(("os.system", "subprocess", "fork", "execve", "/bin/sh"))
            for _ in range(rng.randint(1, 6))
        )
        code = f"message = {words!r}\nvalue = sum([1, 2, 3])\nprint(message, value)"
        assert validate_source(code) is not None
    for source in ("import socket", "import http.client", "import urllib.request"):
        with pytest.raises(TerminalSandboxError) as caught:
            validate_source(source)
        assert caught.value.code == "permission.denied"


def test_python_defaults_and_last_expression_property(tmp_path: pathlib.Path) -> None:
    host = make_host(tmp_path)
    rng = random.Random(SEED_BASE + 11)
    (pathlib.Path(host.workspace_root) / "data.txt").write_text("x\n", encoding="utf-8")
    for _ in range(20):
        left = rng.randint(-100, 100)
        right = rng.randint(1, 100)
        operator = rng.choice(("+", "-", "*", "//"))
        expression = f"{left} {operator} {right}"
        expected = eval(expression)  # noqa: S307 - test-generated arithmetic
        result = as_dict(
            host.call_json_tool("chat", "main", "terminal_run", {"code": expression})
        )
        assert result["state"] == "ok"
        assert result["last_expression"] == repr(expected)
        status = as_dict(
            host.call_json_tool("chat", "main", "terminal_status", {"id": "main"})
        )
        assert status["id"] == "main"
    listed = as_list(host.dispatch("chat", "main", "automata.fs.list", {"path": "."}))
    assert any(as_dict(item)["name"] == "data.txt" for item in listed)
    host.close()


def test_repeated_compaction_snapshot_restore_and_fake_clock_no_sleep(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    import time as time_module

    def forbidden_sleep(_seconds: float) -> None:
        raise AssertionError("property suite must not sleep")

    monkeypatch.setattr(time_module, "sleep", forbidden_sleep)
    fixed_clock = lambda: 1_700_000_000_123
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", clock=fixed_clock, yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    host.call_json_tool(
        "chat",
        "main",
        "terminal_run",
        {"id": "worker", "code": "x = 7\nprint('ready')"},
    )
    rng = random.Random(SEED_BASE + 12)
    for _ in range(10):
        during = as_dict(host.begin_compaction("chat"))
        restore = as_dict(host.compaction_restore("chat"))
        assert during["compacting"] is True
        assert restore["schema"] == "automata.terminal-compaction-restore.v1"
        catalog = cast("list[str]", restore["tool_catalog"])
        assert catalog == sorted(catalog)
        assert as_dict(restore["snapshot"])["compacting"] is True
        if rng.random() < 0.5:
            host.end_compaction("chat")
            assert host.is_compacting("chat") is False
        else:
            assert host.is_compacting("chat") is True
    result = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "worker", "code": "automata.fs.write('value.txt', str(x))"},
        )
    )
    assert result["state"] == "ok"
    assert (ws / "value.txt").read_text(encoding="utf-8") == "7"
    host.close()
