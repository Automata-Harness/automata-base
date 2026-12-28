# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-15 stress, tracing, concurrent completion and reload-under-load tests."""

from __future__ import annotations

import json
import shutil
import sys
import threading
from typing import TYPE_CHECKING, cast

from automata_runtime.terminal_host import TerminalHost
from automata_runtime.terminal_stress import (
    RELOAD_SCHEMA,
    SCHEMA,
    run_reload_schedule,
    run_reload_stress,
    run_schedule,
    run_stress,
)

if TYPE_CHECKING:
    import pathlib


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


def test_concurrent_terminal_runs_isolate_output_and_restore_stdout(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "alpha"})
    host.call_json_tool("chat", "main", "terminal_create", {"id": "beta"})
    barrier = threading.Barrier(3)
    results: dict[str, dict[str, object]] = {}
    original_stdout = sys.stdout
    original_stderr = sys.stderr

    def run(terminal_id: str, marker: str) -> None:
        barrier.wait()
        results[terminal_id] = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {
                    "id": terminal_id,
                    "code": (
                        "import time\n"
                        f"print({marker!r}, flush=True)\n"
                        "time.sleep(0.05)\n"
                        f"print({marker!r}, flush=True)\n"
                    ),
                },
            )
        )

    threads = [
        threading.Thread(target=run, args=("alpha", "ALPHA")),
        threading.Thread(target=run, args=("beta", "BETA")),
    ]
    for thread in threads:
        thread.start()
    barrier.wait()
    for thread in threads:
        thread.join(timeout=3.0)
    assert all(not thread.is_alive() for thread in threads)
    assert sys.stdout is original_stdout
    assert sys.stderr is original_stderr
    assert results["alpha"]["state"] == "ok"
    assert results["beta"]["state"] == "ok"
    assert results["alpha"]["stdout_text"] == "ALPHA\nALPHA\n"
    assert results["beta"]["stdout_text"] == "BETA\nBETA\n"
    host.close()


def test_delta_sequence_survives_consume_and_reload(tmp_path: pathlib.Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    host = TerminalHost(ws, state_dir=state, yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    first = host.pending_deltas("chat")
    assert first
    host.pending_deltas("chat", consume=True)
    assert host.pending_deltas("chat") == []
    host.call_json_tool(
        "chat", "main", "terminal_run", {"id": "worker", "code": "print('next')"}
    )
    second = host.pending_deltas("chat")
    assert second
    assert as_int(second[0]["seq"]) > as_int(first[-1]["seq"])
    last_seq = as_int(second[-1]["seq"])
    host.pending_deltas("chat", consume=True)
    host.close()
    reloaded = TerminalHost(ws, state_dir=state, yield_ms=0)
    reloaded.call_json_tool("chat", "main", "terminal_create", {"id": "resumed"})
    reloaded.call_json_tool(
        "chat", "main", "terminal_run", {"id": "resumed", "code": "print('resume')"}
    )
    third = reloaded.pending_deltas("chat")
    assert third
    assert as_int(third[0]["seq"]) > last_seq
    reloaded.close()


def test_run_start_emits_running_state_delta(tmp_path: pathlib.Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    host.pending_deltas("chat", consume=True)
    host.call_json_tool(
        "chat", "main", "terminal_run", {"id": "worker", "code": "print('delta')"}
    )
    deltas = host.pending_deltas("chat")
    states = [
        str(as_dict(delta["terminal"]).get("state"))
        for delta in deltas
        if isinstance(delta.get("terminal"), dict)
    ]
    running = [
        as_dict(delta)
        for delta in deltas
        if as_dict(delta.get("terminal")).get("state") == "running"
    ]
    assert running
    assert any(
        as_dict(delta.get("terminal")).get("state") == "idle" for delta in deltas
    )
    assert states  # running and final idle deltas are both present
    host.close()


def test_duplicate_notify_while_running_reuses_active_subscription(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=20)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    running = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "worker", "code": "while True:\n    pass", "timeout_ms": 5000},
        )
    )
    assert running["state"] == "running"
    host.call_json_tool("chat", "main", "terminal_notify", {"id": "worker"})
    host.call_json_tool("chat", "main", "terminal_notify", {"id": "worker"})
    active = [
        sub
        for sub in host._subscriptions
        if sub.get("terminal_id") == "worker" and sub.get("active")
    ]
    assert len(active) == 1
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
    host.call_json_tool(
        "chat", "main", "terminal_wait", {"id": "worker", "timeout_ms": 2000}
    )
    delivered = host.deliver_notifications("chat")
    assert len(delivered) == 1
    host.close()


def test_restart_reload_publishes_interrupted_notification_for_active_subscription(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    host = TerminalHost(ws, state_dir=state, yield_ms=20)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    running = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "worker", "code": "while True:\n    pass", "timeout_ms": 5000},
        )
    )
    assert running["state"] == "running"
    host.call_json_tool("chat", "main", "terminal_notify", {"id": "worker"})
    crash_state = tmp_path / "crash-state"
    shutil.copytree(state, crash_state)
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
    host.call_json_tool(
        "chat", "main", "terminal_wait", {"id": "worker", "timeout_ms": 2000}
    )
    host.close()
    resumed = TerminalHost(ws, state_dir=crash_state, yield_ms=0)
    snapshot = as_dict(resumed.snapshot("chat"))
    rows = {
        str(as_dict(row)["id"]): as_dict(row) for row in as_list(snapshot["terminals"])
    }
    assert rows["worker"]["state"] == "interrupted"
    assert as_int(rows["worker"]["unread"]) >= 1
    pending = resumed.notifications_for("chat")
    assert pending
    assert any(
        as_dict(as_dict(event)["payload"]).get("state") == "interrupted"
        for event in pending
    )
    assert resumed.deliver_notifications("chat")
    assert resumed.deliver_notifications("chat") == []
    resumed.close()


def test_randomized_stress_schedules_cover_compaction_resume_and_completion(
    tmp_path: pathlib.Path,
) -> None:
    result = run_stress(12, base_dir=tmp_path)
    assert result["schema"] == SCHEMA
    assert result["schedules"] == 12
    assert result["failed"] == 0
    operations = {
        str(op)
        for summary in as_list(result["summaries"])
        for op in as_list(as_dict(summary)["operations"])
    }
    assert {
        "begin_compaction",
        "quick_run",
        "crash_reload",
        "clean_reload",
    } <= operations
    seed_zero = run_schedule(0, base_dir=tmp_path)
    assert seed_zero["failures"] == []
    assert as_list(seed_zero["operations"])[-1] == "post_reload_run"
    events = [as_dict(item) for item in as_list(seed_zero["trace"])]
    assert any(item["kind"] == "terminal_event" for item in events)
    assert any(item["event_id"] is not None for item in events)
    assert any(item["cursor"] is not None for item in events)


def test_package_generation_hash_tracks_package_content(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    package = tmp_path / "pkg"
    package.mkdir()
    (package / "mod.py").write_text(
        "def list_items():\n    return {'version': 'v1'}\n", encoding="utf-8"
    )
    descriptors: list[dict[str, object]] = [
        {
            "namespace": "todo",
            "directory": str(package),
            "tools": [
                {
                    "name": "list_items",
                    "module": "mod",
                    "attribute": "list_items",
                }
            ],
        }
    ]
    host = TerminalHost(ws, packages=descriptors, yield_ms=0)
    first = host._compute_generation()
    (package / "mod.py").write_text(
        "def list_items():\n    return {'version': 'v2'}\n", encoding="utf-8"
    )
    host._package_generation_cache = None
    second = host._compute_generation()
    assert second != first
    host.close()


def test_reload_under_load_stress_covers_failure_swap_permissions_and_drain(
    tmp_path: pathlib.Path,
) -> None:
    result = run_reload_stress(3, base_dir=tmp_path)
    assert result["schema"] == RELOAD_SCHEMA
    assert result["failed"] == 0
    for summary in as_list(result["summaries"]):
        operations = {str(op) for op in as_list(as_dict(summary)["operations"])}
        assert {
            "failed_stage",
            "commit_generation",
            "new_call_and_permission",
            "drain_old",
        } <= operations
    crash = run_reload_schedule(0, base_dir=tmp_path)
    assert crash["failures"] == []
    assert "crash_reload" in as_list(crash["operations"])
    events = [as_dict(item) for item in as_list(crash["trace"])]
    assert any(item["kind"] == "stage_failed" for item in events)
    assert any(item["kind"] == "generation_committed" for item in events)
    assert json.dumps(crash, sort_keys=True)
