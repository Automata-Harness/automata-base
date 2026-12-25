# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-10 wait/notify semantics, safe-boundary delivery and coalescing tests."""

from __future__ import annotations

import json
import pathlib
import sys
import threading
import time
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.terminal_host import TerminalHost

ALLOWED_PAYLOAD = {
    "event_id",
    "terminal_id",
    "run_id",
    "state",
    "status",
    "exit_code",
    "cursor",
    "origin",
    "untrusted",
}


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed."""
    assert isinstance(value, list)
    return cast("list[object]", value)


def wait_for_state(host: TerminalHost, chat: str, terminal_id: str, state: str) -> None:
    """Wait until a terminal enters one state."""
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline:
        session = host._chats[chat].terminals.get(terminal_id)
        if session is not None and session.state == state:
            return
        time.sleep(0.002)
    raise AssertionError(f"{terminal_id} never reached {state}")


def wait_for_file(path: pathlib.Path, timeout: float = 3.0) -> None:
    """Wait until a fixture file appears."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            return
        time.sleep(0.005)
    raise AssertionError(f"{path} was not written")


def wait_for_gone(pid: int, timeout: float = 3.0) -> None:
    """Wait until a process no longer exists in /proc."""
    deadline = time.monotonic() + timeout
    proc = pathlib.Path(f"/proc/{pid}")
    while time.monotonic() < deadline:
        if not proc.exists():
            return
        time.sleep(0.01)
    raise AssertionError(f"process {pid} is still alive")


def assert_notification_payload(event: dict[str, object]) -> dict[str, object]:
    """Check the closed notification payload field set and origin metadata."""
    payload = as_dict(event["payload"])
    assert set(payload) <= ALLOWED_PAYLOAD
    assert payload["origin"] == "terminal_host"
    assert payload["event_id"] == event["seq"]
    assert payload["terminal_id"] == event["terminal_id"]
    assert payload["cursor"] == event["cursor"]
    assert isinstance(payload["untrusted"], bool)
    return payload


def test_wait_met_timeout_self_wait_cancel_and_closed_targets(  # noqa: PLR0915
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, yield_ms=20)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    long_run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "id": "worker",
                "code": "while True:\n    pass",
                "timeout_ms": 5000,
            },
        )
    )
    assert long_run["state"] == "running"
    run_id = str(long_run["run_id"])
    assert long_run["ended_at_ms"] is None
    timeout = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_wait",
            {"id": "worker", "timeout_ms": 10},
        )
    )
    assert timeout["timed_out"] is True
    assert timeout["met"] is False
    assert timeout["cancelled"] is False
    assert timeout["state"] == "running"
    wait_result: dict[str, object] = {}

    def wait_thread() -> None:
        wait_result.update(
            as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_wait",
                    {"id": "worker", "timeout_ms": 2000},
                )
            )
        )

    waiter = threading.Thread(target=wait_thread)
    waiter.start()
    time.sleep(0.02)
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
    waiter.join(timeout=2.0)
    assert not waiter.is_alive()
    assert wait_result["met"] is True
    assert wait_result["timed_out"] is False
    assert wait_result["cancelled"] is False
    assert wait_result["state"] == "idle"
    delivered = host.deliver_notifications("chat")
    assert len(delivered) == 1
    event = as_dict(delivered[0])
    payload = assert_notification_payload(event)
    assert event["kind"] == "notification"
    assert event["run_id"] == run_id
    assert payload["status"] == "cancelled"
    assert payload["exit_code"] is None
    assert payload["untrusted"] is False
    assert host.deliver_notifications("chat") == []

    cancel_run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "id": "worker",
                "code": "while True:\n    pass",
                "timeout_ms": 5000,
            },
        )
    )
    assert cancel_run["state"] == "running"
    cancel_result: dict[str, object] = {}

    def cancel_wait_thread() -> None:
        cancel_result.update(
            as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_wait",
                    {"id": "worker", "timeout_ms": 5000},
                )
            )
        )

    waiter = threading.Thread(target=cancel_wait_thread)
    waiter.start()
    time.sleep(0.02)
    host.cancel_turn("chat")
    waiter.join(timeout=2.0)
    assert not waiter.is_alive()
    assert cancel_result["cancelled"] is True
    assert cancel_result["timed_out"] is False
    assert cancel_result["met"] is False
    host.clear_turn_cancel("chat")
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
    host.deliver_notifications("chat")

    self_host = TerminalHost(ws, yield_ms=0)
    self_wait = self_host.run_python(
        "chat",
        "main",
        "automata.terminal.wait('main', timeout_ms=10)",
    )
    assert self_wait["state"] == "error"
    assert "terminal.invalid_state" in str(self_wait["exception"])
    assert "own active terminal" in str(self_wait["exception"])
    self_host.close()

    host.call_json_tool("chat", "main", "terminal_create", {"id": "dead"})
    host.call_json_tool(
        "chat",
        "main",
        "terminal_terminate",
        {"id": "dead", "reason": "done", "transcript_ref": "t-dead"},
    )
    for call in (
        lambda: host.call_json_tool("chat", "main", "terminal_wait", {"id": "dead"}),
        lambda: host.call_json_tool("chat", "main", "terminal_notify", {"id": "dead"}),
    ):
        with pytest.raises(AutomataToolError) as terminated:
            call()
        assert terminated.value.code == "terminal.terminated"
    with pytest.raises(AutomataToolError) as idle_notify:
        host.call_json_tool("chat", "main", "terminal_notify", {"id": "main"})
    assert idle_notify.value.code == "terminal.no_active_run"
    with pytest.raises(AutomataToolError) as unknown_run:
        host.call_json_tool(
            "chat",
            "main",
            "terminal_notify",
            {"id": "worker", "run_id": "missing-run"},
        )
    assert unknown_run.value.code == "terminal.not_found"
    with pytest.raises(AutomataToolError) as unknown_id:
        host.call_json_tool("chat", "main", "terminal_wait", {"id": "missing"})
    assert unknown_id.value.code == "terminal.not_found"

    opt_out = TerminalHost(ws, yield_ms=20, auto_subscribe=False)
    opt_out.call_json_tool("chat", "main", "terminal_create", {"id": "quiet"})
    quiet = as_dict(
        opt_out.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "quiet", "code": "while True:\n    pass", "timeout_ms": 5000},
        )
    )
    assert quiet["state"] == "running"
    assert not any(sub.get("terminal_id") == "quiet" for sub in opt_out._subscriptions)
    opt_out.call_json_tool("chat", "main", "terminal_interrupt", {"id": "quiet"})
    assert opt_out.deliver_notifications("chat") == []
    opt_out.close()
    host.close()


def test_observer_notify_running_python_and_program_is_read_only_status_only(  # noqa: PLR0915
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, yield_ms=20, workspaces={"obs": ws})
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    long_run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "id": "worker",
                "code": "print('secret output', flush=True)\nwhile True:\n    pass",
                "timeout_ms": 5000,
            },
        )
    )
    assert long_run["state"] == "running"
    observer_sub = as_dict(
        host.call_json_tool("obs", "obs", "terminal_notify", {"id": "worker"})
    )
    assert observer_sub["read_only"] is True
    assert observer_sub["active"] is True
    assert host.notification_pending_count("obs") == 0
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
    done = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_wait",
            {"id": "worker", "timeout_ms": 2000},
        )
    )
    assert done["met"] is True
    assert host.notification_pending_count("chat") == 1
    assert host.notification_pending_count("obs") == 1
    owner_delivered = host.deliver_notifications("chat")
    assert len(owner_delivered) == 1
    owner_event = as_dict(owner_delivered[0])
    owner_payload = assert_notification_payload(owner_event)
    assert owner_payload["untrusted"] is False
    assert owner_event["read_only"] is False
    assert host.deliver_notifications("chat") == []
    observer_delivered = host.deliver_notifications("obs")
    assert len(observer_delivered) == 1
    observer_event = as_dict(observer_delivered[0])
    observer_payload = assert_notification_payload(observer_event)
    assert observer_payload["untrusted"] is True
    assert observer_event["read_only"] is True
    serialized = json.dumps(observer_event)
    assert "secret output" not in serialized
    for forbidden in ("stdout", "stderr", "output", "text", "exception"):
        assert forbidden not in observer_payload
    assert host.deliver_notifications("obs") == []

    host.call_json_tool(
        "chat",
        "main",
        "terminal_create",
        {"id": "prog", "kind": "program"},
    )
    script = ws / "sleep.py"
    script.write_text(
        "import subprocess, sys, time\n"
        "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'])\n"
        "open('child.pid', 'w', encoding='utf-8').write(str(child.pid))\n"
        "time.sleep(30)\n",
        encoding="utf-8",
    )
    start_result: dict[str, object] = {}

    def run_program() -> None:
        start_result.update(
            as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_start",
                    {"id": "prog", "argv": [sys.executable, str(script)]},
                )
            )
        )

    thread = threading.Thread(target=run_program)
    thread.start()
    wait_for_file(ws / "child.pid")
    child_pid = int((ws / "child.pid").read_text(encoding="utf-8"))
    wait_for_state(host, "chat", "prog", "running")
    program_sub = as_dict(
        host.call_json_tool("obs", "obs", "terminal_notify", {"id": "prog"})
    )
    assert program_sub["read_only"] is True
    host.call_json_tool(
        "chat",
        "main",
        "terminal_terminate",
        {"id": "prog", "reason": "done", "transcript_ref": "t-prog"},
    )
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    wait_for_gone(child_pid)
    assert start_result["state"] == "terminated"
    program_delivered = host.deliver_notifications("obs")
    assert len(program_delivered) == 1
    program_event = as_dict(program_delivered[0])
    program_payload = assert_notification_payload(program_event)
    assert program_event["read_only"] is True
    assert program_payload["untrusted"] is True
    assert program_payload["status"] == "terminated"
    assert host.deliver_notifications("obs") == []
    host.close()


def test_coalescing_cap_and_compaction_race_persistence(  # noqa: PLR0915
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state_one = tmp_path / "state_one"
    host = TerminalHost(
        ws,
        state_dir=state_one,
        yield_ms=0,
        pending_notification_limit=2,
    )
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    for index in range(4):
        run = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "worker", "code": f"print({index})"},
            )
        )
        host.call_json_tool(
            "chat",
            "main",
            "terminal_notify",
            {"id": "worker", "run_id": run["run_id"]},
        )
    assert host.notification_pending_count("chat") == 2
    assert host.notification_coalesced("chat") == 2
    host.close()
    reloaded = TerminalHost(
        ws,
        state_dir=state_one,
        yield_ms=0,
        pending_notification_limit=2,
    )
    assert reloaded.notification_pending_count("chat") == 2
    assert reloaded.notification_coalesced("chat") == 2
    snapshot = as_dict(reloaded.snapshot("chat"))
    assert len(as_list(snapshot["pending_notifications"])) == 2
    delivered = reloaded.deliver_notifications("chat")
    assert len(delivered) == 2
    event_ids = [str(as_dict(event)["seq"]) for event in delivered]
    assert len(set(event_ids)) == 2
    for event in delivered:
        assert_notification_payload(as_dict(event))
    assert reloaded.deliver_notifications("chat") == []
    reloaded.close()

    state_two = tmp_path / "state_two"
    racing = TerminalHost(
        ws,
        state_dir=state_two,
        yield_ms=20,
        workspaces={"obs": ws},
    )
    racing.call_json_tool("chat", "main", "terminal_create", {"id": "alpha"})
    racing.begin_compaction("chat")
    long_run = as_dict(
        racing.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "id": "alpha",
                "code": "print('during compaction', flush=True)\nwhile True:\n    pass",
                "timeout_ms": 5000,
            },
        )
    )
    assert long_run["state"] == "running"
    racing.call_json_tool("obs", "obs", "terminal_notify", {"id": "alpha"})
    racing.call_json_tool("chat", "main", "terminal_interrupt", {"id": "alpha"})
    wait_done = as_dict(
        racing.call_json_tool(
            "chat",
            "main",
            "terminal_wait",
            {"id": "alpha", "timeout_ms": 2000},
        )
    )
    assert wait_done["met"] is True
    racing.call_json_tool(
        "chat",
        "main",
        "terminal_notify",
        {"id": "alpha", "run_id": long_run["run_id"]},
    )
    assert racing.notification_pending_count("chat") == 2
    assert racing.notification_pending_count("obs") == 1
    snap = as_dict(racing.snapshot("chat", generated_from="compaction"))
    assert snap["compacting"] is True
    assert len(as_list(snap["pending_notifications"])) == 2
    assert len(as_list(snap["subscriptions"])) >= 2
    obs_snap = as_dict(racing.snapshot("obs", "chat", generated_from="compaction"))
    assert obs_snap["read_only"] is True
    assert len(as_list(obs_snap["pending_notifications"])) == 1
    racing.close()

    resumed = TerminalHost(
        ws,
        state_dir=state_two,
        yield_ms=20,
        workspaces={"obs": ws},
    )
    resumed_snap = as_dict(resumed.snapshot("chat", generated_from="compaction"))
    assert resumed_snap["compacting"] is True
    assert len(as_list(resumed_snap["pending_notifications"])) == 2
    assert resumed.notification_pending_count("chat") == 2
    assert resumed.notification_coalesced("chat") == 0
    assert len(as_list(resumed_snap["subscriptions"])) >= 2
    resumed.end_compaction("chat")
    owner_events = resumed.deliver_notifications("chat")
    assert len(owner_events) == 2
    assert len({str(as_dict(event)["seq"]) for event in owner_events}) == 2
    assert resumed.deliver_notifications("chat") == []
    observer_events = resumed.deliver_notifications("obs")
    assert len(observer_events) == 1
    assert as_dict(observer_events[0])["read_only"] is True
    assert resumed.deliver_notifications("obs") == []
    resumed.close()


def test_notification_payload_schema_and_wait_notify_schema(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, yield_ms=0)
    schemas = {str(item["name"]): item for item in host.json_tool_schemas()}
    notify_schema = as_dict(schemas["terminal_notify"])
    notify_params = as_dict(notify_schema["parameters"])
    assert "run_id" in notify_params
    assert as_dict(notify_params["run_id"])["required"] is False
    wait_schema = as_dict(schemas["terminal_wait"])
    assert set(as_dict(wait_schema["parameters"])) == {
        "id",
        "cursor",
        "timeout_ms",
    }
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "worker", "code": "print('ok')"},
        )
    )
    host.call_json_tool(
        "chat",
        "main",
        "terminal_notify",
        {"id": "worker", "run_id": run["run_id"]},
    )
    delivered = host.deliver_notifications("chat")
    assert len(delivered) == 1
    event = as_dict(delivered[0])
    payload = assert_notification_payload(event)
    assert set(payload) == ALLOWED_PAYLOAD
    assert payload["status"] == "ok"
    assert payload["exit_code"] == 0
    assert payload["run_id"] == run["run_id"]
    host.close()
