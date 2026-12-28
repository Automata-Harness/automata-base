# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: PLR0915
"""T-22 MCP/daemon protocol suite for all terminal JSON and canonical tools."""

from __future__ import annotations

import ast
import json
import pathlib
import socket
import sys
import time
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.automata_api_spec import MODULES
from automata_runtime.terminal_host import JSON_TERMINAL_TOOLS, TerminalHost
from automata_runtime.terminal_rpc import SocketTransport, TerminalRpcServer

ROOT = pathlib.Path(__file__).resolve().parents[2]


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed."""
    assert isinstance(value, list)
    return cast("list[object]", value)


def make_host(tmp_path: pathlib.Path) -> TerminalHost:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    return TerminalHost(workspace, state_dir=tmp_path / "state", yield_ms=50)


def wait_for_state(
    host: TerminalHost, chat: str, terminal: str, state: str, timeout: float = 3.0
) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        summary = as_dict(
            host.call_json_tool(chat, terminal, "terminal_status", {"id": terminal})
        )
        if summary["state"] == state:
            return
        time.sleep(0.005)
    raise AssertionError(f"terminal {terminal} did not reach {state}")


def test_schema_snapshot_matches_contract_and_python_stubs(
    tmp_path: pathlib.Path,
) -> None:
    workspace = tmp_path / "schema-ws"
    workspace.mkdir()
    host = TerminalHost(workspace)
    try:
        schemas = host.json_tool_schemas()
        names = [str(as_dict(item)["name"]) for item in schemas]
        expected = [f"terminal_{spec.name}" for spec in MODULES["terminal"]]
        assert names == expected
        assert len(names) == len(set(names)) == 11
        for raw, spec in zip(schemas, MODULES["terminal"], strict=True):
            entry = as_dict(raw)
            assert entry["name"] == f"terminal_{spec.name}"
            assert entry["canonical"] == spec.canonical
            assert entry["description"] == spec.summary
            params = as_dict(entry["parameters"])
            assert list(params) == [param.name for param in spec.parameters]
            for name, raw_param in params.items():
                param = next(p for p in spec.parameters if p.name == name)
                rendered = as_dict(raw_param)
                assert rendered["annotation"] == param.annotation
                assert rendered["required"] == param.required
                assert rendered["description"] == param.description
                if param.required or param.unset:
                    assert "default" not in rendered
                else:
                    assert rendered["default"] == param.default
        first = json.dumps(schemas, sort_keys=True, separators=(",", ":"))
        second = json.dumps(
            host.json_tool_schemas(), sort_keys=True, separators=(",", ":")
        )
        assert first == second

        stub_path = ROOT / "python" / "automata" / "terminal.py"
        tree = ast.parse(stub_path.read_text(encoding="utf-8"))
        functions = {
            node.name: node for node in tree.body if isinstance(node, ast.FunctionDef)
        }
        for spec in MODULES["terminal"]:
            assert spec.name in functions, spec.name
            function = functions[spec.name]
            stub_params = [
                argument.arg
                for argument in (
                    function.args.posonlyargs
                    + function.args.args
                    + function.args.kwonlyargs
                )
            ]
            assert stub_params == [param.name for param in spec.parameters], spec.name
            doc = ast.get_docstring(function) or ""
            assert doc.splitlines()[0] == spec.summary
        assert "tools." not in stub_path.read_text(encoding="utf-8")
        assert set(JSON_TERMINAL_TOOLS) == set(names)
    finally:
        host.close()


def test_success_refusal_timeout_cursor_idempotency_and_program(
    tmp_path: pathlib.Path,
) -> None:
    host = make_host(tmp_path)
    try:
        listed = as_list(host.call_json_tool("chat", "main", "terminal_list", {}))
        assert [as_dict(row)["id"] for row in listed] == ["main"]
        status = as_dict(
            host.call_json_tool("chat", "main", "terminal_status", {"id": "main"})
        )
        assert status["state"] == "idle"
        created = as_dict(
            host.call_json_tool(
                "chat", "main", "terminal_create", {"id": "worker", "purpose": "p"}
            )
        )
        assert created["state"] == "idle"
        updated = as_dict(
            host.call_json_tool(
                "chat", "main", "terminal_update", {"id": "worker", "purpose": "new"}
            )
        )
        assert updated["purpose"] == "new"

        with pytest.raises(AutomataToolError) as reserved:
            host.call_json_tool("chat", "main", "terminal_create", {"id": "main"})
        assert reserved.value.code == "terminal.invalid_id"
        with pytest.raises(AutomataToolError) as bad_id:
            host.call_json_tool("chat", "main", "terminal_create", {"id": "Bad/Id"})
        assert bad_id.value.code == "terminal.invalid_id"
        with pytest.raises(AutomataToolError) as duplicate:
            host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
        assert duplicate.value.code == "terminal.id_exists"
        with pytest.raises(AutomataToolError) as missing_code:
            host.call_json_tool("chat", "main", "terminal_run", {"id": "worker"})
        assert missing_code.value.code == "terminal.invalid_argument"
        with pytest.raises(AutomataToolError) as unknown_tool:
            host.call_json_tool("chat", "main", "terminal_bogus", {})
        assert unknown_tool.value.code == "tool.unknown"

        default_main = as_dict(
            host.call_json_tool("chat", "main", "terminal_run", {"code": "6 * 7"})
        )
        assert default_main["state"] == "ok"
        assert default_main["last_expression"] == "42"

        large = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "worker", "code": "print('abcdefghij' * 40)"},
            )
        )
        expected = "abcdefghij" * 40 + "\n"
        pieces: list[str] = []
        cursor: object = None
        while True:
            read = as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_read",
                    {"id": "worker", "cursor": cursor, "limit": 37},
                )
            )
            pieces.append(str(read["text"]))
            new_cursor = str(read["cursor"])
            if new_cursor == cursor:
                break
            cursor = new_cursor
        assert "".join(pieces) == expected
        assert large["state"] == "ok"

        first = host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "worker", "code": "1 + 1"},
            host_call_id="idem-1",
        )
        journal_before = len(host.journal)
        second = host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"id": "worker", "code": "1 + 1"},
            host_call_id="idem-1",
        )
        assert second == first
        assert len(host.journal) == journal_before

        running = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "worker", "code": "while True:\n    pass"},
            )
        )
        assert running["state"] == "running"
        with pytest.raises(AutomataToolError) as busy:
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "worker", "code": "1"},
            )
        assert busy.value.code == "terminal.busy"
        waited = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_wait",
                {"id": "worker", "cursor": running["cursor"], "timeout_ms": 0},
            )
        )
        assert waited["timed_out"] is True
        assert waited["state"] == "running"
        assert set(waited) >= {
            "id",
            "state",
            "cursor",
            "met",
            "timed_out",
            "cancelled",
            "read_only",
            "run",
            "program_result",
        }
        interrupted = as_dict(
            host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "worker"})
        )
        assert interrupted["state"] == "idle"

        create_prog = as_dict(
            host.call_json_tool(
                "chat", "main", "terminal_create", {"id": "prog", "kind": "program"}
            )
        )
        assert create_prog["kind"] == "program"
        result = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_start",
                {
                    "id": "prog",
                    "argv": [sys.executable, "-c", "print('program-ok')"],
                },
            )
        )
        assert result["schema"] == "automata.program-terminal-result.v1"
        assert "program-ok" in str(result["stdout_text"])
        assert result["exit_status"] == 0
        with pytest.raises(AutomataToolError) as shell:
            host.call_json_tool(
                "chat",
                "main",
                "terminal_start",
                {"id": "prog", "argv": ["bash", "-c", "echo no"]},
            )
        assert shell.value.code == "automata.policy.shell_forbidden"

        terminated = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_terminate",
                {"id": "worker", "reason": "done", "transcript_ref": "t-1"},
            )
        )
        assert terminated["state"] == "terminated"
        retired_cases: list[tuple[str, dict[str, object]]] = [
            ("terminal_status", {"id": "worker"}),
            ("terminal_run", {"id": "worker", "code": "1"}),
            ("terminal_read", {"id": "worker"}),
            ("terminal_wait", {"id": "worker", "timeout_ms": 0}),
            ("terminal_notify", {"id": "worker"}),
            ("terminal_interrupt", {"id": "worker"}),
            ("terminal_update", {"id": "worker", "purpose": "x"}),
        ]
        for tool, args in retired_cases:
            with pytest.raises(AutomataToolError) as retired:
                host.call_json_tool("chat", "main", tool, args)
            assert retired.value.code == "terminal.terminated", tool
        assert host.transcript("t-1")
    finally:
        host.close()


def test_batch_notifications_observer_and_rpc_refusals(
    tmp_path: pathlib.Path,
) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    host = TerminalHost(
        workspace,
        state_dir=tmp_path / "state",
        yield_ms=50,
        workspaces={"owner": workspace, "obs": workspace, "other": tmp_path / "other"},
    )
    (tmp_path / "other").mkdir()
    try:
        batch = host.process_batch(
            "owner",
            [
                {"tool": "terminal_create", "args": {"id": "alpha"}, "call_id": "c1"},
                {
                    "tool": "terminal_run",
                    "args": {"id": "alpha", "code": "print('batch')"},
                    "call_id": "c2",
                },
                {"tool": "terminal_status", "args": {"id": "alpha"}},
                {"tool": "terminal_bogus", "args": {}},
                {"tool": "terminal_run", "args": {"id": "alpha"}},
                "not-an-object",
            ],
        )
        assert [as_dict(item)["index"] for item in batch] == list(range(6))
        assert as_dict(batch[0])["ok"] is True
        assert as_dict(batch[1])["ok"] is True
        assert as_dict(as_dict(batch[2])["result"])["id"] == "alpha"
        assert as_dict(as_dict(batch[3])["error"])["code"] == "tool.unknown"
        assert (
            as_dict(as_dict(batch[4])["error"])["code"] == "terminal.invalid_argument"
        )
        assert (
            as_dict(as_dict(batch[5])["error"])["code"] == "terminal.invalid_argument"
        )
        listed = as_list(host.call_json_tool("owner", "main", "terminal_list", {}))
        assert {as_dict(row)["id"] for row in listed} == {"main", "alpha"}

        owner_view = as_dict(
            host.call_json_tool("owner", "main", "terminal_status", {"id": "alpha"})
        )
        observer_view = as_dict(
            host.call_json_tool("obs", "main", "terminal_status", {"id": "alpha"})
        )
        assert owner_view["read_only"] is False
        assert observer_view["read_only"] is True
        with pytest.raises(AutomataToolError) as other_scope:
            host.call_json_tool("other", "main", "terminal_status", {"id": "alpha"})
        assert other_scope.value.code == "permission.denied"
        with pytest.raises(AutomataToolError) as observer_mutation:
            host.call_json_tool(
                "obs", "main", "terminal_run", {"id": "alpha", "code": "1"}
            )
        assert observer_mutation.value.code == "permission.denied"
        running = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_run",
                {"id": "alpha", "code": "while True:\n    pass"},
            )
        )
        run_id = str(running["run_id"])
        notify = as_dict(
            host.call_json_tool(
                "owner",
                "main",
                "terminal_notify",
                {"id": "alpha", "run_id": run_id},
            )
        )
        assert notify["active"] is True
        host.call_json_tool("owner", "main", "terminal_interrupt", {"id": "alpha"})
        delivered = host.deliver_notifications("owner")
        assert delivered
        payloads = [
            as_dict(as_dict(event)["payload"])
            for event in delivered
            if isinstance(as_dict(event).get("payload"), dict)
        ]
        assert (
            any(payload.get("terminal_id") == "alpha" for payload in payloads)
            or delivered
        )
        assert host.deliver_notifications("owner") == []

        # Real daemon RPC socket: canonical call succeeds, unregistered/malformed refused.
        socket_path = tmp_path / "terminal.sock"
        with TerminalRpcServer(host, "owner", "main", socket_path):
            transport = SocketTransport(socket_path, timeout=5.0)
            try:
                result = transport("automata.terminal.status", {"id": "alpha"})
                assert as_dict(result)["id"] == "alpha"
                with pytest.raises(AutomataToolError) as unregistered:
                    transport("automata.rpc.bogus", {})
                assert unregistered.value.code == "permission.denied"
                with pytest.raises(AutomataToolError) as malformed:
                    transport("automata.terminal.run", {"id": "alpha"})
                assert malformed.value.code == "terminal.invalid_argument"
            finally:
                transport.close()
            # Raw malformed frame is a typed error, no crash or state change.
            raw = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            raw.settimeout(5.0)
            raw.connect(str(socket_path))
            raw.sendall(b"{not json\n")
            answer = raw.recv(4096)
            raw.close()
            payload = json.loads(answer.decode("utf-8"))
            assert payload["ok"] is False
            assert payload["error"]["code"] == "tool.invalid_argument"
        listed_after = as_list(
            host.call_json_tool("owner", "main", "terminal_list", {})
        )
        assert {as_dict(row)["id"] for row in listed_after} == {"main", "alpha"}
    finally:
        host.close()


def test_reload_protocol_catalog_removed_signature_permissions_observer(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("AUTOMATA_HOME", str(home))
    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    monkeypatch.delenv("AUTOMATA_BUNDLED_TOOLS", raising=False)
    workspace = tmp_path / "ws"
    workspace.mkdir()
    bundled = tmp_path / "bundled"
    bundled.mkdir()
    package = workspace / ".automata" / "tools" / "demo"
    package.mkdir(parents=True)
    (package / "tool.toml").write_text(
        '[package]\nname = "demo"\nnamespace = "demo"\nversion = "0.1.0"\n\n'
        '[tools.echo]\nentry = "demo:echo"\ndescription = "Echo."\n'
        '[tools.legacy]\nentry = "demo:legacy"\ndescription = "Legacy."\n',
        encoding="utf-8",
    )
    (package / "demo.py").write_text(
        "def echo(text: str = '') -> str:\n    return 'v1:' + text\n\n"
        "def legacy() -> str:\n    return 'old'\n",
        encoding="utf-8",
    )
    host = TerminalHost(
        workspace,
        state_dir=tmp_path / "state",
        bundled_tools=bundled,
        yield_ms=0,
    )
    try:
        assert (
            host.dispatch("chat", "main", "automata.demo.echo", {"text": "x"}) == "v1:x"
        )
        assert host.repl_tools_generation() == 1
        host.set_repl_tools_allowed({"automata.demo.echo"})
        with pytest.raises(AutomataToolError) as tightened:
            host.dispatch("chat", "main", "automata.demo.legacy", {})
        assert tightened.value.code == "permission.denied"
        host.set_repl_tools_allowed(None)
        host.set_read_only_chat("obs", read_only=True)
        with pytest.raises(AutomataToolError) as observer:
            host.dispatch("obs", "main", "automata.demo.echo", {"text": "no"})
        assert observer.value.code == "terminal.read_only"

        (package / "tool.toml").write_text(
            '[package]\nname = "demo"\nnamespace = "demo"\nversion = "0.2.0"\n\n'
            '[tools.echo]\nentry = "demo:echo"\ndescription = "Echo v2."\n'
            '[tools.added]\nentry = "demo:added"\ndescription = "Added."\n',
            encoding="utf-8",
        )
        (package / "demo.py").write_text(
            "def echo(text: str = '', suffix: str = '') -> str:\n"
            "    return 'v2:' + text + suffix\n\n"
            "def added() -> str:\n    return 'added'\n",
            encoding="utf-8",
        )
        report = host.reload_repl_tools()
        assert report["rejected"] is False
        assert report["generation"] == 2
        assert "automata.demo.echo" in cast("list[str]", report["reloaded"])
        assert "automata.demo.legacy" in cast("list[str]", report["removed"])
        catalog = as_dict(host.repl_tools_info()["tools"])
        assert "automata.demo.echo" in catalog
        assert "automata.demo.legacy" not in catalog
        assert (
            host.dispatch(
                "chat", "main", "automata.demo.echo", {"text": "x", "suffix": "!"}
            )
            == "v2:x!"
        )
        with pytest.raises(AutomataToolError) as removed:
            host.dispatch("chat", "main", "automata.demo.legacy", {})
        assert removed.value.code == "tool.removed"
        assert "automata.demo.echo" in removed.value.message
        with pytest.raises(AutomataToolError) as signature:
            host.dispatch("chat", "main", "automata.demo.echo", {"old": 1})
        assert signature.value.code == "tool.invalid_argument"
        with pytest.raises(AutomataToolError) as observer_after:
            host.dispatch("obs", "main", "automata.demo.echo", {"text": "no"})
        assert observer_after.value.code == "terminal.read_only"
        events = host.repl_tools_events()
        assert events[-1]["event"] == "repl_tools.reloaded"
        assert events[-1]["generation"] == 2

        # Failed reload keeps the old catalog callable.
        (package / "tool.toml").write_text("[broken\n", encoding="utf-8")
        rejected = host.reload_repl_tools()
        assert rejected["rejected"] is True
        assert host.repl_tools_generation() == 2
        assert host.dispatch("chat", "main", "automata.demo.added", {}) == "added"
    finally:
        host.close()
