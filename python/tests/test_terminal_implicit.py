# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-12 implicit ergonomics, defaults, one-call edit and compaction tests."""

from __future__ import annotations

import ast
import json
import math
import pathlib
import shutil
import subprocess
import time
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError, prompt_text
from automata_runtime.automata_api_spec import TOOLS_BY_CANONICAL
from automata_runtime.terminal_host import TerminalHost

ROOT = pathlib.Path(__file__).resolve().parents[2]
GIT = shutil.which("git") or "/usr/bin/git"


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed."""
    assert isinstance(value, list)
    return cast("list[object]", value)


def parse_repr(value: object) -> object:
    """Parse one run last_expression repr into its structured value."""
    assert isinstance(value, str)
    return ast.literal_eval(value)


def wait_for_state(host: TerminalHost, chat: str, terminal_id: str, state: str) -> None:
    """Wait until a terminal enters one state."""
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline:
        session = host._chats[chat].terminals.get(terminal_id)
        if session is not None and session.state == state:
            return
        time.sleep(0.002)
    raise AssertionError(f"{terminal_id} never reached {state}")


def run_git(repo: pathlib.Path, *args: str) -> None:
    """Run one fixed git command in a test fixture repository."""
    subprocess.run(
        [GIT, *args],
        cwd=repo,
        check=True,
        capture_output=True,
        text=True,
    )


def init_repo(repo: pathlib.Path) -> None:
    """Initialize one tiny committed repository for git defaults tests."""
    run_git(repo, "init", "-q")
    run_git(repo, "config", "user.name", "Implicit Test")
    run_git(repo, "config", "user.email", "implicit@example.com")
    run_git(repo, "config", "commit.gpgsign", "false")
    (repo / "tracked.txt").write_text("tracked\n", encoding="utf-8")
    run_git(repo, "add", "tracked.txt")
    run_git(repo, "commit", "-q", "-m", "initial")


def test_implicit_fs_edit_atomic_format_lint_diff_event_and_result_capture(  # noqa: PLR0915
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    (ws / ".automata").mkdir()
    (ws / "note.py").write_text("x = 1\n", encoding="utf-8")
    session = tmp_path / "session"
    session.mkdir()
    host = TerminalHost(
        ws, session_dir=session, state_dir=tmp_path / "state", yield_ms=0
    )
    code = "automata.fs.edit('note.py', 'x = 1', 'x=2')"
    run = as_dict(host.run_python("chat", "main", code))
    assert run["state"] == "ok", run
    result = as_dict(parse_repr(run["last_expression"]))
    assert result["path"] == "note.py"
    assert result["replacements"] == 1
    assert "summary" in result
    assert "diff" in result
    diff_text = str(result["diff"])
    assert "note.py" in diff_text
    assert "+x" in diff_text
    lint_info = as_dict(result["lint"])
    assert lint_info["ok"] is True
    assert lint_info["tool"] == "python-ast"
    format_info = as_dict(result["format"])
    if format_info["tool"] == "ruff":
        assert format_info["status"] == "ok"
    if result["formatted"]:
        assert (ws / "note.py").read_text(encoding="utf-8") == "x = 2\n"
    else:
        assert (ws / "note.py").read_text(encoding="utf-8") == "x=2\n"
    assert run["semantic_events"] == ["diff"]
    events = host._chats["chat"].terminals["main"].events
    kinds = [as_dict(event)["kind"] for event in events]
    assert kinds == ["run_started", "semantic_cell", "run_finished"]
    semantic = as_dict(events[1])
    payload = as_dict(semantic["payload"])
    assert payload["cell"] == "diff"
    assert payload["path"] == "note.py"
    assert "diff" in payload
    assert payload["summary"] == result["summary"]
    event_ref = as_dict(result["event"])
    assert event_ref["kind"] == "semantic_cell"
    assert event_ref["seq"] == semantic["seq"]
    # No import, print, request_id, show or refresh was needed.
    assert "request_id" not in result
    schemas = {str(item["name"]): item for item in host.json_tool_schemas()}
    run_params = as_dict(as_dict(schemas["terminal_run"])["parameters"])
    assert "request_id" not in run_params
    # Last expression and bounded stdout are returned in order with an artifact.
    bounded_code = "print('a' * 20000)\n'final-value'"
    bounded = as_dict(host.run_python("chat", "main", bounded_code))
    assert bounded["state"] == "ok"
    assert bounded["truncated"] is True
    assert len(str(bounded["stdout_text"])) <= 16_384
    assert str(bounded["stdout_text"]).startswith("aaaa")
    assert bounded["last_expression"] == "'final-value'"
    assert bounded["artifacts"]
    assert list(bounded.keys()).index("stdout_text") < list(bounded.keys()).index(
        "last_expression"
    )
    # Lint failure leaves the original file unchanged (atomic edit).
    before = (ws / "note.py").read_text(encoding="utf-8")
    invalid = as_dict(
        host.run_python(
            "chat",
            "main",
            "automata.fs.edit('note.py', 'x', 'def (')",
        )
    )
    assert invalid["state"] == "error"
    assert "fs.lint_failed" in str(invalid["exception"])
    assert (ws / "note.py").read_text(encoding="utf-8") == before
    # Host-call idempotency needs no request_id argument.
    first = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "automata.fs.edit('note.py', 'x', 'y')"},
            host_call_id="implicit-edit-1",
        )
    )
    after_first = (ws / "note.py").read_text(encoding="utf-8")
    second = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "automata.fs.edit('note.py', 'x', 'y')"},
            host_call_id="implicit-edit-1",
        )
    )
    assert first == second
    assert (ws / "note.py").read_text(encoding="utf-8") == after_first
    host.close()


def test_defaults_repo_root_discovery_explicit_overrides_and_derived_refresh(  # noqa: PLR0915
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    monkeypatch.delenv("AUTOMATA_BUNDLED_TOOLS", raising=False)
    ws = tmp_path / "ws"
    ws.mkdir()
    (ws / ".automata").mkdir()
    (ws / "note.py").write_text("def old_symbol():\n    return 1\n", encoding="utf-8")
    init_repo(ws)
    subrepo = ws / "subrepo"
    subrepo.mkdir()
    (subrepo / "inside.txt").write_text("inside\n", encoding="utf-8")
    init_repo(subrepo)
    session = tmp_path / "session"
    session.mkdir()
    host = TerminalHost(ws, session_dir=session, yield_ms=0)
    # Omitted id targets main; unknown id still fails and is not auto-created.
    default_run = as_dict(
        host.call_json_tool("chat", "main", "terminal_run", {"code": "'main'"})
    )
    assert default_run["terminal_id"] == "main"
    with pytest.raises(AutomataToolError) as missing:
        host.call_json_tool(
            "chat", "main", "terminal_run", {"id": "ghost", "code": "1"}
        )
    assert missing.value.code == "terminal.not_found"
    assert "ghost" not in host._chats["chat"].terminals
    # Purpose fallback label and explicit purpose override.
    created = as_dict(
        host.call_json_tool("chat", "main", "terminal_create", {"id": "helper"})
    )
    assert created["purpose"] == "python terminal helper"
    explicit_purpose = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_create",
            {"id": "named", "purpose": "explicit purpose"},
        )
    )
    assert explicit_purpose["purpose"] == "explicit purpose"
    explicit_run = as_dict(
        host.call_json_tool(
            "chat", "main", "terminal_run", {"id": "helper", "code": "'helper'"}
        )
    )
    assert explicit_run["terminal_id"] == "helper"
    # fs defaults resolve to the session workspace; explicit path overrides.
    default_list = as_dict(host.run_python("chat", "main", "automata.fs.list()"))
    assert default_list["state"] == "ok"
    default_names = {
        str(as_dict(row)["name"])
        for row in as_list(parse_repr(default_list["last_expression"]))
    }
    assert {"note.py", "subrepo"} <= default_names
    explicit_list = as_dict(
        host.run_python("chat", "main", "automata.fs.list('subrepo')")
    )
    explicit_names = {
        str(as_dict(row)["name"])
        for row in as_list(parse_repr(explicit_list["last_expression"]))
    }
    assert "inside.txt" in explicit_names
    assert "note.py" not in explicit_names
    # git defaults to the workspace repository; explicit path overrides.
    default_git = as_dict(host.run_python("chat", "main", "automata.git.repo_info()"))
    assert default_git["state"] == "ok", default_git
    assert as_dict(parse_repr(default_git["last_expression"]))["toplevel"] == "."
    explicit_git = as_dict(
        host.run_python("chat", "main", "automata.git.repo_info('subrepo')")
    )
    assert explicit_git["state"] == "ok", explicit_git
    assert as_dict(parse_repr(explicit_git["last_expression"]))["toplevel"] == "subrepo"
    # knowledge root defaults to the session workspace; derived index refreshes
    # after an fs edit without a manual refresh call.
    refreshed = as_dict(host.run_python("chat", "main", "automata.knowledge.refresh()"))
    assert refreshed["state"] == "ok", refreshed
    status_before = as_dict(
        host.run_python("chat", "main", "automata.knowledge.status()")
    )
    assert status_before["state"] == "ok", status_before
    status_before_dict = as_dict(parse_repr(status_before["last_expression"]))
    assert status_before_dict["workspace_root"] == str(ws.resolve())
    assert status_before_dict["fresh"] is True
    revision_before = int(cast("int", status_before_dict["revision"]))
    edit = as_dict(
        host.run_python(
            "chat",
            "main",
            "automata.fs.edit('note.py', 'old_symbol', 'new_symbol')",
        )
    )
    assert edit["state"] == "ok", edit
    edit_result = as_dict(parse_repr(edit["last_expression"]))
    derived = as_dict(edit_result["derived"])
    knowledge_state = as_dict(derived["knowledge"])
    assert knowledge_state["index_present"] is True
    assert knowledge_state["stale"] is False
    assert knowledge_state["refreshed"] is True
    assert "note.py" in as_list(knowledge_state["paths"])
    assert as_dict(host.derived_state("chat"))["knowledge"] == knowledge_state
    status_after = as_dict(
        host.run_python("chat", "main", "automata.knowledge.status()")
    )
    assert status_after["state"] == "ok", status_after
    status_after_dict = as_dict(parse_repr(status_after["last_expression"]))
    assert status_after_dict["fresh"] is True
    assert int(cast("int", status_after_dict["revision"])) > revision_before
    search = as_dict(
        host.run_python("chat", "main", "automata.knowledge.search('new_symbol')")
    )
    assert search["state"] == "ok", search
    assert "note.py" in json.dumps(search["last_expression"])
    host.close()


def test_auto_subscription_without_notify_and_compaction_restore(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    host = TerminalHost(ws, state_dir=state, yield_ms=20)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    long_run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "id": "worker",
                "code": "print('start', flush=True)\nwhile True:\n    pass",
                "timeout_ms": 5000,
            },
        )
    )
    assert long_run["state"] == "running"
    assert any(
        subscription.get("terminal_id") == "worker"
        and subscription.get("caller_chat_session_id") == "chat"
        and subscription.get("active") is True
        for subscription in host._subscriptions
    )
    wait_for_state(host, "chat", "worker", "running")
    host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
    done = as_dict(
        host.call_json_tool(
            "chat", "main", "terminal_wait", {"id": "worker", "timeout_ms": 2000}
        )
    )
    assert done["met"] is True
    delivered = host.deliver_notifications("chat")
    assert len(delivered) == 1
    assert as_dict(delivered[0])["run_id"] == long_run["run_id"]
    assert not any(
        record.canonical == "automata.terminal.notify" for record in host.journal
    )
    # Compaction snapshot restores terminal state and the full tool catalog.
    during = as_dict(host.begin_compaction("chat"))
    assert during["generated_from"] == "compaction"
    current_tools = set(TOOLS_BY_CANONICAL) | set(host._current_repl_tools().tools)
    assert {str(name) for name in as_list(during["tool_catalog"])} == current_tools
    rows = {
        str(as_dict(row)["id"]): as_dict(row) for row in as_list(during["terminals"])
    }
    assert rows["worker"]["state"] == "idle"
    assert rows["worker"]["purpose"] == "python terminal worker"
    restore = as_dict(host.compaction_restore("chat"))
    assert restore["schema"] == "automata.terminal-compaction-restore.v1"
    assert {str(name) for name in as_list(restore["tool_catalog"])} == current_tools
    assert "Implicit defaults" in str(restore["prompt"])
    assert as_dict(restore["snapshot"])["compacting"] is True
    assert host.is_compacting("chat") is True
    host.end_compaction("chat")
    assert host.is_compacting("chat") is False
    final_snapshot = as_dict(host.snapshot("chat"))
    assert "tool_catalog" not in final_snapshot
    host.close()


def test_prompt_and_docs_contract_and_implicit_smoke_measurement(
    tmp_path: pathlib.Path,
) -> None:
    prompt = prompt_text()
    for marker in (
        "Workflow",
        "Implicit defaults",
        "Explicit non-implicit rules",
        "persistent REPL",
        "Jupyter notebook",
        "multiple terminals",
        "sibling",
        "terminal.busy",
        "terminal.wait",
        "terminal.read",
        "terminal.notify",
        "in the background",
        "Batch independent",
        "concurrent edits",
        "default to main",
        "last expression",
        "artifacted",
        "workspace/repository root",
        "fs.edit",
        "formatter/lint",
        "diff event",
        "derived knowledge",
        "request_id",
        "auto-subscribes",
        "Compaction snapshots restore",
        "fallback label",
        "Shell/process refusals",
        "Explicit id",
        "Unknown terminal ids",
        "auto-restart",
        "auto-retry",
        "auto-run tests",
        "irreversible actions",
    ):
        assert marker in prompt, marker
    docs = (ROOT / "docs" / "repl-terminal-implicit.md").read_text(encoding="utf-8")
    for marker in (
        "Implicit behaviors",
        "Explicit non-implicit rules",
        "Default terminal id",
        "Automatic result capture",
        "Workspace-relative defaults",
        "One-call edit",
        "Derived state",
        "Idempotency and notifications",
        "Compaction restoration",
        "Purpose fallback",
        "Actionable refusals",
        "never auto-created",
        "auto-restart",
        "auto-retry",
        "auto-run tests",
    ):
        assert marker in docs, marker
    umbrella_docs = ROOT.parent / "automata" / "docs" / "repl-terminal-implicit.md"
    if umbrella_docs.is_file():
        assert "Implicit behaviors" in umbrella_docs.read_text(encoding="utf-8")
    # Deterministic smoke measurement: one implicit call vs three explicit calls.
    implicit_payload = {
        "tool": "terminal_run",
        "arguments": {"code": "automata.fs.edit('note.py', 'old', 'new')"},
    }
    explicit_payloads = [
        {
            "tool": "terminal_run",
            "arguments": {
                "code": (
                    "import automata\n"
                    "result = automata.fs.edit('note.py', 'old', 'new')\n"
                    "print(result)\n"
                    "automata.knowledge.refresh()\n"
                    "show(result)"
                )
            },
        },
        {"tool": "terminal_notify", "arguments": {"id": "main"}},
        {"tool": "terminal_read", "arguments": {"id": "main", "cursor": None}},
    ]
    implicit_chars = len(json.dumps(implicit_payload, sort_keys=True))
    explicit_chars = sum(
        len(json.dumps(payload, sort_keys=True)) for payload in explicit_payloads
    )
    implicit_tokens = math.ceil(implicit_chars / 4)
    explicit_tokens = math.ceil(explicit_chars / 4)
    assert len(explicit_payloads) == 3
    assert implicit_chars < explicit_chars
    assert implicit_tokens < explicit_tokens
    assert implicit_tokens <= 30
    # Shell refusals name the correct terminal tool.
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, yield_ms=0)
    with pytest.raises(AutomataToolError) as python_refusal:
        host.run_python("chat", "main", "import os")
    assert python_refusal.value.code == "automata.policy.shell_forbidden"
    exception = str(python_refusal.value)
    assert "automata.policy.shell_forbidden" in exception
    assert "automata.terminal.start" in exception
    host.call_json_tool(
        "chat", "main", "terminal_create", {"id": "prog", "kind": "program"}
    )
    with pytest.raises(AutomataToolError) as program_refusal:
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {"id": "prog", "argv": ["sh", "-c", "echo hi"]},
        )
    assert program_refusal.value.code == "automata.policy.shell_forbidden"
    assert "automata.terminal.start" in str(program_refusal.value)
    host.close()
