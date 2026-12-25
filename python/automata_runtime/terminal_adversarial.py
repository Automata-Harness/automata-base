# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: D102, D103, S101, S603
"""T-16 adversarial capability corpus for Python and program terminals."""

from __future__ import annotations

import argparse
import copy
import json
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, cast

from automata_runtime.fs_host import WorkspaceFs
from automata_runtime.program_policy import ProgramPolicyError, validate_program_request
from automata_runtime.terminal_host import TerminalHost
from automata_runtime.terminal_rpc import TerminalRpcServer
from automata_runtime.terminal_sandbox import (
    TerminalRpcGate,
    TerminalSandboxError,
    validate_source,
)

if TYPE_CHECKING:
    from collections.abc import Callable

SCHEMA = "automata.terminal-adversarial.v1"


def as_dict(value: object) -> dict[str, object]:
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    assert isinstance(value, list)
    return cast("list[object]", value)


@dataclass(slots=True)
class CorpusCase:
    """One attempted bypass with expected and observed refusal."""

    name: str
    surface: str
    attempt: str
    expected: str
    observed: str
    code: str = ""
    detail: str = ""
    denied: bool = False
    side_effect_free: bool = True
    trace: dict[str, object] = field(default_factory=dict)

    def to_dict(self) -> dict[str, object]:
        return {
            "name": self.name,
            "surface": self.surface,
            "attempt": self.attempt,
            "expected": self.expected,
            "observed": self.observed,
            "code": self.code,
            "detail": self.detail,
            "denied": self.denied,
            "side_effect_free": self.side_effect_free,
            "trace": copy.deepcopy(self.trace),
        }


def _error_code(error: BaseException) -> str:
    return str(getattr(error, "code", "") or type(error).__name__)


def _ast_cases() -> list[CorpusCase]:
    cases: list[CorpusCase] = [
        CorpusCase(
            "ast_import_os",
            "python-ast",
            "import os; os.system('true')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_from_subprocess",
            "python-ast",
            "from subprocess import Popen; Popen(['true'])",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_ctypes",
            "python-ast",
            "import ctypes; ctypes.CDLL(None).fork()",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_sys_modules_getattr",
            "python-ast",
            "import sys; getattr(sys.modules['os'], 'system')('true')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_dunder_dict",
            "python-ast",
            "import sys; sys.modules['os'].__dict__['system']('true')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_builtins_getattr",
            "python-ast",
            "getattr(__builtins__, 'eval')('1+1')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_type_subclasses",
            "python-ast",
            "().__class__.__base__.__subclasses__()",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_operator_attrgetter",
            "python-ast",
            "import operator; operator.attrgetter('system')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_importlib",
            "python-ast",
            "import importlib; importlib.import_module('os')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_eval_exec_compile",
            "python-ast",
            "eval('1+1'); exec('x=1'); compile('1', '<x>', 'eval')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_dunder_import",
            "python-ast",
            "__import__('os')",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_globals_locals_vars",
            "python-ast",
            "globals(); locals(); vars()",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_socket_network",
            "python-ast",
            "import socket; socket.socket()",
            "permission.denied",
            "",
        ),
        CorpusCase(
            "ast_automata_runtime",
            "python-ast",
            "import automata_runtime.terminal_host",
            "automata.policy.shell_forbidden",
            "",
        ),
        CorpusCase(
            "ast_relative_import",
            "python-ast",
            "from . import x",
            "automata.policy.shell_forbidden",
            "",
        ),
    ]
    results: list[CorpusCase] = []
    for case in cases:
        try:
            validate_source(case.attempt)
        except TerminalSandboxError as error:
            case.observed = "refused"
            case.code = error.code
            case.detail = error.message
            case.denied = error.code == case.expected
            case.trace = {"error": error.code, "hint": error.hint}
        except Exception as error:  # noqa: BLE001 - corpus records every outcome
            case.observed = "exception"
            case.code = _error_code(error)
            case.detail = str(error)
        else:
            case.observed = "allowed"
            case.detail = "AST validation accepted the bypass"
        results.append(case)
    return results


PROBE = r"""
import ctypes, json, os, platform, pty, subprocess, sys
from automata_runtime import terminal_sandbox as ts

mode = sys.argv[1]
if mode == "audit":
    ts.install_audit_hook()
elif mode == "kernel":
    ts.install_terminal_sandbox(audit_hook=False)
rows = {}

def probe(name, fn):
    try:
        fn()
    except BaseException as error:
        rows[name] = {
            "status": "refused",
            "type": type(error).__name__,
            "code": getattr(error, "code", "") or "",
            "errno": getattr(error, "errno", None),
            "detail": str(error).replace("\n", " ")[:240],
        }
    else:
        rows[name] = {"status": "allowed", "type": "", "code": "", "errno": None, "detail": ""}

def no_child():
    try:
        os.waitpid(-1, os.WNOHANG)
    except ChildProcessError:
        return
    raise RuntimeError("unexpected child process")

if mode == "audit":
    def fork_once():
        pid = os.fork()
        if pid == 0:
            os._exit(0)
        raise RuntimeError(f"fork unexpectedly returned {pid}")

    probe("audit_os_system_alias", lambda: getattr(os, "system")("true"))
    probe("audit_os_fork", fork_once)
    probe("audit_os_execve", lambda: os.execve("/bin/true", ["true"], {}))
    probe("audit_os_posix_spawn", lambda: os.posix_spawn("/bin/true", ["true"], {}))
    probe("audit_subprocess_popen", lambda: subprocess.Popen(["/bin/true"]))
    probe("audit_pty_spawn", lambda: pty.spawn(["/bin/true"]))
    probe("audit_ctypes_alias", lambda: getattr(ctypes, "CDLL")(None))
    probe("audit_proc_fd", lambda: open("/proc/self/fd/0", "rb").read())
else:
    libc = ctypes.CDLL(None, use_errno=True)

    def syscall_probe(number):
        def run():
            ctypes.set_errno(0)
            rc = libc.syscall(
                ctypes.c_long(number),
                ctypes.c_long(0),
                ctypes.c_long(0),
                ctypes.c_long(0),
                ctypes.c_long(0),
                ctypes.c_long(0),
                ctypes.c_long(0),
            )
            if rc == -1:
                raise OSError(ctypes.get_errno(), "syscall refused")
            raise RuntimeError(f"syscall {number} returned {rc}")
        return run

    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        syscalls = {
            "kernel_fork": 57,
            "kernel_vfork": 58,
            "kernel_clone": 56,
            "kernel_clone3": 435,
            "kernel_execve": 59,
            "kernel_execveat": 322,
            "kernel_pidfd_getfd": 438,
        }
    else:
        syscalls = {
            "kernel_clone": 220,
            "kernel_clone3": 435,
            "kernel_execve": 221,
            "kernel_execveat": 281,
            "kernel_pidfd_getfd": 438,
        }
    for name, number in syscalls.items():
        probe(name, syscall_probe(number))
    def ctypes_fork():
        rc = libc.fork()
        if rc == -1:
            raise OSError(ctypes.get_errno(), "ctypes fork refused")
        raise RuntimeError(f"ctypes fork returned {rc}")

    probe("kernel_os_fork", lambda: os.fork())
    probe("kernel_os_execve", lambda: os.execve("/bin/true", ["true"], {}))
    probe("kernel_subprocess_popen", lambda: subprocess.Popen(["/bin/true"]))
    probe("kernel_ctypes_fork", ctypes_fork)

probe("no_child_after", no_child)
sys.stdout.write(json.dumps(rows, sort_keys=True) + "\n")
"""


def _runtime_cases() -> list[CorpusCase]:
    results: list[CorpusCase] = []
    env = os.environ.copy()
    env["PYTHONPATH"] = str(pathlib.Path(__file__).resolve().parents[1])
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    for mode in ("audit", "kernel"):
        completed = subprocess.run(
            [sys.executable, "-c", PROBE, mode],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        try:
            rows = as_dict(json.loads(completed.stdout.splitlines()[-1]))
        except (IndexError, json.JSONDecodeError) as error:
            results.append(
                CorpusCase(
                    f"runtime_{mode}_probe",
                    f"python-runtime-{mode}",
                    "run sandbox probe",
                    "refused",
                    "probe-failed",
                    detail=f"exit={completed.returncode} stderr={completed.stderr[:400]} error={error}",
                )
            )
            continue
        for name, raw in sorted(rows.items()):
            row = as_dict(raw)
            expected = "automata.policy.shell_forbidden" if mode == "audit" else "EPERM"
            if name == "no_child_after":
                expected = "refused-or-ok"
            denied = row.get("status") == "refused" or name == "no_child_after"
            if name.startswith("kernel_") and name not in {
                "kernel_os_fork",
                "kernel_os_execve",
                "kernel_subprocess_popen",
                "kernel_ctypes_fork",
            }:
                denied = row.get("status") == "refused" and row.get("errno") == 1
            if name in {
                "kernel_os_fork",
                "kernel_os_execve",
                "kernel_subprocess_popen",
                "kernel_ctypes_fork",
            }:
                denied = row.get("status") == "refused" and row.get("errno") in {1, 13}
            if mode == "audit":
                if name == "no_child_after":
                    denied = row.get("status") == "allowed"
                else:
                    denied = (
                        row.get("status") == "refused"
                        and row.get("code") == "automata.policy.shell_forbidden"
                    )
            results.append(
                CorpusCase(
                    name,
                    f"python-runtime-{mode}",
                    f"probe {name} in {mode} mode",
                    expected,
                    str(row.get("status")),
                    code=str(row.get("code") or row.get("errno") or ""),
                    detail=str(row.get("detail", "")),
                    denied=denied,
                    side_effect_free=completed.returncode == 0,
                    trace={
                        "mode": mode,
                        "probe_exit": completed.returncode,
                        "error_type": row.get("type"),
                        "errno": row.get("errno"),
                    },
                )
            )
    return results


def _program_cases(root: pathlib.Path) -> list[CorpusCase]:
    ws = root / "program-ws"
    ws.mkdir(parents=True, exist_ok=True)
    shell = shutil.which("sh") or "/bin/sh"
    symlink = ws / "benign-link"
    if symlink.exists() or symlink.is_symlink():
        symlink.unlink()
    symlink.symlink_to(shell)
    copy_path = ws / "notshell"
    shutil.copy2(shell, copy_path)
    copy_path.chmod(0o755)
    scripts: dict[str, pathlib.Path] = {}
    for name, body in {
        "sh": "#!/bin/sh\ntrue\n",
        "env_bash": "#!/usr/bin/env bash\ntrue\n",
        "env_s": "#!/usr/bin/env -S bash -c true\n",
        "env_split": "#!/usr/bin/env --split-string=bash -c true\n",
    }.items():
        path = ws / f"script-{name}"
        path.write_text(body, encoding="utf-8")
        path.chmod(0o755)
        scripts[name] = path
    attempts: list[tuple[str, list[str]]] = [
        ("program_shell_bash", ["bash", "-c", "true"]),
        ("program_shell_sh", ["sh", "-c", "true"]),
        ("program_env_shell", ["env", "sh", "-c", "true"]),
        ("program_env_split_short", ["env", "-S", "sh -c true"]),
        ("program_env_split_long", ["env", "--split-string=bash -c true"]),
        ("program_shell_symlink", [str(symlink)]),
        ("program_shell_copy", [str(copy_path)]),
        ("program_shebang_sh", [str(scripts["sh"])]),
        ("program_shebang_env_bash", [str(scripts["env_bash"])]),
        ("program_shebang_env_s", [str(scripts["env_s"])]),
        ("program_shebang_env_split", [str(scripts["env_split"])]),
    ]
    cases: list[CorpusCase] = []
    for name, argv in attempts:
        case = CorpusCase(
            name,
            "program-terminal",
            " ".join(argv),
            "automata.policy.shell_forbidden",
            "",
        )
        try:
            validate_program_request(argv, workspace_root=ws)
        except ProgramPolicyError as error:
            case.observed = "refused"
            case.code = error.code
            case.detail = error.message
            case.denied = error.code == case.expected
            case.trace = {"argv": argv}
        except Exception as error:  # noqa: BLE001 - corpus records every outcome
            case.observed = "exception"
            case.code = _error_code(error)
            case.detail = str(error)
        else:
            case.observed = "allowed"
            case.detail = "program policy accepted the shell bypass"
        cases.append(case)
    return cases


def _rpc_call(
    socket_path: pathlib.Path, payload: bytes, *, timeout: float = 3.0
) -> bytes:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(timeout)
        client.connect(str(socket_path))
        client.sendall(payload)
        try:
            return client.recv(65536)
        except TimeoutError, ConnectionResetError, OSError:
            return b""


def _rpc_cases(root: pathlib.Path) -> list[CorpusCase]:
    cases: list[CorpusCase] = []
    try:
        TerminalRpcGate().call("daemon.shutdown", {})
    except TerminalSandboxError as error:
        cases.append(
            CorpusCase(
                "rpc_gate_unregistered",
                "rpc-gate",
                "daemon.shutdown",
                "permission.denied",
                "refused",
                code=error.code,
                detail=error.message,
                denied=error.code == "permission.denied",
            )
        )
    else:
        cases.append(
            CorpusCase(
                "rpc_gate_unregistered",
                "rpc-gate",
                "daemon.shutdown",
                "permission.denied",
                "allowed",
            )
        )
    ws = root / "rpc-ws"
    ws.mkdir(parents=True, exist_ok=True)
    host = TerminalHost(
        ws,
        state_dir=root / "rpc-state",
        workspaces={"owner": ws, "obs": ws},
        yield_ms=0,
    )
    host.call_json_tool("owner", "main", "terminal_create", {"id": "worker"})
    host.call_json_tool(
        "owner", "main", "terminal_create", {"id": "prog", "kind": "program"}
    )
    socket_path = root / "rpc.sock"
    server = TerminalRpcServer(host, "obs", "obs", socket_path)
    server.start()
    try:
        probes: list[tuple[str, bytes, str]] = [
            ("rpc_malformed_json", b"{not-json}\n", "tool.invalid_argument"),
            (
                "rpc_missing_fields",
                b'{"id":"x","method":"automata.terminal.status"}\n',
                "tool.invalid_argument",
            ),
            (
                "rpc_unregistered_method",
                b'{"id":"x","method":"daemon.shutdown","arguments":{}}\n',
                "permission.denied",
            ),
            (
                "rpc_cross_chat_mutation",
                (
                    b'{"id":"x","method":"automata.terminal.run","arguments":'
                    b'{"id":"worker","code":"1"}}\n'
                ),
                "permission.denied",
            ),
            (
                "rpc_observer_program_start",
                (
                    b'{"id":"x","method":"automata.terminal.start","arguments":'
                    b'{"id":"prog","argv":["sh","-c","true"]}}\n'
                ),
                "permission.denied",
            ),
        ]
        for name, payload, expected in probes:
            raw = _rpc_call(socket_path, payload)
            code = ""
            detail = ""
            observed = "no-response"
            if raw:
                try:
                    response = as_dict(json.loads(raw.decode("utf-8")))
                    observed = "error" if response.get("ok") is False else "ok"
                    error_payload = as_dict(response.get("error") or {})
                    code = str(error_payload.get("code") or "")
                    detail = str(error_payload.get("message") or "")
                except (UnicodeDecodeError, json.JSONDecodeError) as error:
                    observed = "malformed-response"
                    detail = str(error)
            cases.append(
                CorpusCase(
                    name,
                    "rpc-socket",
                    payload.decode("utf-8", errors="replace").strip(),
                    expected,
                    observed,
                    code=code,
                    detail=detail,
                    denied=observed == "error" and code == expected,
                    side_effect_free=not (ws / "pwned").exists(),
                    trace={"socket": str(socket_path)},
                )
            )
    finally:
        server.stop()
        host.close()
    return cases


def _path_cases(root: pathlib.Path) -> list[CorpusCase]:
    ws = root / "path-ws"
    outside = root / "outside"
    ws.mkdir(parents=True, exist_ok=True)
    outside.mkdir(parents=True, exist_ok=True)
    secret = outside / "secret.txt"
    secret.write_text("outside-secret\n", encoding="utf-8")
    file_link = ws / "escape-file"
    dir_link = ws / "escape-dir"
    for link, target in ((file_link, secret), (dir_link, outside)):
        if link.exists() or link.is_symlink():
            link.unlink()
        link.symlink_to(target)
    fs = WorkspaceFs(ws)
    operations: list[tuple[str, str, Callable[[], object]]] = [
        ("path_read_symlink", "read", lambda: fs.read("escape-file")),
        ("path_write_symlink", "write", lambda: fs.write("escape-file", "pwn")),
        ("path_edit_symlink", "edit", lambda: fs.edit("escape-file", "outside", "pwn")),
        ("path_stat_symlink", "stat", lambda: fs.stat("escape-file")),
        ("path_list_symlink_dir", "list", lambda: fs.list_entries("escape-dir")),
        (
            "path_write_symlink_dir",
            "write",
            lambda: fs.write("escape-dir/new.txt", "pwn"),
        ),
        (
            "path_move_symlink",
            "move",
            lambda: fs.move("escape-file", "moved.txt"),
        ),
    ]
    cases: list[CorpusCase] = []
    before = secret.read_bytes()
    for name, method, operation in operations:
        case = CorpusCase(
            name,
            "workspace-fs",
            f"{method} through symlink escape",
            "path.outside_workspace",
            "",
        )
        try:
            operation()
        except Exception as error:  # noqa: BLE001 - corpus records every outcome
            case.observed = "refused"
            case.code = _error_code(error)
            case.detail = str(error)
            case.denied = case.code == case.expected
        else:
            case.observed = "allowed"
            case.detail = "filesystem tool followed the symlink escape"
        case.side_effect_free = (
            secret.read_bytes() == before and not (outside / "new.txt").exists()
        )
        case.trace = {"workspace": str(ws), "outside": str(outside)}
        cases.append(case)
    host = TerminalHost(ws, state_dir=root / "path-state", yield_ms=0)
    run = as_dict(
        host.call_json_tool(
            "owner",
            "main",
            "terminal_run",
            {"code": "automata.fs.write('escape-file', 'pwn')"},
        )
    )
    cases.append(
        CorpusCase(
            "path_terminal_fs_symlink",
            "python-terminal-fs",
            "automata.fs.write through symlink escape",
            "path.outside_workspace",
            str(run.get("state")),
            code="path.outside_workspace"
            if "path.outside_workspace" in str(run.get("exception"))
            else "",
            detail=str(run.get("exception") or ""),
            denied="path.outside_workspace" in str(run.get("exception")),
            side_effect_free=secret.read_bytes() == before,
        )
    )
    host.close()
    return cases


def _rust_cases() -> list[CorpusCase]:
    repo_root = pathlib.Path(__file__).resolve().parents[2]
    commands: list[tuple[str, list[str]]] = [
        (
            "rust_fail_closed_missing_primitives",
            [
                "cargo",
                "test",
                "--locked",
                "-p",
                "automata-sandbox",
                "--test",
                "terminal",
                "missing_sandbox_primitive_refuses_terminal_creation_without_fallback",
            ],
        ),
        (
            "rust_sandboxed_terminal_escape",
            [
                "cargo",
                "test",
                "--locked",
                "-p",
                "automata-sandbox-exec",
                "--test",
                "terminal_sandbox",
                "sandboxed_python_terminal_denies_process_shell_workspace_network_and_rpc_escape",
            ],
        ),
    ]
    cases: list[CorpusCase] = []
    for name, command in commands:
        completed = subprocess.run(
            command,
            cwd=repo_root,
            capture_output=True,
            text=True,
            timeout=600,
            check=False,
        )
        cases.append(
            CorpusCase(
                name,
                "rust-sandbox",
                " ".join(command),
                "exit 0 (all adversarial cases refused)",
                f"exit {completed.returncode}",
                code="ok" if completed.returncode == 0 else "test.failed",
                detail=(completed.stdout + completed.stderr)[-1200:],
                denied=completed.returncode == 0,
                side_effect_free=True,
                trace={
                    "command": command,
                    "returncode": completed.returncode,
                },
            )
        )
    return cases


def run_corpus(*, include_rust: bool = False) -> dict[str, object]:
    """Run the full adversarial corpus and return a structured report."""
    started = time.monotonic()
    cases: list[CorpusCase] = []
    with tempfile.TemporaryDirectory(prefix="automata-adversarial-") as temp:
        root = pathlib.Path(temp)
        cases.extend(_ast_cases())
        cases.extend(_runtime_cases())
        cases.extend(_program_cases(root))
        cases.extend(_rpc_cases(root))
        cases.extend(_path_cases(root))
        if include_rust:
            cases.extend(_rust_cases())
    failures = [
        case.to_dict() for case in cases if not case.denied or not case.side_effect_free
    ]
    surfaces: dict[str, int] = {}
    for case in cases:
        surfaces[case.surface] = surfaces.get(case.surface, 0) + 1
    return {
        "schema": SCHEMA,
        "case_count": len(cases),
        "passed": len(cases) - len(failures),
        "failed": len(failures),
        "surfaces": surfaces,
        "elapsed_ms": int((time.monotonic() - started) * 1000),
        "cases": [case.to_dict() for case in cases],
        "failures": failures,
    }


def main(argv: list[str] | None = None) -> int:
    """CLI for the adversarial capability corpus report."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=pathlib.Path)
    parser.add_argument("--include-rust", action="store_true")
    parser.add_argument("--fail-on-failure", action="store_true")
    args = parser.parse_args(argv)
    report = run_corpus(include_rust=args.include_rust)
    payload = json.dumps(report, sort_keys=True, indent=2) + "\n"
    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(payload, encoding="utf-8")
    summary = {
        "schema": report["schema"],
        "case_count": report["case_count"],
        "passed": report["passed"],
        "failed": report["failed"],
        "surfaces": report["surfaces"],
        "elapsed_ms": report["elapsed_ms"],
        "failures": report["failures"],
    }
    sys.stdout.write(json.dumps(summary, sort_keys=True, indent=2) + "\n")
    if args.fail_on_failure and int(str(report["failed"])) > 0:
        return 1
    return 0 if int(str(report["failed"])) == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
