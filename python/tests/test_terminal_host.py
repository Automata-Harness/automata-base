# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-05 terminal host, RPC socket and JSON/Python parity tests."""

from __future__ import annotations

import importlib
import os
import pathlib
import subprocess
from typing import NoReturn, cast

import pytest
from automata_runtime.automata_api import (
    AutomataContext,
    AutomataToolError,
    prompt_text,
    run_terminal_source,
)
from automata_runtime.automata_api_spec import ALL_TOOLS, MODULE_NAMES, MODULES
from automata_runtime.terminal_host import JSON_TERMINAL_TOOLS, TerminalHost
from automata_runtime.terminal_rpc import SocketTransport, TerminalRpcServer

ROOT = pathlib.Path(__file__).resolve().parents[2]
TIMING_KEYS = {
    "created_at_ms",
    "started_at_ms",
    "ended_at_ms",
    "terminated_at_ms",
    "ts_ms",
    "generated_at_ms",
}


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed for nested checks."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed for iteration."""
    assert isinstance(value, list)
    return cast("list[object]", value)


def normalize(value: object) -> object:
    """Strip wall-clock fields so two hosts compare by state and output."""
    if isinstance(value, dict):
        return {
            key: normalize(item)
            for key, item in value.items()
            if key not in TIMING_KEYS
        }
    if isinstance(value, list):
        return [normalize(item) for item in value]
    return value


def journal_actions(host: TerminalHost) -> list[tuple[str, str]]:
    """Return canonical journal actions and outcomes in order."""
    return [(record.canonical, record.outcome) for record in host.journal]


def test_python_terminal_create_run_read_wait_status_list_terminate_sibling(  # noqa: PLR0915
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    session = tmp_path / "session"
    session.mkdir()
    host = TerminalHost(workspace, session_dir=session)

    def no_process(*_args: object, **_kwargs: object) -> NoReturn:
        raise AssertionError("a Python terminal must not create a child process")

    source = """
main_only = "main"
created = automata.terminal.create("helper", purpose="worker")
helper_run = automata.terminal.run(
    "print('from helper')\\nhelper_only = 42\\nhelper_only", id="helper"
)
helper_status = automata.terminal.status("helper")
helper_list = automata.terminal.list()
helper_read = automata.terminal.read("helper")
helper_wait = automata.terminal.wait("helper", timeout_ms=0)
main_status = automata.terminal.status("main")
try:
    helper_only
except NameError:
    pass
else:
    raise AssertionError("helper namespace leaked into main")
"""
    with monkeypatch.context() as patch:
        patch.setattr(subprocess, "Popen", no_process)
        patch.setattr(os, "fork", no_process)
        main_run = host.run_python("chat_1", "main", source)

    assert main_run["state"] == "ok", main_run
    assert main_run["exception"] is None, main_run
    main_state = host._chats["chat_1"].terminals["main"]
    helper_state = host._chats["chat_1"].terminals["helper"]
    assert main_state.namespace["main_only"] == "main"
    assert "helper_only" not in main_state.namespace
    assert helper_state.namespace["helper_only"] == 42
    assert "main_only" not in helper_state.namespace
    helper_run = helper_state.runs[-1]
    assert helper_run["state"] == "ok"
    assert helper_run["last_expression"] == "42"
    assert helper_run["cursor"] == "c0:2"
    assert helper_state.purpose == "worker"
    assert as_dict(main_state.namespace["created"])["id"] == "helper"
    assert as_dict(main_state.namespace["helper_status"])["state"] == "idle"
    listed = as_list(main_state.namespace["helper_list"])
    assert [as_dict(row)["id"] for row in listed] == ["helper", "main"]
    helper_read = as_dict(main_state.namespace["helper_read"])
    assert helper_read["text"] == "from helper\n"
    assert helper_read["read_only"] is False
    helper_wait = as_dict(main_state.namespace["helper_wait"])
    assert helper_wait["state"] == "idle"
    assert helper_wait["timed_out"] is False
    assert as_dict(main_state.namespace["main_status"])["id"] == "main"

    snapshot = as_dict(host.snapshot("chat_1"))
    assert snapshot["schema"] == "automata.terminal-snapshot.v1"
    assert snapshot["read_only"] is False
    assert [as_dict(row)["id"] for row in as_list(snapshot["terminals"])] == [
        "helper",
        "main",
    ]
    observer = as_dict(host.snapshot("chat_2", "chat_1"))
    assert observer["read_only"] is True
    assert all(as_dict(row)["read_only"] for row in as_list(observer["terminals"]))

    terminated = as_dict(
        host.dispatch(
            "chat_1",
            "main",
            "automata.terminal.terminate",
            {"id": "helper", "reason": "done", "transcript_ref": "transcript-1"},
        )
    )
    assert terminated["state"] == "terminated"
    tombstone = as_dict(terminated["tombstone"])
    assert tombstone["transcript_ref"] == "transcript-1"
    archived = host.transcript("transcript-1")
    assert any(
        as_dict(as_dict(event)["payload"])["text"] == "from helper\n"
        for event in archived
    )
    live_snapshot = as_dict(host.snapshot("chat_1"))
    assert [as_dict(row)["id"] for row in as_list(live_snapshot["terminals"])] == [
        "main"
    ]
    with pytest.raises(AutomataToolError) as gone:
        host.dispatch("chat_1", "main", "automata.terminal.status", {"id": "helper"})
    assert gone.value.code == "terminal.terminated"
    with pytest.raises(AutomataToolError) as terminated_run:
        host.run_python("chat_1", "helper", "1 + 1")
    assert terminated_run.value.code == "terminal.terminated"
    actions = journal_actions(host)
    for canonical in (
        "automata.terminal.create",
        "automata.terminal.run",
        "automata.terminal.status",
        "automata.terminal.list",
        "automata.terminal.read",
        "automata.terminal.wait",
        "automata.terminal.terminate",
    ):
        assert any(name == canonical and outcome == "ok" for name, outcome in actions)


def test_sandbox_refuses_shell_and_busy_nested_run(
    tmp_path: pathlib.Path,
) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    host = TerminalHost(workspace)
    with pytest.raises(AutomataToolError) as shell:
        host.run_python("chat_1", "main", "import os\nos.system('true')")
    assert shell.value.code == "automata.policy.shell_forbidden"
    assert host._chats["chat_1"].terminals["main"].runs == []
    busy = host.run_python(
        "chat_1",
        "main",
        "automata.terminal.run('x = 1', id='main')",
    )
    assert busy["state"] == "error"
    assert "terminal.busy" in str(busy["exception"] or "")
    invalid = host.run_python("chat_1", "main", "automata.terminal.create('main')")
    assert invalid["state"] == "error"
    assert "terminal.invalid_id" in str(invalid["exception"] or "")


def test_rpc_socket_serves_registered_methods_and_refuses_unknown(
    tmp_path: pathlib.Path,
) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    host = TerminalHost(workspace)
    socket_path = tmp_path / "terminal.sock"
    with TerminalRpcServer(host, "chat_1", "main", socket_path):
        client = SocketTransport(socket_path)
        context = AutomataContext(
            chat_session_id="chat_1", terminal_id="main", transport=client
        )
        namespace = run_terminal_source(
            "created = automata.terminal.create('rpc_helper', purpose='via rpc')\n"
            "status = automata.terminal.status('rpc_helper')\n",
            context,
        )
        assert as_dict(namespace["created"])["id"] == "rpc_helper"
        status = as_dict(namespace["status"])
        assert status["id"] == "rpc_helper"
        assert status["purpose"] == "via rpc"
        with pytest.raises(AutomataToolError) as refused:
            client("daemon.shutdown", {})
        assert refused.value.code == "permission.denied"
        with pytest.raises(AutomataToolError) as missing:
            client("automata.terminal.status", {})
        assert missing.value.code == "terminal.invalid_argument"
        client.close()
        assert "rpc_helper" in host._chats["chat_1"].terminals


def _run_python_parity(host: TerminalHost) -> list[object]:
    results: list[object] = []
    results.append(
        host.dispatch(
            "chat_1",
            "main",
            "automata.terminal.create",
            {"id": "worker", "purpose": "p"},
        )
    )
    results.append(host.run_python("chat_1", "worker", "print('hello')\n6 * 7"))
    results.append(
        host.dispatch("chat_1", "main", "automata.terminal.status", {"id": "worker"})
    )
    results.append(
        host.dispatch("chat_1", "main", "automata.terminal.read", {"id": "worker"})
    )
    results.append(
        host.dispatch(
            "chat_1",
            "main",
            "automata.terminal.wait",
            {"id": "worker", "cursor": None, "timeout_ms": 0},
        )
    )
    results.append(
        host.dispatch(
            "chat_1",
            "main",
            "automata.terminal.update",
            {"id": "worker", "purpose": "p2"},
        )
    )
    with pytest.raises(AutomataToolError) as duplicate:
        host.dispatch(
            "chat_1",
            "main",
            "automata.terminal.create",
            {"id": "worker", "purpose": "again"},
        )
    results.append({"error": duplicate.value.code})
    results.append(
        host.run_python("chat_1", "worker", "automata.terminal.run('1', id='worker')")
    )
    results.append(
        host.dispatch(
            "chat_1",
            "main",
            "automata.terminal.terminate",
            {"id": "worker", "reason": "done", "transcript_ref": "parity-1"},
        )
    )
    with pytest.raises(AutomataToolError) as terminated:
        host.run_python("chat_1", "worker", "1 + 1")
    results.append({"error": terminated.value.code})
    return results


def _run_json_parity(host: TerminalHost) -> list[object]:
    results: list[object] = []
    results.append(
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_create",
            {"id": "worker", "purpose": "p"},
        )
    )
    results.append(
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_run",
            {"id": "worker", "code": "print('hello')\n6 * 7", "timeout_ms": 30000},
        )
    )
    results.append(
        host.call_json_tool("chat_1", "main", "terminal_status", {"id": "worker"})
    )
    results.append(
        host.call_json_tool("chat_1", "main", "terminal_read", {"id": "worker"})
    )
    results.append(
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_wait",
            {"id": "worker", "cursor": None, "timeout_ms": 0},
        )
    )
    results.append(
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_update",
            {"id": "worker", "purpose": "p2"},
        )
    )
    with pytest.raises(AutomataToolError) as duplicate:
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_create",
            {"id": "worker", "purpose": "again"},
        )
    results.append({"error": duplicate.value.code})
    results.append(
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_run",
            {
                "id": "worker",
                "code": "automata.terminal.run('1', id='worker')",
                "timeout_ms": 30000,
            },
        )
    )
    results.append(
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_terminate",
            {"id": "worker", "reason": "done", "transcript_ref": "parity-1"},
        )
    )
    with pytest.raises(AutomataToolError) as terminated:
        host.call_json_tool(
            "chat_1",
            "main",
            "terminal_run",
            {"id": "worker", "code": "1 + 1", "timeout_ms": 30000},
        )
    results.append({"error": terminated.value.code})
    return results


def test_json_terminal_tools_and_python_calls_have_state_error_and_journal_parity(
    tmp_path: pathlib.Path,
) -> None:
    ws_python = tmp_path / "ws_python"
    ws_json = tmp_path / "ws_json"
    ws_python.mkdir()
    ws_json.mkdir()
    host_python = TerminalHost(ws_python)
    host_json = TerminalHost(ws_json)
    python_results = _run_python_parity(host_python)
    json_results = _run_json_parity(host_json)
    assert normalize(python_results) == normalize(json_results)
    assert journal_actions(host_python) == journal_actions(host_json)
    expected = {
        "terminal_create",
        "terminal_start",
        "terminal_run",
        "terminal_read",
        "terminal_wait",
        "terminal_notify",
        "terminal_status",
        "terminal_list",
        "terminal_interrupt",
        "terminal_terminate",
        "terminal_update",
    }
    assert set(JSON_TERMINAL_TOOLS) == expected
    for spec in MODULES["terminal"]:
        assert JSON_TERMINAL_TOOLS[f"terminal_{spec.name}"] == spec.canonical


def test_registry_docs_prompts_and_package_prompts_list_every_tool_once() -> None:
    names = [tool.canonical for tool in ALL_TOOLS]
    assert len(names) == len(set(names))
    api_doc = (ROOT / "docs" / "repl-terminal-api.md").read_text(encoding="utf-8")
    prompt = prompt_text()
    for canonical in names:
        assert api_doc.count(f"| `{canonical}` |") == 1, canonical
        assert prompt.count(canonical) == 1, canonical
    for module in MODULE_NAMES:
        assert api_doc.count(f"## automata.{module}\n") == 1
        loaded = importlib.import_module(f"automata.{module}")
        assert sorted(loaded.__all__) == sorted(spec.name for spec in MODULES[module])
    for namespace in ("git", "knowledge", "todo", "workspace"):
        manifest = (
            ROOT / "extensions" / "repl-tools" / namespace / "tool.toml"
        ).read_text(encoding="utf-8")
        assert f"automata.{namespace}" in manifest
        assert f"tools.{namespace}" not in manifest


def test_repl_tools_have_no_bash_and_record_per_terminal_canonical_tools(
    tmp_path: pathlib.Path,
) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    state = tmp_path / "state"
    host = TerminalHost(workspace, state_dir=state, yield_ms=0)
    # Bash and shell/process tools are not activated REPL-Tools.
    canonical = tuple(
        f"automata.{module}.{spec.name}"
        for module, specs in MODULES.items()
        for spec in specs
    )
    assert all(not name.endswith(".bash") for name in canonical)
    assert all(not name.startswith("automata.proc.") for name in canonical)
    assert "bash" not in MODULES
    assert "proc" not in MODULES
    prompt = prompt_text()
    assert "bash is not an activated REPL-Tool" in prompt
    assert "direct bash/shell execution is forbidden" in prompt.lower()
    assert "automata.terminal.start" in prompt
    assert "automata.terminal.start" in canonical
    host.call_json_tool(
        "chat_1",
        "main",
        "terminal_create",
        {"id": "worker", "purpose": "worker"},
    )
    host.call_json_tool(
        "chat_1",
        "main",
        "terminal_run",
        {
            "id": "worker",
            "code": "automata.fs.list('.')",
            "timeout_ms": 30000,
        },
    )
    snapshot = as_dict(host.snapshot("chat_1"))
    terminals = {
        str(as_dict(item)["id"]): as_dict(item)
        for item in as_list(snapshot["terminals"])
    }
    worker_tools = [
        str(item) for item in as_list(terminals["worker"]["tools_executed"])
    ]
    assert "automata.terminal.run" in worker_tools
    assert "automata.fs.list" in worker_tools
    assert all(tool.startswith("automata.") for tool in worker_tools)
    assert "bash" not in worker_tools
    reloaded = TerminalHost(workspace, state_dir=state, yield_ms=0)
    reloaded_terminals = as_dict(reloaded.snapshot("chat_1"))["terminals"]
    assert isinstance(reloaded_terminals, list)
    worker = next(
        as_dict(item) for item in reloaded_terminals if as_dict(item)["id"] == "worker"
    )
    assert worker["tools_executed"] == worker_tools
    host.close()
    reloaded.close()
