# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-09 durable terminal registry, snapshots, deltas and compaction tests."""

from __future__ import annotations

import json
import pathlib
import shutil
import sys
import threading
import time
from typing import cast

from automata_runtime.terminal_host import TerminalHost

ROOT = pathlib.Path(__file__).resolve().parents[2]
GOLDEN = ROOT / "docs" / "golden" / "terminal-snapshots"


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed."""
    assert isinstance(value, list)
    return cast("list[object]", value)


class Clock:
    """Deterministic millisecond clock for golden and persistence tests."""

    def __init__(self) -> None:
        """Start the deterministic clock at 1000 ms."""
        self.value = 1000

    def __call__(self) -> int:
        """Advance one millisecond and return it."""
        self.value += 1
        return self.value


def wait_for_state(host: TerminalHost, chat: str, terminal_id: str, state: str) -> None:
    """Wait until one terminal enters a state."""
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


def test_registry_persists_every_field_subscriptions_tombstones_and_restart_interrupts(  # noqa: PLR0915
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    clock = Clock()
    host = TerminalHost(
        ws,
        state_dir=state,
        clock=clock,
        workspaces={"obs": ws},
    )
    host.call_json_tool(
        "owner",
        "main",
        "terminal_create",
        {"id": "worker", "purpose": "worker purpose"},
    )
    host.call_json_tool(
        "owner",
        "main",
        "terminal_update",
        {"id": "worker", "purpose": "updated purpose"},
    )
    run = as_dict(
        host.call_json_tool(
            "owner", "main", "terminal_run", {"id": "worker", "code": "print('hello')"}
        )
    )
    assert run["state"] == "ok"
    run_id = str(run["run_id"])
    host.call_json_tool(
        "owner", "main", "terminal_notify", {"id": "worker", "run_id": run_id}
    )
    host.call_json_tool(
        "obs", "obs", "terminal_notify", {"id": "worker", "run_id": run_id}
    )
    host.call_json_tool("owner", "main", "terminal_create", {"id": "dead"})
    host.call_json_tool(
        "owner",
        "main",
        "terminal_terminate",
        {"id": "dead", "reason": "done", "transcript_ref": "t-dead"},
    )
    host.call_json_tool(
        "owner",
        "main",
        "terminal_create",
        {"id": "prog", "kind": "program", "purpose": "program"},
    )
    program = as_dict(
        host.call_json_tool(
            "owner",
            "main",
            "terminal_start",
            {"id": "prog", "argv": [sys.executable, "-c", "print('ok')"]},
        )
    )
    assert program["exit_status"] == 0
    script = ws / "spawn_tree.py"
    script.write_text(
        "import subprocess, sys, time\n"
        "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'])\n"
        "open('child.pid', 'w', encoding='utf-8').write(str(child.pid))\n"
        "time.sleep(30)\n",
        encoding="utf-8",
    )
    host.call_json_tool(
        "owner",
        "main",
        "terminal_create",
        {"id": "longrun", "kind": "program", "purpose": "long"},
    )
    start_result: dict[str, object] = {}

    def run_program() -> None:
        start_result.update(
            as_dict(
                host.call_json_tool(
                    "owner",
                    "main",
                    "terminal_start",
                    {"id": "longrun", "argv": [sys.executable, str(script)]},
                )
            )
        )

    thread = threading.Thread(target=run_program)
    thread.start()
    wait_for_file(ws / "child.pid")
    child_pid = int((ws / "child.pid").read_text(encoding="utf-8"))
    wait_for_state(host, "owner", "longrun", "running")
    dead_transcript = host.transcript("t-dead")
    state_file = state / "terminal-registry.json"
    assert state_file.is_file()
    assert state_file.stat().st_mode & 0o777 == 0o600
    assert state.stat().st_mode & 0o777 == 0o700
    persisted = json.loads(state_file.read_text(encoding="utf-8"))
    chat_data = as_dict(as_dict(persisted["chats"])["owner"])
    assert as_dict(chat_data["limits"]) == {
        "max_terminals": 16,
        "max_purpose_chars": 128,
    }
    assert chat_data["policy_profile"] == "terminal-default"

    host.close()
    thread.join(timeout=3.0)
    assert not thread.is_alive()
    wait_for_gone(child_pid)
    journal_len = len(host.journal)

    reloaded = TerminalHost(
        ws,
        state_dir=state,
        clock=clock,
        workspaces={"obs": ws},
    )
    snapshot = reloaded.snapshot("owner")
    by_id = {
        str(as_dict(row)["id"]): as_dict(row) for row in as_list(snapshot["terminals"])
    }
    assert {"main", "worker", "prog", "longrun"} <= set(by_id)
    assert "dead" not in by_id
    for row in by_id.values():
        assert row["state"] == "interrupted"
    worker = reloaded._chats["owner"].terminals["worker"]
    assert worker.purpose == "updated purpose"
    assert worker.interrupt_reason == "daemon_restart"
    assert worker.cursor.startswith("c0:")
    assert worker.unread >= 1
    assert worker.runs[-1]["stdout_text"] == "hello\n"
    assert worker.runs[-1]["state"] == "ok"
    assert any(
        as_dict(event)["kind"] == "terminal_state"
        and as_dict(as_dict(event)["payload"]).get("reason") == "daemon_restart"
        for event in worker.events
    )
    assert by_id["prog"]["state"] == "interrupted"
    assert reloaded._chats["owner"].terminals["prog"].program_result is not None
    assert reloaded._chats["owner"].terminals["longrun"].program_process is None
    tombstones = {
        str(as_dict(row)["id"]): as_dict(row) for row in as_list(snapshot["tombstones"])
    }
    assert tombstones["dead"]["reason"] == "done"
    assert tombstones["dead"]["transcript_ref"] == "t-dead"
    assert reloaded.transcript("t-dead") == dead_transcript
    assert len(reloaded.journal) == journal_len
    owner_subs = as_list(snapshot["subscriptions"])
    assert len(owner_subs) == 1
    observer_snapshot = reloaded.snapshot("obs", "owner")
    assert observer_snapshot["read_only"] is True
    assert len(as_list(observer_snapshot["subscriptions"])) == 1
    assert reloaded.notifications_for("owner")
    assert reloaded.notifications_for("obs")
    delivered_owner = reloaded.deliver_notifications("owner")
    assert len(delivered_owner) == 1
    assert delivered_owner[0]["kind"] == "notification"
    assert reloaded.deliver_notifications("owner") == []
    delivered_obs = reloaded.deliver_notifications("obs")
    assert len(delivered_obs) == 1
    assert delivered_obs[0]["read_only"] is True
    assert reloaded.deliver_notifications("obs") == []
    created = reloaded.call_json_tool(
        "owner", "main", "terminal_create", {"id": "after_resume"}
    )
    assert as_dict(created)["state"] == "idle"
    reloaded.close()


def test_compaction_snapshot_and_exactly_once_notification_delivery(  # noqa: PLR0915
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    clock = Clock()
    host = TerminalHost(
        ws,
        state_dir=state,
        clock=clock,
        workspaces={"obs": ws},
        yield_ms=0,
    )
    for terminal_id, purpose in (
        ("alpha", "long running terminal"),
        ("beta", "idle helper"),
        ("gamma", "another helper"),
    ):
        host.call_json_tool(
            "owner",
            "main",
            "terminal_create",
            {"id": terminal_id, "purpose": purpose},
        )
    result: dict[str, object] = {}

    def run_loop() -> None:
        result.update(
            as_dict(
                host.call_json_tool(
                    "owner",
                    "main",
                    "terminal_run",
                    {
                        "id": "alpha",
                        "code": "print('started', flush=True)\nwhile True:\n    pass",
                        "timeout_ms": 5000,
                    },
                )
            )
        )

    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_state(host, "owner", "alpha", "running")
    host.call_json_tool("owner", "main", "terminal_notify", {"id": "alpha"})
    host.call_json_tool("obs", "obs", "terminal_notify", {"id": "alpha"})
    during = as_dict(host.begin_compaction("owner"))
    assert during["generated_from"] == "compaction"
    assert during["compacting"] is True
    assert any(
        as_dict(row)["id"] == "alpha" and as_dict(row)["state"] == "running"
        for row in as_list(during["terminals"])
    )
    host.call_json_tool("owner", "main", "terminal_interrupt", {"id": "alpha"})
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    assert result["state"] == "cancelled"
    after = as_dict(host.snapshot("owner", generated_from="compaction"))
    assert after["compacting"] is True
    rows = {
        str(as_dict(row)["id"]): as_dict(row) for row in as_list(after["terminals"])
    }
    assert rows["alpha"]["state"] == "idle"
    assert rows["alpha"]["purpose"] == "long running terminal"
    assert rows["beta"]["purpose"] == "idle helper"
    assert rows["gamma"]["purpose"] == "another helper"
    assert int(str(rows["alpha"]["unread"])) >= 1
    assert len(as_list(after["subscriptions"])) == 1
    pending = [as_dict(item) for item in as_list(after["pending_notifications"])]
    assert len(pending) == 1
    assert pending[0]["kind"] == "notification"
    assert pending[0]["read_only"] is False
    assert as_dict(pending[0]["payload"])["state"] == "cancelled"
    observer_after = as_dict(host.snapshot("obs", "owner", generated_from="compaction"))
    observer_pending = [
        as_dict(item) for item in as_list(observer_after["pending_notifications"])
    ]
    assert len(observer_pending) == 1
    assert observer_pending[0]["read_only"] is True
    host.close()

    reloaded = TerminalHost(
        ws,
        state_dir=state,
        clock=clock,
        workspaces={"obs": ws},
        yield_ms=0,
    )
    resumed = as_dict(reloaded.snapshot("owner", generated_from="compaction"))
    assert resumed["compacting"] is True
    assert len(as_list(resumed["pending_notifications"])) == 1
    reloaded.end_compaction("owner")
    delivered = reloaded.deliver_notifications("owner")
    assert len(delivered) == 1
    assert delivered[0]["kind"] == "notification"
    assert as_dict(delivered[0]["payload"])["state"] == "cancelled"
    assert reloaded.deliver_notifications("owner") == []
    observer_delivered = reloaded.deliver_notifications("obs")
    assert len(observer_delivered) == 1
    assert observer_delivered[0]["read_only"] is True
    assert reloaded.deliver_notifications("obs") == []
    final = as_dict(reloaded.snapshot("owner"))
    assert final["compacting"] is False
    assert as_list(final["pending_notifications"]) == []
    reloaded.close()


def test_python_created_terminal_appears_in_delta_and_snapshot_immediately(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    host = TerminalHost(ws, state_dir=state, clock=Clock())
    run = host.run_python(
        "chat",
        "main",
        "automata.terminal.create('py_created', purpose='from python')\n"
        "print('created')",
    )
    assert run["state"] == "ok"
    assert "py_created" in host._chats["chat"].terminals
    deltas = host.pending_deltas("chat")
    assert any(
        delta["kind"] == "created" and as_dict(delta["terminal"])["id"] == "py_created"
        for delta in deltas
    )
    snapshot = as_dict(host.snapshot("chat"))
    rows = {
        str(as_dict(row)["id"]): as_dict(row) for row in as_list(snapshot["terminals"])
    }
    assert rows["py_created"]["purpose"] == "from python"
    assert rows["py_created"]["state"] == "idle"
    consumed = host.pending_deltas("chat", consume=True)
    assert consumed
    assert host.pending_deltas("chat") == []
    host.run_python(
        "chat",
        "main",
        "automata.terminal.terminate('py_created', reason='done', transcript_ref='t-py')",
    )
    terminate_deltas = host.pending_deltas("chat")
    assert any(
        delta["kind"] == "terminated"
        and as_dict(delta["terminal"])["id"] == "py_created"
        for delta in terminate_deltas
    )
    after = as_dict(host.snapshot("chat"))
    assert "py_created" not in {
        str(as_dict(row)["id"]) for row in as_list(after["terminals"])
    }
    assert "py_created" in {
        str(as_dict(row)["id"]) for row in as_list(after["tombstones"])
    }
    host.close()


def _golden_snapshot_json(snapshot: dict[str, object]) -> str:
    return json.dumps(snapshot, indent=2, sort_keys=True) + "\n"


def test_golden_snapshots_zero_one_many_states_and_compact_budget(  # noqa: PLR0915
    tmp_path: pathlib.Path,
) -> None:
    zero_ws = tmp_path / "zero"
    zero_ws.mkdir()
    zero = TerminalHost(zero_ws, clock=Clock())
    assert _golden_snapshot_json(zero.snapshot("chat")) == (
        GOLDEN / "zero.json"
    ).read_text(encoding="utf-8")
    zero.close()

    one_ws = tmp_path / "one"
    one_ws.mkdir()
    one = TerminalHost(one_ws, clock=Clock())
    one.call_json_tool(
        "chat",
        "main",
        "terminal_create",
        {"id": "helper", "purpose": "helper terminal"},
    )
    assert _golden_snapshot_json(one.snapshot("chat")) == (
        GOLDEN / "one.json"
    ).read_text(encoding="utf-8")
    one.close()

    many_ws = tmp_path / "many"
    many_ws.mkdir()
    many = TerminalHost(many_ws, clock=Clock())
    for index in range(1, 16):
        many.call_json_tool(
            "chat",
            "main",
            "terminal_create",
            {
                "id": f"t{index:02d}",
                "purpose": "purpose-" + str(index) + "-" + "x" * 100,
            },
        )
    many_snapshot = many.snapshot("chat", max_chars=1200)
    assert _golden_snapshot_json(many_snapshot) == (GOLDEN / "many.json").read_text(
        encoding="utf-8"
    )
    budget = as_dict(many_snapshot["budget"])
    assert budget["max_chars"] == 1200
    assert budget["truncated"] is True
    compact = json.dumps(many_snapshot, sort_keys=True, separators=(",", ":"))
    assert len(compact) <= 1200
    assert len(compact) == budget["used_chars"]
    many.close()

    states_ws = tmp_path / "states"
    states_ws.mkdir()
    states = TerminalHost(states_ws, clock=Clock(), yield_ms=0)
    states.call_json_tool(
        "chat",
        "main",
        "terminal_create",
        {"id": "prog", "kind": "program", "purpose": "program"},
    )
    states.call_json_tool(
        "chat",
        "main",
        "terminal_start",
        # A fixed command keeps the golden byte-identical in any checkout;
        # sys.executable would bake this machine's venv path into it.
        {"id": "prog", "argv": ["python3", "-c", "print('ok')"]},
    )
    states.call_json_tool(
        "chat", "main", "terminal_create", {"id": "dead", "purpose": "retire me"}
    )
    states.call_json_tool(
        "chat",
        "main",
        "terminal_terminate",
        {"id": "dead", "reason": "done", "transcript_ref": "t-dead"},
    )
    long_id = "a" * 32
    states.call_json_tool(
        "chat",
        "main",
        "terminal_create",
        {"id": long_id, "purpose": "p" * 128},
    )
    states.call_json_tool(
        "chat", "main", "terminal_create", {"id": "running", "purpose": "long run"}
    )
    result: dict[str, object] = {}

    def run_loop() -> None:
        result.update(
            as_dict(
                states.call_json_tool(
                    "chat",
                    "main",
                    "terminal_run",
                    {
                        "id": "running",
                        "code": "while True:\n    pass",
                        "timeout_ms": 5000,
                    },
                )
            )
        )

    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_state(states, "chat", "running", "running")
    states_snapshot = states.snapshot("chat")
    assert _golden_snapshot_json(states_snapshot) == (GOLDEN / "states.json").read_text(
        encoding="utf-8"
    )
    states_by_id = {
        str(as_dict(row)["id"]): as_dict(row)
        for row in as_list(states_snapshot["terminals"])
    }
    assert states_by_id["main"]["state"] == "idle"
    assert states_by_id["prog"]["state"] == "exited"
    assert states_by_id["running"]["state"] == "running"
    assert states_by_id[long_id]["state"] == "idle"
    assert as_dict(as_list(states_snapshot["tombstones"])[0])["id"] == "dead"
    assert as_list(states_snapshot["terminals"]) == [
        states._chats["chat"].terminals[terminal_id].summary("chat")
        for terminal_id in sorted(states._chats["chat"].terminals)
    ]
    states.call_json_tool("chat", "main", "terminal_interrupt", {"id": "running"})
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    states.close()


def test_restart_interrupted_python_terminal_resumes_on_next_run(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    host = TerminalHost(ws, state_dir=state, yield_ms=20)
    result: dict[str, object] = {}

    def run_loop() -> None:
        result.update(
            as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_run",
                    {"id": "main", "code": "while True:\n    pass", "timeout_ms": 5000},
                )
            )
        )

    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_state(host, "chat", "main", "running")
    crash_state = tmp_path / "crash-state"
    shutil.copytree(state, crash_state)
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "main"})
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    host.close()

    resumed = TerminalHost(ws, state_dir=crash_state, yield_ms=0)
    try:
        before = as_dict(resumed.snapshot("chat", max_chars=65536))
        row = {
            str(as_dict(item)["id"]): as_dict(item)
            for item in as_list(before["terminals"])
        }["main"]
        assert row["state"] == "interrupted"
        assert int(str(row["unread"])) >= 1
        run = as_dict(
            resumed.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "main", "code": "print('resumed')"},
            )
        )
        assert run["state"] == "ok", run
        assert "resumed" in str(run["stdout_text"])
        session = resumed._chats["chat"].terminals["main"]
        seqs = [event.get("seq") for event in session.events]
        assert seqs == list(range(1, len(seqs) + 1))
        assert session.cursor == f"c0:{session.event_seq}"
    finally:
        resumed.close()
