# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: B023, PLR0915
"""T-08 cross-Chat-Session read-only ACL, visibility and redaction tests."""

from __future__ import annotations

import json
import sys
import threading
import time
from typing import TYPE_CHECKING, cast

if TYPE_CHECKING:
    import pathlib

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.terminal_host import TerminalHost


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed."""
    assert isinstance(value, list)
    return cast("list[object]", value)


def wait_for_running(host: TerminalHost, chat: str, terminal_id: str) -> None:
    """Wait until a background terminal run enters running."""
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline:
        session = host._chats[chat].terminals.get(terminal_id)
        if session is not None and session.state == "running":
            return
        time.sleep(0.002)
    raise AssertionError(f"{terminal_id} never entered running")


def wait_for_text(
    host: TerminalHost, chat: str, terminal_id: str, text: str
) -> dict[str, object]:
    """Poll observer read until streamed text contains the marker."""
    deadline = time.monotonic() + 2.0
    last: dict[str, object] = {}
    while time.monotonic() < deadline:
        last = as_dict(
            host.call_json_tool(
                chat,
                chat,
                "terminal_read",
                {"id": terminal_id, "cursor": None, "limit": 16384},
            )
        )
        if text in str(last.get("text", "")):
            return last
        time.sleep(0.005)
    raise AssertionError(f"observer never saw {text!r}: {last!r}")


def denied_code(call: object) -> str:
    """Run one call expecting a typed refusal and return its code."""
    assert callable(call)
    with pytest.raises(AutomataToolError) as refused:
        call()
    return refused.value.code


def test_exhaustive_acl_matrix_owner_observer_other_workspace_and_terminated(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    other_ws = tmp_path / "other_ws"
    ws.mkdir()
    other_ws.mkdir()
    host = TerminalHost(ws, workspaces={"obs": ws, "other": other_ws})
    host.call_json_tool(
        "owner", "main", "terminal_create", {"id": "worker", "purpose": "p"}
    )
    host.call_json_tool(
        "owner",
        "main",
        "terminal_create",
        {"id": "prog", "kind": "program", "purpose": "p"},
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
        {"id": "deadprog", "kind": "program"},
    )
    host.call_json_tool(
        "owner",
        "main",
        "terminal_terminate",
        {
            "id": "deadprog",
            "reason": "done",
            "transcript_ref": "t-deadprog",
        },
    )

    # create: every caller creates only in its own chat; retired ids refuse.
    assert (
        as_dict(
            host.call_json_tool("owner", "main", "terminal_create", {"id": "owner2"})
        )["chat_session_id"]
        == "owner"
    )
    assert (
        as_dict(host.call_json_tool("obs", "obs", "terminal_create", {"id": "obs2"}))[
            "chat_session_id"
        ]
        == "obs"
    )
    assert (
        as_dict(
            host.call_json_tool("other", "other", "terminal_create", {"id": "other2"})
        )["chat_session_id"]
        == "other"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner", "main", "terminal_create", {"id": "dead"}
            )
        )
        == "terminal.terminated"
    )

    # list: own plus same-workspace observers; other workspace hidden.
    owner_rows = {
        str(as_dict(row)["id"]): as_dict(row)
        for row in as_list(host.call_json_tool("owner", "main", "terminal_list", {}))
    }
    assert {"main", "worker", "prog", "owner2"} <= set(owner_rows)
    assert "dead" not in owner_rows
    obs_rows = {
        str(as_dict(row)["id"]): as_dict(row)
        for row in as_list(host.call_json_tool("obs", "obs", "terminal_list", {}))
    }
    assert obs_rows["worker"]["read_only"] is True
    assert obs_rows["obs2"]["read_only"] is False
    assert "dead" not in obs_rows
    other_rows = {
        str(as_dict(row)["id"]): as_dict(row)
        for row in as_list(host.call_json_tool("other", "other", "terminal_list", {}))
    }
    assert "worker" not in other_rows
    assert "main" in other_rows
    assert other_rows["main"]["read_only"] is False

    # read-only tools across the matrix.
    read_cases: tuple[tuple[str, dict[str, object]], ...] = (
        ("terminal_status", {"id": "worker"}),
        ("terminal_read", {"id": "worker"}),
        ("terminal_wait", {"id": "worker", "timeout_ms": 0}),
    )
    for tool, args in read_cases:
        owner_result = as_dict(host.call_json_tool("owner", "main", tool, args))
        assert owner_result.get("read_only") is not True, tool
        observer_result = as_dict(host.call_json_tool("obs", "obs", tool, args))
        assert observer_result.get("read_only") is True, tool
        assert (
            denied_code(lambda: host.call_json_tool("other", "other", tool, args))
            == "permission.denied"
        )
        assert (
            denied_code(
                lambda: host.call_json_tool("owner", "main", tool, {"id": "dead"})
            )
            == "terminal.terminated"
        )
        assert (
            denied_code(lambda: host.call_json_tool("obs", "obs", tool, {"id": "dead"}))
            == "terminal.terminated"
        )
        assert (
            denied_code(
                lambda: host.call_json_tool("other", "other", tool, {"id": "dead"})
            )
            == "permission.denied"
        )

    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner", "main", "terminal_notify", {"id": "worker"}
            )
        )
        == "terminal.no_active_run"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "obs", "obs", "terminal_notify", {"id": "worker"}
            )
        )
        == "terminal.no_active_run"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "other", "other", "terminal_notify", {"id": "worker"}
            )
        )
        == "permission.denied"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner", "main", "terminal_notify", {"id": "dead"}
            )
        )
        == "terminal.terminated"
    )

    # mutations: observer and other-workspace caller fail before side effects.
    worker_runs = len(host._chats["owner"].terminals["worker"].runs)
    owner_run = as_dict(
        host.call_json_tool(
            "owner", "main", "terminal_run", {"id": "worker", "code": "1 + 1"}
        )
    )
    assert owner_run["state"] == "ok"
    for caller, caller_terminal in (("obs", "obs"), ("other", "other")):
        assert (
            denied_code(
                lambda: host.call_json_tool(
                    caller,
                    caller_terminal,
                    "terminal_run",
                    {"id": "worker", "code": "2 + 2"},
                )
            )
            == "permission.denied"
        )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner", "main", "terminal_run", {"id": "dead", "code": "1"}
            )
        )
        == "terminal.terminated"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "obs", "obs", "terminal_run", {"id": "dead", "code": "1"}
            )
        )
        == "permission.denied"
    )
    assert len(host._chats["owner"].terminals["worker"].runs) == worker_runs + 1

    updated = as_dict(
        host.call_json_tool(
            "owner",
            "main",
            "terminal_update",
            {"id": "worker", "purpose": "updated"},
        )
    )
    assert updated["purpose"] == "updated"
    for caller, caller_terminal in (("obs", "obs"), ("other", "other")):
        assert (
            denied_code(
                lambda: host.call_json_tool(
                    caller,
                    caller_terminal,
                    "terminal_update",
                    {"id": "worker", "purpose": "hijack"},
                )
            )
            == "permission.denied"
        )
    assert host._chats["owner"].terminals["worker"].purpose == "updated"
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner", "main", "terminal_update", {"id": "dead", "purpose": "x"}
            )
        )
        == "terminal.terminated"
    )

    owner_start = as_dict(
        host.call_json_tool(
            "owner",
            "main",
            "terminal_start",
            {"id": "prog", "argv": [sys.executable, "-c", "print('ok')"]},
        )
    )
    assert owner_start["exit_status"] == 0
    for caller, caller_terminal in (("obs", "obs"), ("other", "other")):
        assert (
            denied_code(
                lambda: host.call_json_tool(
                    caller,
                    caller_terminal,
                    "terminal_start",
                    {"id": "prog", "argv": [sys.executable, "-c", "print('no')"]},
                )
            )
            == "permission.denied"
        )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner",
                "main",
                "terminal_start",
                {"id": "deadprog", "argv": [sys.executable, "-c", "pass"]},
            )
        )
        == "terminal.terminated"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "obs",
                "obs",
                "terminal_start",
                {"id": "deadprog", "argv": [sys.executable, "-c", "pass"]},
            )
        )
        == "permission.denied"
    )

    host.call_json_tool("owner", "main", "terminal_create", {"id": "term"})
    for caller, caller_terminal in (("obs", "obs"), ("other", "other")):
        assert (
            denied_code(
                lambda: host.call_json_tool(
                    caller,
                    caller_terminal,
                    "terminal_terminate",
                    {"id": "term", "reason": "x", "transcript_ref": "t-x"},
                )
            )
            == "permission.denied"
        )
    assert "term" in host._chats["owner"].terminals
    host.call_json_tool(
        "owner",
        "main",
        "terminal_terminate",
        {"id": "term", "reason": "done", "transcript_ref": "t-term"},
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner",
                "main",
                "terminal_terminate",
                {"id": "term", "reason": "again", "transcript_ref": "t-term2"},
            )
        )
        == "terminal.terminated"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "obs",
                "obs",
                "terminal_terminate",
                {"id": "term", "reason": "again", "transcript_ref": "t-term2"},
            )
        )
        == "permission.denied"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "owner", "main", "terminal_interrupt", {"id": "dead"}
            )
        )
        == "terminal.terminated"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "obs", "obs", "terminal_interrupt", {"id": "dead"}
            )
        )
        == "permission.denied"
    )

    # interrupt: owner may interrupt a running terminal; observers cannot.
    result: dict[str, object] = {}

    def run_loop() -> None:
        result.update(
            as_dict(
                host.call_json_tool(
                    "owner",
                    "main",
                    "terminal_run",
                    {
                        "id": "worker",
                        "code": "while True:\n    pass",
                        "timeout_ms": 5000,
                    },
                )
            )
        )

    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_running(host, "owner", "worker")
    owner_running_sub = as_dict(
        host.call_json_tool("owner", "main", "terminal_notify", {"id": "worker"})
    )
    assert owner_running_sub["read_only"] is False
    observer_running_sub = as_dict(
        host.call_json_tool("obs", "obs", "terminal_notify", {"id": "worker"})
    )
    assert observer_running_sub["read_only"] is True
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "obs", "obs", "terminal_interrupt", {"id": "worker"}
            )
        )
        == "permission.denied"
    )
    assert (
        denied_code(
            lambda: host.call_json_tool(
                "other", "other", "terminal_interrupt", {"id": "worker"}
            )
        )
        == "permission.denied"
    )
    interrupted = as_dict(
        host.call_json_tool("owner", "main", "terminal_interrupt", {"id": "worker"})
    )
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    assert interrupted["state"] == "idle"
    assert result["state"] == "cancelled"

    # Blocked attempts are journaled as policy refusals.
    refused = [
        (record.canonical, record.outcome, record.detail)
        for record in host.journal
        if record.chat_session_id in {"obs", "other"} and record.outcome == "refused"
    ]
    refused_names = {name for name, _outcome, _detail in refused}
    assert "automata.terminal.run" in refused_names
    assert "automata.terminal.start" in refused_names
    assert "automata.terminal.interrupt" in refused_names
    assert "automata.terminal.terminate" in refused_names
    assert "automata.terminal.update" in refused_names
    assert "automata.terminal.status" in refused_names
    assert "automata.terminal.read" in refused_names
    assert "automata.terminal.wait" in refused_names
    assert "automata.terminal.notify" in refused_names
    assert all("permission.denied" in detail for _n, _o, detail in refused)


def test_observer_streams_running_output_waits_notifies_and_cannot_touch_owner_kernel(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, workspaces={"obs": ws})
    host.call_json_tool(
        "owner", "main", "terminal_create", {"id": "worker", "purpose": "run"}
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
                        "id": "worker",
                        "code": "print('streamed line', flush=True)\nmarker = 42\nwhile True:\n    pass",
                        "timeout_ms": 5000,
                    },
                )
            )
        )

    thread = threading.Thread(target=run_loop)
    thread.start()
    wait_for_running(host, "owner", "worker")
    observer_sub = as_dict(
        host.call_json_tool("obs", "obs", "terminal_notify", {"id": "worker"})
    )
    assert observer_sub["read_only"] is True
    host.call_json_tool("owner", "main", "terminal_notify", {"id": "worker"})
    streamed = wait_for_text(host, "obs", "worker", "streamed line")
    assert streamed["read_only"] is True
    assert "streamed line" in str(streamed["text"])
    assert "namespace" not in json.dumps(streamed)
    assert "marker" not in json.dumps(streamed)
    wait_running = as_dict(
        host.call_json_tool(
            "obs",
            "obs",
            "terminal_wait",
            {"id": "worker", "timeout_ms": 10},
        )
    )
    assert wait_running["read_only"] is True
    assert wait_running["timed_out"] is True
    assert "namespace" not in json.dumps(wait_running)
    assert "marker" not in json.dumps(wait_running)
    status_running = as_dict(
        host.call_json_tool("obs", "obs", "terminal_status", {"id": "worker"})
    )
    assert status_running["read_only"] is True
    assert "namespace" not in json.dumps(status_running)
    assert "marker" not in json.dumps(status_running)

    mutation_cases: tuple[tuple[str, dict[str, object]], ...] = (
        ("terminal_run", {"id": "worker", "code": "1"}),
        ("terminal_start", {"id": "worker", "argv": [sys.executable, "-c", "pass"]}),
        ("terminal_update", {"id": "worker", "purpose": "hijack"}),
        ("terminal_interrupt", {"id": "worker"}),
        (
            "terminal_terminate",
            {"id": "worker", "reason": "x", "transcript_ref": "t-x"},
        ),
    )
    for tool, args in mutation_cases:
        assert (
            denied_code(
                lambda tool=tool, args=args: host.call_json_tool(
                    "obs", "obs", tool, args
                )
            )
            == "permission.denied"
        )
    host.call_json_tool("owner", "main", "terminal_interrupt", {"id": "worker"})
    thread.join(timeout=2.0)
    assert not thread.is_alive()
    assert result["state"] == "cancelled"
    assert host._chats["owner"].terminals["worker"].namespace["marker"] == 42
    completed = as_dict(
        host.call_json_tool(
            "obs", "obs", "terminal_read", {"id": "worker", "cursor": None}
        )
    )
    assert completed["read_only"] is True
    assert "streamed line" in str(completed["text"])
    wait_done = as_dict(
        host.call_json_tool(
            "obs", "obs", "terminal_wait", {"id": "worker", "timeout_ms": 0}
        )
    )
    assert wait_done["state"] == "idle"
    assert wait_done["read_only"] is True
    observer_notifications = host.notifications_for("obs")
    assert observer_notifications
    assert observer_notifications[-1]["kind"] == "notification"
    assert observer_notifications[-1]["read_only"] is True
    assert as_dict(observer_notifications[-1]["payload"])["state"] == "cancelled"
    owner_notifications = host.notifications_for("owner")
    assert owner_notifications
    assert owner_notifications[-1]["read_only"] is False
    owner_refused = [
        record
        for record in host.journal
        if record.chat_session_id == "obs" and record.outcome == "refused"
    ]
    assert owner_refused
    assert all("permission.denied" in record.detail for record in owner_refused)


def test_secret_redaction_covers_output_arguments_env_errors_snapshot_journal_and_artifacts(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    secret = "canary-secret-value-" + "12345"
    pattern_secret = "sk-live-" + "1234567890"
    host = TerminalHost(ws, secrets=[secret], workspaces={"obs": ws})
    host.call_json_tool(
        "owner",
        "main",
        "terminal_create",
        {"id": "worker", "purpose": "purpose " + secret},
    )
    host.call_json_tool(
        "owner",
        "main",
        "terminal_create",
        {"id": "prog", "kind": "program"},
    )
    code = (
        "automata.fs.write('note.txt', '" + secret + "')\n"
        "print('out " + secret + "')\n"
        "raise ValueError('boom " + secret + "')\n"
    )
    run = as_dict(
        host.call_json_tool(
            "owner", "main", "terminal_run", {"id": "worker", "code": code}
        )
    )
    assert run["state"] == "error"
    assert secret not in json.dumps(run)
    assert "[REDACTED]" in str(run["exception"])
    assert "[REDACTED]" in str(run["stdout_text"])
    run_id = str(run["run_id"])
    host.call_json_tool(
        "obs", "obs", "terminal_notify", {"id": "worker", "run_id": run_id}
    )
    host.call_json_tool(
        "owner", "main", "terminal_notify", {"id": "worker", "run_id": run_id}
    )
    owner_read = as_dict(
        host.call_json_tool(
            "owner", "main", "terminal_read", {"id": "worker", "cursor": None}
        )
    )
    observer_read = as_dict(
        host.call_json_tool(
            "obs", "obs", "terminal_read", {"id": "worker", "cursor": None}
        )
    )
    assert owner_read["read_only"] is False
    assert observer_read["read_only"] is True
    for view in (owner_read, observer_read):
        assert secret not in json.dumps(view)
        assert "[REDACTED]" in str(view["text"])
    for snapshot in (
        host.snapshot("obs", "owner"),
        host.snapshot("owner"),
    ):
        assert secret not in json.dumps(snapshot)
        assert "[REDACTED]" in json.dumps(snapshot)

    program = as_dict(
        host.call_json_tool(
            "owner",
            "main",
            "terminal_start",
            {
                "id": "prog",
                "argv": [
                    sys.executable,
                    "-c",
                    "import os; print('env=' + os.environ.get('PYTHONPATH', ''))",
                    secret,
                ],
                "env": {"PYTHONPATH": secret},
            },
        )
    )
    assert secret not in json.dumps(program)
    assert "[REDACTED]" in str(program["stdout_text"])
    assert "[REDACTED]" in str(as_list(program["argv"])[3])
    program_artifacts = [as_dict(item) for item in as_list(program["artifacts"])]
    assert program_artifacts
    for artifact in program_artifacts:
        assert secret.encode() not in host.artifact(str(artifact["sha256"]))
    program_status = as_dict(
        host.call_json_tool("owner", "main", "terminal_status", {"id": "prog"})
    )
    assert secret not in json.dumps(program_status)

    pattern_run = as_dict(
        host.call_json_tool(
            "owner",
            "main",
            "terminal_run",
            {
                "id": "worker",
                "code": "print('key " + pattern_secret + "')",
            },
        )
    )
    assert pattern_secret not in json.dumps(pattern_run)
    pattern_read = as_dict(
        host.call_json_tool(
            "obs", "obs", "terminal_read", {"id": "worker", "cursor": None}
        )
    )
    assert pattern_secret not in json.dumps(pattern_read)
    assert "[REDACTED]" in str(pattern_read["text"])

    with pytest.raises(AutomataToolError) as outside:
        host.dispatch(
            "owner",
            "main",
            "automata.fs.read",
            {"path": "../" + secret, "offset": 0, "limit": 10},
        )
    assert outside.value.code == "path.outside_workspace"
    assert secret not in str(outside.value)
    assert secret not in outside.value.message

    journal_dump = json.dumps(
        [
            (record.canonical, record.detail, record.arguments, record.redacted)
            for record in host.journal
        ]
    )
    assert secret not in journal_dump
    assert pattern_secret not in journal_dump
    assert any(record.redacted for record in host.journal)
    notifications = json.dumps(host.notifications_for("obs"))
    assert secret not in notifications
    assert pattern_secret not in notifications
    transcript = json.dumps(host._transcripts)
    assert secret not in transcript
