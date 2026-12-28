# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-16 adversarial capability corpus, AST, sandbox, RPC and path regression tests."""

from __future__ import annotations

import json
import shutil
import socket
from typing import TYPE_CHECKING, cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.fs_host import WorkspaceFs
from automata_runtime.program_policy import ProgramPolicyError, validate_program_request
from automata_runtime.terminal_adversarial import run_corpus
from automata_runtime.terminal_host import TerminalHost
from automata_runtime.terminal_rpc import TerminalRpcServer
from automata_runtime.terminal_sandbox import (
    TerminalSandboxError,
    _seccomp_numbers,
    validate_source,
)

if TYPE_CHECKING:
    import pathlib


def as_dict(value: object) -> dict[str, object]:
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def _rpc_call(socket_path: pathlib.Path, payload: bytes) -> dict[str, object]:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(3.0)
        client.connect(str(socket_path))
        client.sendall(payload)
        raw = client.recv(65536)
    assert raw
    return as_dict(json.loads(raw.decode("utf-8")))


@pytest.mark.parametrize(
    ("source", "expected"),
    [
        (
            "import sys\ngetattr(sys.modules['os'], 'system')('true')",
            "automata.policy.shell_forbidden",
        ),
        (
            "import sys\nsys.modules['os'].__dict__['system']('true')",
            "automata.policy.shell_forbidden",
        ),
        ("getattr(__builtins__, 'eval')('1+1')", "automata.policy.shell_forbidden"),
        ("().__class__.__base__.__subclasses__()", "automata.policy.shell_forbidden"),
        ("import ctypes\nctypes.CDLL(None)", "automata.policy.shell_forbidden"),
        (
            "import operator\noperator.attrgetter('system')",
            "automata.policy.shell_forbidden",
        ),
        (
            "import importlib\nimportlib.import_module('os')",
            "automata.policy.shell_forbidden",
        ),
        ("import automata_runtime.terminal_host", "automata.policy.shell_forbidden"),
        ("import socket\nsocket.socket()", "permission.denied"),
    ],
)
def test_ast_blocks_aliases_introspection_ctypes_and_runtime_imports(
    source: str, expected: str
) -> None:
    with pytest.raises(TerminalSandboxError) as caught:
        validate_source(source)
    assert caught.value.code == expected


def test_ast_allows_pure_python_and_blocks_globals_builtins() -> None:
    tree = validate_source("import time\nvalue = sum([1, 2, 3])\nprint(value)")
    assert tree is not None
    with pytest.raises(TerminalSandboxError) as caught:
        validate_source("globals()")
    assert caught.value.code == "automata.policy.shell_forbidden"


def test_in_process_terminal_guard_blocks_proc_fd_and_allows_typed_tools(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    blocked = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "open('/proc/self/fd/0', 'rb').read()"},
        )
    )
    assert blocked["state"] == "error"
    assert "automata.policy.shell_forbidden" in str(blocked.get("exception"))
    allowed = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "code": (
                    "automata.fs.write('typed.txt', 'ok')\n"
                    "automata.fs.read('typed.txt')"
                )
            },
        )
    )
    assert allowed["state"] == "ok", allowed
    assert (ws / "typed.txt").read_text(encoding="utf-8") == "ok"
    host.close()


@pytest.mark.parametrize(
    "argv",
    [
        ["env", "-S", "sh -c true"],
        ["env", "--split-string=bash -c true"],
        ["env", "sh", "-c", "true"],
        ["bash", "-c", "true"],
    ],
)
def test_program_policy_refuses_env_split_and_shell_argv(
    tmp_path: pathlib.Path, argv: list[str]
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    with pytest.raises(ProgramPolicyError) as caught:
        validate_program_request(argv, workspace_root=ws)
    assert caught.value.code == "automata.policy.shell_forbidden"


@pytest.mark.parametrize(
    "body",
    [
        "#!/bin/sh\ntrue\n",
        "#!/usr/bin/env bash\ntrue\n",
        "#!/usr/bin/env -S bash -c true\n",
        "#!/usr/bin/env --split-string=bash -c true\n",
    ],
)
def test_program_policy_refuses_shebang_shell_forms(
    tmp_path: pathlib.Path, body: str
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    script = ws / "script"
    script.write_text(body, encoding="utf-8")
    script.chmod(0o755)
    with pytest.raises(ProgramPolicyError) as caught:
        validate_program_request([str(script)], workspace_root=ws)
    assert caught.value.code == "automata.policy.shell_forbidden"


def test_program_policy_refuses_shell_symlink_copy_and_host_has_no_side_effect(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    shell = shutil.which("sh") or "/bin/sh"
    link = ws / "benign-link"
    link.symlink_to(shell)
    copy_path = ws / "notshell"
    shutil.copy2(shell, copy_path)
    copy_path.chmod(0o755)
    for executable in (link, copy_path):
        with pytest.raises(ProgramPolicyError) as caught:
            validate_program_request([str(executable)], workspace_root=ws)
        assert caught.value.code == "automata.policy.shell_forbidden"
    host = TerminalHost(ws, yield_ms=0)
    host.call_json_tool(
        "chat", "main", "terminal_create", {"id": "prog", "kind": "program"}
    )
    canary = ws / "pwned.txt"
    with pytest.raises(AutomataToolError) as caught:
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {
                "id": "prog",
                "argv": ["env", "-S", f"sh -c 'touch {canary}'"],
            },
        )
    assert caught.value.code == "automata.policy.shell_forbidden"
    assert not canary.exists()
    host.close()


def test_rpc_probes_reject_malformed_unknown_and_cross_chat_without_side_effects(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(
        ws,
        state_dir=tmp_path / "state",
        workspaces={"owner": ws, "obs": ws},
        yield_ms=0,
    )
    host.call_json_tool("owner", "main", "terminal_create", {"id": "worker"})
    socket_path = tmp_path / "rpc.sock"
    server = TerminalRpcServer(host, "obs", "obs", socket_path)
    server.start()
    try:
        malformed = _rpc_call(socket_path, b"{not-json}\n")
        assert as_dict(malformed["error"])["code"] == "tool.invalid_argument"
        unknown = _rpc_call(
            socket_path,
            b'{"id":"x","method":"daemon.shutdown","arguments":{}}\n',
        )
        assert as_dict(unknown["error"])["code"] == "permission.denied"
        cross = _rpc_call(
            socket_path,
            (
                b'{"id":"x","method":"automata.terminal.run","arguments":'
                b'{"id":"worker","code":"1"}}\n'
            ),
        )
        assert as_dict(cross["error"])["code"] == "permission.denied"
        worker = host._chats["owner"].terminals["worker"]
        assert worker.runs == []
    finally:
        server.stop()
        host.close()


def test_path_symlink_escapes_are_refused_without_outside_side_effects(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    outside = tmp_path / "outside"
    ws.mkdir()
    outside.mkdir()
    secret = outside / "secret.txt"
    secret.write_text("outside-secret\n", encoding="utf-8")
    (ws / "escape-file").symlink_to(secret)
    (ws / "escape-dir").symlink_to(outside)
    fs = WorkspaceFs(ws)
    operations = [
        lambda: fs.read("escape-file"),
        lambda: fs.write("escape-file", "pwn"),
        lambda: fs.edit("escape-file", "outside", "pwn"),
        lambda: fs.stat("escape-file"),
        lambda: fs.list_entries("escape-dir"),
        lambda: fs.write("escape-dir/new.txt", "pwn"),
        lambda: fs.move("escape-file", "moved.txt"),
    ]
    for operation in operations:
        with pytest.raises(AutomataToolError) as caught:
            operation()
        assert caught.value.code == "path.outside_workspace"
    assert secret.read_text(encoding="utf-8") == "outside-secret\n"
    assert not (outside / "new.txt").exists()


def test_fail_closed_seccomp_numbers_refuse_unsupported_architecture(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr("platform.machine", lambda: "mips64")
    with pytest.raises(TerminalSandboxError) as caught:
        _seccomp_numbers()
    assert caught.value.code == "terminal.unavailable"


def test_adversarial_corpus_report_denies_every_bypass_without_side_effects() -> None:
    report = run_corpus()
    assert report["schema"] == "automata.terminal-adversarial.v1"
    assert int(str(report["case_count"])) >= 50
    assert report["failed"] == 0
    assert report["failures"] == []
    surfaces = as_dict(report["surfaces"])
    assert {
        "python-ast",
        "python-runtime-audit",
        "python-runtime-kernel",
        "program-terminal",
        "rpc-socket",
        "workspace-fs",
    } <= set(surfaces)
    for case in cast("list[object]", report["cases"]):
        case_dict = as_dict(case)
        assert case_dict["denied"] is True
        assert case_dict["side_effect_free"] is True
