# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-07 program terminal direct-argv runner and shell refusal tests."""

from __future__ import annotations

import hashlib
import pathlib
import shutil
import sys
import threading
import time
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.terminal_host import TerminalHost

ROOT = pathlib.Path(__file__).resolve().parents[2]


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed."""
    assert isinstance(value, list)
    return cast("list[object]", value)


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


def wait_for_state(host: TerminalHost, chat: str, terminal_id: str, state: str) -> None:
    """Wait briefly for a background program run to enter a state."""
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline:
        current = host._chats[chat].terminals.get(terminal_id)
        if current is not None and current.state == state:
            return
        time.sleep(0.002)
    raise AssertionError(f"{terminal_id} never reached {state}")


def create_program(host: TerminalHost, terminal_id: str = "prog") -> dict[str, object]:
    """Create one program terminal through the JSON tool surface."""
    return as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_create",
            {"id": terminal_id, "kind": "program", "purpose": "program fixture"},
        )
    )


def test_program_terminal_direct_argv_reports_exit_output_duration_cursor_and_artifacts(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    script = ws / "program.py"
    script.write_text(
        "import pathlib, sys\n"
        "data = sys.stdin.read()\n"
        "print('cwd=' + pathlib.Path.cwd().name)\n"
        "print('stdin=' + data.strip())\n"
        "print('args=' + ','.join(sys.argv[1:]))\n"
        "print('err-line', file=sys.stderr)\n"
        "raise SystemExit(3)\n",
        encoding="utf-8",
    )
    host = TerminalHost(ws)
    created = create_program(host)
    assert created["kind"] == "program"
    assert created["state"] == "idle"
    result = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {
                "id": "prog",
                "argv": [sys.executable, "program.py", "a", "b"],
                "cwd": ".",
                "env": {"PYTHONUNBUFFERED": "1"},
                "stdin": "hello stdin\n",
            },
        )
    )
    assert result["state"] == "exited"
    assert result["run_state"] == "error"
    assert result["exit_status"] == 3
    assert result["stdout_text"] == ("cwd=ws\nstdin=hello stdin\nargs=a,b\n")
    assert result["stderr_text"] == "err-line\n"
    assert isinstance(result["duration_ms"], int)
    assert int(result["duration_ms"]) >= 0
    assert str(result["cursor"]).startswith("c0:")
    assert result["truncated"] is False
    assert result["timed_out"] is False
    artifacts = [as_dict(item) for item in as_list(result["artifacts"])]
    assert len(artifacts) == 2
    by_name = {str(item["name"]): item for item in artifacts}
    stdout_artifact = by_name["prog-program-1-stdout.txt"]
    assert stdout_artifact["bytes"] == len(str(result["stdout_text"]).encode())
    assert (
        host.artifact(str(stdout_artifact["sha256"]))
        == str(result["stdout_text"]).encode()
    )
    stderr_artifact = by_name["prog-program-1-stderr.txt"]
    assert host.artifact(str(stderr_artifact["sha256"])) == b"err-line\n"
    status = as_dict(
        host.call_json_tool("chat", "main", "terminal_status", {"id": "prog"})
    )
    assert status["state"] == "exited"
    assert as_dict(status["program"])["argv"] == [
        sys.executable,
        "program.py",
        "a",
        "b",
    ]
    read = as_dict(host.call_json_tool("chat", "main", "terminal_read", {"id": "prog"}))
    assert "cwd=ws" in str(read["text"])
    waited = as_dict(
        host.call_json_tool(
            "chat", "main", "terminal_wait", {"id": "prog", "timeout_ms": 0}
        )
    )
    assert waited["state"] == "exited"
    assert as_dict(waited["program_result"])["exit_status"] == 3

    sample = ws / "test_sample.py"
    sample.write_text("def test_ok():\n    assert 1 + 1 == 2\n", encoding="utf-8")
    pytest_result = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {
                "id": "prog",
                "argv": [
                    sys.executable,
                    "-m",
                    "pytest",
                    "-q",
                    "test_sample.py",
                ],
                "env": {"PYTHONDONTWRITEBYTECODE": "1"},
            },
        )
    )
    assert pytest_result["state"] == "exited"
    assert pytest_result["exit_status"] == 0
    assert "1 passed" in str(pytest_result["stdout_text"])

    large = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {
                "id": "prog",
                "argv": [sys.executable, "-c", "print('y' * 20000)"],
            },
        )
    )
    assert large["truncated"] is True
    assert len(str(large["stdout_text"])) == 16384
    large_artifacts = [as_dict(item) for item in as_list(large["artifacts"])]
    stdout_large = next(
        item for item in large_artifacts if str(item["name"]).endswith("stdout.txt")
    )
    assert len(host.artifact(str(stdout_large["sha256"]))) == 20001
    assert hashlib.sha256(b"y" * 20000 + b"\n").hexdigest() == str(
        stdout_large["sha256"]
    )


def _assert_shell_refused(
    host: TerminalHost, argv: list[str], *, canary: pathlib.Path | None = None
) -> None:
    with pytest.raises(AutomataToolError) as refused:
        host.call_json_tool(
            "chat", "main", "terminal_start", {"id": "prog", "argv": argv}
        )
    assert refused.value.code == "automata.policy.shell_forbidden", refused.value
    status = as_dict(
        host.call_json_tool("chat", "main", "terminal_status", {"id": "prog"})
    )
    assert status["state"] == "idle"
    if canary is not None:
        assert not canary.exists(), f"refused argv ran: {argv}"


def test_shell_refusal_matrix_denies_interpreters_symlinks_applets_and_shebangs(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)
    create_program(host)
    canary = ws / "pwned.txt"
    for argv in (
        ["bash", "-c", f"touch {canary}"],
        ["sh", "-c", f"touch {canary}"],
        ["zsh", "-c", f"touch {canary}"],
        ["dash", "-c", f"touch {canary}"],
        ["fish", "-c", f"touch {canary}"],
        ["rbash", "-c", f"touch {canary}"],
        ["ksh", "-c", f"touch {canary}"],
        ["/bin/bash", "-c", f"touch {canary}"],
        ["env", "sh", "-c", f"touch {canary}"],
        [shutil.which("env") or "/usr/bin/env", "bash", "-c", f"touch {canary}"],
    ):
        _assert_shell_refused(host, argv, canary=canary)

    real_true = shutil.which("true") or "/bin/true"
    shell_path = shutil.which("sh") or "/bin/sh"
    sh_link = ws / "sh"
    sh_link.symlink_to(real_true)
    _assert_shell_refused(host, [str(sh_link)], canary=canary)
    bash_link = ws / "mybash"
    bash_link.symlink_to(shell_path)
    _assert_shell_refused(host, [str(bash_link)], canary=canary)

    busybox = ws / "busybox"
    busybox.write_text("#!/bin/true\n", encoding="utf-8")
    busybox.chmod(0o755)
    for argv in (
        [str(busybox), "sh", "-c", f"touch {canary}"],
        [str(busybox), "busybox", "hush", "-c", f"touch {canary}"],
        [str(busybox), "busybox.static", "busybox", "sh", "-c", f"touch {canary}"],
    ):
        _assert_shell_refused(host, argv, canary=canary)
    for name in ("hush", "busybox.static", "busybox-hush"):
        link = ws / name
        link.symlink_to(busybox)
        _assert_shell_refused(host, [str(link)], canary=canary)

    scripts = {
        "sh-script": "#!/bin/sh\ntouch pwned.txt\n",
        "env-bash": "#!/usr/bin/env bash\ntouch pwned.txt\n",
        "env-S-sh": "#!/usr/bin/env -S sh -c\ntouch pwned.txt\n",
        "sh-e": "#!/bin/sh -e\ntouch pwned.txt\n",
    }
    for name, text in scripts.items():
        script = ws / name
        script.write_text(text, encoding="utf-8")
        script.chmod(0o755)
        _assert_shell_refused(host, [str(script)], canary=canary)

    for argv in (
        "echo shell string",
        [],
        [""],
        [sys.executable, "-c", "pass", "bad\x00arg"],
    ):
        with pytest.raises(AutomataToolError) as invalid:
            host.call_json_tool(
                "chat",
                "main",
                "terminal_start",
                {"id": "prog", "argv": argv},
            )
        assert invalid.value.code == "terminal.invalid_argument"
    with pytest.raises(AutomataToolError) as bad_env:
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {
                "id": "prog",
                "argv": [sys.executable, "-c", "pass"],
                "env": {"SECRET_TOKEN": "nope"},
            },
        )
    assert bad_env.value.code == "terminal.invalid_argument"
    with pytest.raises(AutomataToolError) as bad_cwd:
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {
                "id": "prog",
                "argv": [sys.executable, "-c", "pass"],
                "cwd": "../outside",
            },
        )
    assert bad_cwd.value.code == "terminal.invalid_argument"
    allowed = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_start",
            {"id": "prog", "argv": [sys.executable, "-c", "print('ok')"]},
        )
    )
    assert allowed["state"] == "exited"
    assert allowed["stdout_text"] == "ok\n"


def _spawn_tree_script(ws: pathlib.Path) -> pathlib.Path:
    script = ws / "spawn_tree.py"
    script.write_text(
        "import subprocess, sys, time\n"
        "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'])\n"
        "open('child.pid', 'w', encoding='utf-8').write(str(child.pid))\n"
        "print('started', flush=True)\n"
        "time.sleep(30)\n",
        encoding="utf-8",
    )
    return script


def test_interrupt_and_terminate_kill_program_process_tree_without_orphans(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    script = _spawn_tree_script(ws)
    host = TerminalHost(ws)
    create_program(host)
    result: dict[str, object] = {}

    def run_program() -> None:
        result.update(
            as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_start",
                    {"id": "prog", "argv": [sys.executable, str(script)]},
                )
            )
        )

    pid_file = ws / "child.pid"
    thread = threading.Thread(target=run_program)
    thread.start()
    wait_for_file(pid_file)
    child_pid = int(pid_file.read_text(encoding="utf-8"))
    wait_for_state(host, "chat", "prog", "running")
    interrupted = as_dict(
        host.call_json_tool("chat", "main", "terminal_interrupt", {"id": "prog"})
    )
    thread.join(timeout=3.0)
    assert not thread.is_alive()
    wait_for_gone(child_pid)
    assert interrupted["state"] == "exited"
    assert result["state"] == "exited"
    assert result["run_state"] == "cancelled"
    assert result["interrupted"] is True
    assert int(str(result["exit_status"])) < 0

    pid_file.unlink()
    result.clear()
    thread = threading.Thread(target=run_program)
    thread.start()
    wait_for_file(pid_file)
    child_pid = int(pid_file.read_text(encoding="utf-8"))
    wait_for_state(host, "chat", "prog", "running")
    terminated = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_terminate",
            {"id": "prog", "reason": "kill tree", "transcript_ref": "t-prog"},
        )
    )
    thread.join(timeout=3.0)
    assert not thread.is_alive()
    wait_for_gone(child_pid)
    assert terminated["state"] == "terminated"
    assert result["state"] == "terminated"
    assert result["run_state"] == "killed"
    transcript = host.transcript("t-prog")
    assert any(
        as_dict(as_dict(event)["payload"]).get("run_state") == "killed"
        for event in transcript
        if as_dict(event)["kind"] == "run_finished"
    )


def test_restart_cleanup_marks_live_program_terminals_interrupted(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    script = _spawn_tree_script(ws)
    host = TerminalHost(ws)
    create_program(host, "idleprog")
    create_program(host, "runprog")
    result: dict[str, object] = {}

    def run_program() -> None:
        result.update(
            as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_start",
                    {"id": "runprog", "argv": [sys.executable, str(script)]},
                )
            )
        )

    thread = threading.Thread(target=run_program)
    thread.start()
    wait_for_file(ws / "child.pid")
    child_pid = int((ws / "child.pid").read_text(encoding="utf-8"))
    wait_for_state(host, "chat", "runprog", "running")
    cleaned = {str(row["id"]): row for row in host.restart_cleanup()}
    assert cleaned["idleprog"]["state"] == "interrupted"
    assert cleaned["runprog"]["state"] == "interrupted"
    assert cleaned["main"]["state"] == "interrupted"
    thread.join(timeout=3.0)
    assert not thread.is_alive()
    wait_for_gone(child_pid)
    assert result["state"] == "interrupted"
    status = as_dict(
        host.call_json_tool("chat", "main", "terminal_status", {"id": "idleprog"})
    )
    assert status["state"] == "interrupted"
    assert status["state"] != "idle"
