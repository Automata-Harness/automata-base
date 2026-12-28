# SPDX-License-Identifier: MIT OR Apache-2.0
"""Tests for the no-shell Python terminal sandbox policy and process lock."""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys

import pytest
from automata_runtime import terminal_sandbox as ts

ROOT = pathlib.Path(__file__).resolve().parents[1]


def test_validate_source_allows_pure_python_and_shell_named_strings() -> None:
    source = '''
"""A docstring mentioning os.system, subprocess.Popen and /bin/sh is harmless."""
message = "fork execve shell bash"
value = sum(number * 2 for number in range(5))
result = automata.fs.list(".")
print(message, value, result)
'''
    tree = ts.validate_source(source)
    assert tree is not None
    assert "os.system" in source


@pytest.mark.parametrize(
    "source",
    [
        "import os\nos.system('true')",
        "from subprocess import Popen\nPopen(['true'])",
        "import pty\npty.spawn(['true'])",
        "import ctypes\nctypes.CDLL(None).fork()",
        "value = __import__('os')\nvalue.fork()",
        "x.system('true')",
        "os.posix_spawn('/bin/true', ['true'], {})",
    ],
)
def test_validate_source_refuses_shell_and_process_constructs(source: str) -> None:
    with pytest.raises(ts.TerminalSandboxError) as caught:
        ts.validate_source(source)
    error = caught.value
    assert error.code == ts.SHELL_FORBIDDEN
    assert error.message
    assert error.hint


@pytest.mark.parametrize(
    "source",
    [
        "import socket\nsocket.socket()",
        "import urllib.request\nurllib.request.urlopen('http://example.invalid')",
        "import http.client",
    ],
)
def test_validate_source_refuses_network_modules(source: str) -> None:
    with pytest.raises(ts.TerminalSandboxError) as caught:
        ts.validate_source(source)
    assert caught.value.code == ts.PERMISSION_DENIED


def test_rpc_gate_refuses_unregistered_methods() -> None:
    gate = ts.TerminalRpcGate()
    with pytest.raises(ts.TerminalSandboxError) as caught:
        gate.call("daemon.shutdown", {})
    assert caught.value.code == ts.PERMISSION_DENIED
    assert "unregistered terminal RPC method" in caught.value.message
    with pytest.raises(ts.TerminalSandboxError) as allowed:
        gate.call("automata.terminal.status", {"id": "main"})
    assert allowed.value.code == ts.TERMINAL_UNAVAILABLE


def test_audit_hook_and_seccomp_fail_closed_in_child_process() -> None:
    script = """
import ctypes, json, os, sys
from automata_runtime import terminal_sandbox as ts

mode = sys.argv[1]
ts.install_terminal_sandbox(audit_hook=(mode == "audit"))
results = {}
for name, operation in [
    ("system", lambda: os.system("true") or (_ for _ in ()).throw(OSError("system refused"))),
    ("fork", lambda: os.fork()),
    ("execve", lambda: os.execve("/bin/sh", ["sh", "-c", "true"], {})),
    ("ctypes_fork", lambda: (lambda libc: (_ for _ in ()).throw(OSError(ctypes.get_errno(), "fork"))
                              if libc.fork() == -1 else None)(ctypes.CDLL(None, use_errno=True))),
]:
    try:
        value = operation()
        results[name] = {"ok": True, "value": repr(value)}
    except BaseException as error:
        results[name] = {
            "ok": False,
            "type": type(error).__name__,
            "code": getattr(error, "code", None),
            "errno": getattr(error, "errno", None),
        }
print(json.dumps(results))
"""
    env = {**os.environ, "PYTHONPATH": str(ROOT)}
    for mode in ("audit", "kernel"):
        completed = subprocess.run(
            [sys.executable, "-c", script, mode],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        assert completed.returncode == 0, completed.stderr
        results = json.loads(completed.stdout)
        assert not results["fork"]["ok"]
        assert not results["execve"]["ok"]
        assert not results["ctypes_fork"]["ok"]
        if mode == "audit":
            assert results["fork"]["code"] == ts.SHELL_FORBIDDEN
            assert results["execve"]["code"] == ts.SHELL_FORBIDDEN
            assert results["ctypes_fork"]["code"] == ts.SHELL_FORBIDDEN
        else:
            assert results["fork"]["errno"] == 1
            assert results["execve"]["errno"] == 1
            assert results["ctypes_fork"]["errno"] == 1
