# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-06 JSON terminal tools, state machine, ordered batches and idempotency."""

from __future__ import annotations

import json
import pathlib
import threading
import time
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.terminal_host import TerminalHost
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

ROOT = pathlib.Path(__file__).resolve().parents[2]


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed."""
    assert isinstance(value, list)
    return cast("list[object]", value)


def wait_for_state(host: TerminalHost, chat: str, terminal_id: str, state: str) -> None:
    """Wait briefly for a background run to enter a state."""
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline:
        current = host._chats[chat].terminals.get(terminal_id)
        if current is not None and current.state == state:
            return
        time.sleep(0.002)
    raise AssertionError(f"{terminal_id} never reached {state}")


def test_terminal_and_run_transition_tables_match_t01_contract() -> None:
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
    expected_runs = {
        ("running", "ok"),
        ("running", "error"),
        ("running", "cancelled"),
        ("running", "killed"),
    }
    assert set(valid_run_transitions()) == expected_runs
    for current in RUN_STATES:
        for target in RUN_STATES:
            allowed = (current, target) in expected_runs
            assert run_can_transition(current, target) is allowed
            if allowed:
                assert run_transition(current, target) == target
            else:
                with pytest.raises(StateTransitionError):
                    run_transition(current, target)


def test_typed_state_errors_duplicate_terminated_and_busy(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)
    with pytest.raises(AutomataToolError) as reserved:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "main"})
    assert reserved.value.code == "terminal.invalid_id"
    with pytest.raises(AutomataToolError) as bad_id:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "Bad/Id"})
    assert bad_id.value.code == "terminal.invalid_id"
    created = as_dict(
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    )
    assert created["state"] == "idle"
    with pytest.raises(AutomataToolError) as duplicate:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    assert duplicate.value.code == "terminal.id_exists"
    with pytest.raises(AutomataToolError) as idle_interrupt:
        host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
    assert idle_interrupt.value.code == "terminal.invalid_state"
    busy = host.call_json_tool(
        "chat",
        "main",
        "terminal_run",
        {"id": "worker", "code": "automata.terminal.run('1', id='worker')"},
    )
    busy_dict = as_dict(busy)
    assert busy_dict["state"] == "error"
    assert "terminal.busy" in str(busy_dict["exception"])
    host.call_json_tool(
        "chat",
        "main",
        "terminal_terminate",
        {"id": "worker", "reason": "done", "transcript_ref": "t-worker"},
    )
    with pytest.raises(AutomataToolError) as terminated:
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "worker", "code": "1 + 1"},
        )
    assert terminated.value.code == "terminal.terminated"
    with pytest.raises(AutomataToolError) as terminated_status:
        host.call_json_tool("chat", "main", "terminal_status", {"id": "worker"})
    assert terminated_status.value.code == "terminal.terminated"


def test_interrupt_and_terminate_during_run_cancel_or_kill_with_transcript(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)
    result: dict[str, object] = {}

    def run_loop() -> None:
        result.update(
            host.run_python("chat", "main", "while True:\n    pass", timeout_ms=5000)
        )

    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_state(host, "chat", "main", "running")
    interrupted = as_dict(
        host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "main"})
    )
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    assert interrupted["state"] == "idle"
    assert result["state"] == "cancelled"
    assert result["exception"] is None
    assert result["semantic_events"] == []

    result.clear()
    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_state(host, "chat", "main", "running")
    terminated = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_terminate",
            {"id": "main", "reason": "kill", "transcript_ref": "t-killed"},
        )
    )
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    assert terminated["state"] == "terminated"
    assert result["state"] == "killed"
    assert result["exception"] is None
    transcript = host.transcript("t-killed")
    finished = [
        as_dict(event)
        for event in transcript
        if as_dict(event)["kind"] == "run_finished"
    ]
    assert finished
    assert as_dict(finished[-1]["payload"])["run_state"] == "killed"
    with pytest.raises(AutomataToolError) as gone:
        host.call_json_tool("chat", "main", "terminal_status", {"id": "main"})
    assert gone.value.code == "terminal.terminated"


def test_output_cursor_continuity_and_bounded_artifact_link(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)
    run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "print('0123456789')"},
        )
    )
    assert run["state"] == "ok"
    assert run["stdout_text"] == "0123456789\n"
    cursor: str | None = None
    pieces: list[str] = []
    for _ in range(20):
        page = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_read",
                {"id": "main", "cursor": cursor, "limit": 3},
            )
        )
        pieces.append(str(page["text"]))
        cursor = str(page["cursor"])
        if not page["truncated"]:
            break
    assert "".join(pieces) == "0123456789\n"
    assert cursor is not None
    assert cursor.startswith("c0:")
    end = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_read",
            {"id": "main", "cursor": cursor, "limit": 10},
        )
    )
    assert end["text"] == ""
    assert end["truncated"] is False

    large = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "print('x' * 20000)"},
        )
    )
    assert large["state"] == "ok"
    assert large["truncated"] is True
    assert len(str(large["stdout_text"])) == 16384
    artifacts = as_list(large["artifacts"])
    assert len(artifacts) == 1
    artifact = as_dict(artifacts[0])
    assert len(str(artifact["sha256"])) == 64
    assert artifact["bytes"] == 20001
    assert host.artifact(str(artifact["sha256"])) == b"x" * 20000 + b"\n"
    assert "schema" in large
    assert "cursor" in large


def test_ordered_batches_create_run_multiple_creates_and_atomic_refusal(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)
    batch = host.process_batch(
        "chat",
        [
            {
                "tool": "terminal_create",
                "args": {"id": "worker", "purpose": "worker"},
                "call_id": "call-1",
            },
            {
                "tool": "terminal_run",
                "args": {"id": "worker", "code": "print('first')\n1 + 1"},
                "call_id": "call-2",
            },
        ],
    )
    assert [item["ok"] for item in batch] == [True, True]
    first_run = as_dict(as_dict(batch[1])["result"])
    assert first_run["state"] == "ok"
    assert first_run["stdout_text"] == "first\n"
    assert first_run["last_expression"] == "2"
    assert "worker" in host._chats["chat"].terminals

    multi = host.process_batch(
        "chat",
        [
            {
                "tool": "terminal_create",
                "args": {"id": "alpha"},
                "call_id": "call-3",
            },
            {
                "tool": "terminal_create",
                "args": {"id": "beta"},
                "call_id": "call-4",
            },
            {
                "tool": "terminal_run",
                "args": {"id": "alpha", "code": "print('a')"},
                "call_id": "call-5",
            },
            {
                "tool": "terminal_run",
                "args": {"id": "beta", "code": "print('b')"},
                "call_id": "call-6",
            },
        ],
    )
    assert [item["ok"] for item in multi] == [True, True, True, True]
    alpha_run = as_dict(as_dict(multi[2])["result"])
    beta_run = as_dict(as_dict(multi[3])["result"])
    assert alpha_run["terminal_id"] == "alpha"
    assert beta_run["terminal_id"] == "beta"
    assert alpha_run["stdout_text"] == "a\n"
    assert beta_run["stdout_text"] == "b\n"
    assert alpha_run["run_id"] != beta_run["run_id"]

    refused = host.process_batch(
        "chat",
        [
            {"tool": "terminal_create", "args": {"id": "bad/id"}, "call_id": "c7"},
            {"tool": "terminal_create", "args": {"id": "good"}, "call_id": "c8"},
            {
                "tool": "terminal_run",
                "args": {"id": "missing", "code": "1 + 1"},
                "call_id": "c9",
            },
        ],
    )
    assert [item["ok"] for item in refused] == [False, True, False]
    assert as_dict(as_dict(refused[0])["error"])["code"] == "terminal.invalid_id"
    assert as_dict(as_dict(refused[2])["error"])["code"] == "terminal.not_found"
    assert "good" in host._chats["chat"].terminals
    assert "bad/id" not in host._chats["chat"].terminals


def test_defaults_idempotency_and_timeout_are_normal_results(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)
    created = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_create",
            {"id": "worker"},
            host_call_id="host-create-1",
        )
    )
    retried_create = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_create",
            {"id": "worker"},
            host_call_id="host-create-1",
        )
    )
    assert created == retried_create
    assert list(host._chats["chat"].terminals) == ["main", "worker"]
    assert created["kind"] == "python"
    assert created["purpose"] == "python terminal worker"

    run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "print('default main')"},
        )
    )
    assert run["terminal_id"] == "main"
    assert run["state"] == "ok"
    assert run["stdout_text"] == "default main\n"
    read = as_dict(host.call_json_tool("chat", "main", "terminal_read", {}))
    assert "default main\n" in str(read["text"])
    waited = as_dict(
        host.call_json_tool("chat", "main", "terminal_wait", {"timeout_ms": 0})
    )
    assert waited["id"] == "main"
    assert waited["timed_out"] is False
    run_id = run["run_id"]
    retried_run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "print('default main')"},
            host_call_id="host-run-1",
        )
    )
    assert retried_run["run_id"] != run_id
    runs_before = len(host._chats["chat"].terminals["main"].runs)
    cached_run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "print('default main')"},
            host_call_id="host-run-1",
        )
    )
    assert cached_run["run_id"] == retried_run["run_id"]
    assert len(host._chats["chat"].terminals["main"].runs) == runs_before

    timeout = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "code": "while True:\n    pass",
                "timeout_ms": 40,
            },
        )
    )
    assert timeout["state"] == "cancelled"
    assert timeout["exception"] is None
    assert timeout["semantic_events"] == ["timeout"]
    assert host._chats["chat"].terminals["main"].state == "idle"
    after = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "40 + 2"},
        )
    )
    assert after["state"] == "ok"
    assert after["last_expression"] == "42"

    result: dict[str, object] = {}

    def run_loop() -> None:
        result.update(
            host.run_python("chat", "main", "while True:\n    pass", timeout_ms=5000)
        )

    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_state(host, "chat", "main", "running")
    wait_result = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_wait",
            {"id": "main", "timeout_ms": 20},
        )
    )
    assert wait_result["timed_out"] is True
    assert wait_result["state"] == "running"
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "main"})
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    assert result["state"] == "cancelled"


def test_json_schema_snapshot_matches_registry(tmp_path: pathlib.Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)
    snapshot = json.loads(
        (ROOT / "docs" / "terminal-tools.schema.json").read_text(encoding="utf-8")
    )
    assert snapshot == {
        "schema": "automata.terminal-tools.schema.v1",
        "tools": host.json_tool_schemas(),
    }
    names = [str(item["name"]) for item in host.json_tool_schemas()]
    assert len(names) == len(set(names)) == 11
    assert all(name.startswith("terminal_") for name in names)
