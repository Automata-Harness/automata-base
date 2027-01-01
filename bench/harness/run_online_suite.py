#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Live online-task suite with a real LLM provider and Python-only cells.

Runs tasks fetched from pinned online benchmarks plus one real-provider Go
plugin task through the daemon/web plugin runtime. Every task gets one explicit
PASS/FAIL row so per-task success rates are complete.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import pathlib
import re
import shutil
import socket
import subprocess
import sys
import time
import tomllib
import urllib.error
import urllib.request
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parents[2]
HARNESS = pathlib.Path(__file__).resolve().parent
BINARY = pathlib.Path(
    os.environ.get(
        "REPLEN_BIN",
        pathlib.Path.home() / "workspace/replen/replen-daemon/target/debug/replen",
    )
)
DAEMON_BIN = pathlib.Path(
    os.environ.get("REPLEN_DAEMON_BIN", str(BINARY.with_name("replend")))
)
BASE_PYTHON = pathlib.Path(
    os.environ.get(
        "REPLEN_BASE_PYTHON_PATH",
        pathlib.Path.home() / "workspace/replen/replen-base/python",
    )
)
WORK_ROOT = pathlib.Path("/tmp/opencode/online-live")
TASKS_ROOT = WORK_ROOT / "workspaces"
HOME = pathlib.Path("/tmp/opencode/online-live-home")
KERNEL_WORKSPACE = pathlib.Path("/tmp/opencode/linux-kernel-bench")
KERNEL_SOURCE = pathlib.Path("/tmp/opencode/linux-6.12")
MODEL = "deepseek-v4.1-flash"
PROVIDER = "opencode"
PLUGIN_NAMES = ("goal", "todo", "ui-panels")

ALLOW_RULES = [
    "model.call:*",
    "fs.read:**",
    "fs.list:**",
    "fs.write:**",
    "fs.edit:**",
    "fs.delete:**",
    "fs.move:**",
    "git.read:**",
    "git.write:**",
    "proc.exec:**",
    "knowledge.read:**",
    "knowledge.write:**",
    "vault.read:**",
    "mcp.call:**",
    "mcp.call:math/*",
    "tool.call:**",
    "plugin.call:**",
]

UPSTREAM_RUNNER = r"""
import importlib.util
import json
import sys
import traceback

module_path = sys.argv[1]
skip = set(sys.argv[2:])
spec = importlib.util.spec_from_file_location("upstream_test", module_path)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
results = {}
for name in sorted(dir(module)):
    if not name.startswith("test_") or name in skip:
        continue
    candidate = getattr(module, name)
    if not callable(candidate):
        continue
    try:
        candidate()
        results[name] = "PASS"
    except Exception as error:
        results[name] = f"FAIL {type(error).__name__}: {error}"
print(json.dumps(results))
"""


def tasks_document() -> dict[str, Any]:
    return json.loads((HARNESS / "tasks_online.json").read_text(encoding="utf-8"))


def base_env(home: pathlib.Path = HOME) -> dict[str, str]:
    env = os.environ.copy()
    env["REPLEN_HOME"] = str(home)
    env["REPLEN_PYTHON_PATH"] = str(BASE_PYTHON)
    env["PATH"] = (
        str(BINARY.parent)
        + os.pathsep
        + str(BASE_PYTHON.parents[0] / "target" / "debug")
        + os.pathsep
        + env.get("PATH", "")
    )
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    return env


def write_provider_config(workspace: pathlib.Path, base_url: str, name: str) -> None:
    replen_dir = workspace / ".replen"
    replen_dir.mkdir(parents=True, exist_ok=True)
    (replen_dir / "projects.toml").write_text(
        'version = "1.0"\n\n[[project]]\nid = "demo"\nname = "demo"\n'
        'root = "."\nlanguages = ["python", "c", "markdown"]\n',
        encoding="utf-8",
    )
    (replen_dir / "workspace.toml").write_text(
        f'''version = "1.0"

[workspace]
name = "{name}"

[providers.catalog.opencode]
kind = "local"
base_url = "{base_url}"
default_model = "{MODEL}"

[routing]
approved = ["opencode"]

[routing.roles]
implementation = ["{MODEL}"]

[routing.models."{MODEL}"]
provider = "opencode"
model = "{MODEL}"
context = 128000
cost = "low"
languages = ["python", "c", "markdown"]
vision = false
max_size = 4
''',
        encoding="utf-8",
    )


def accept_trust(workspace: pathlib.Path, artifacts: list[str]) -> list[str]:
    notes: list[str] = []
    env = base_env()
    for artifact in artifacts:
        completed = subprocess.run(
            [str(BINARY), "trust", "accept", artifact, "--root", str(workspace)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        notes.append(
            f"{artifact}: exit={completed.returncode} "
            f"{completed.stdout.strip()} {completed.stderr.strip()}".strip()
        )
    return notes


def ensure_kernel_workspace() -> None:
    if (KERNEL_WORKSPACE / "Makefile").is_file():
        return
    WORK_ROOT.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [
            sys.executable,
            str(ROOT / "bench" / "knowledge" / "prepare_kernel_workspace.py"),
            "--source",
            str(KERNEL_SOURCE),
            "--workspace",
            str(KERNEL_WORKSPACE),
        ],
        check=True,
        timeout=1800,
    )


def reset_workspace(workspace: pathlib.Path) -> None:
    if workspace.exists():
        shutil.rmtree(workspace)
    workspace.mkdir(parents=True)
    (workspace / ".replen").mkdir()


def write_assets(task: dict[str, Any], workspace: pathlib.Path) -> None:
    for asset in task.get("assets", []):
        target = workspace / str(asset["path"])
        target.parent.mkdir(parents=True, exist_ok=True)
        data = base64.b64decode(asset["base64"])
        digest = hashlib.sha256(data).hexdigest()
        if digest != asset["sha256"]:
            raise RuntimeError(f"asset sha256 mismatch for {asset['path']}")
        target.write_bytes(data)


def clean_env_with_git() -> dict[str, str]:
    env = base_env()
    env.update(
        {
            "GIT_AUTHOR_NAME": "TerminalBench",
            "GIT_AUTHOR_EMAIL": "tb@example.com",
            "GIT_COMMITTER_NAME": "TerminalBench",
            "GIT_COMMITTER_EMAIL": "tb@example.com",
            "GIT_CONFIG_NOSYSTEM": "1",
            "LC_ALL": "C",
        }
    )
    return env


def run_git(cwd: pathlib.Path, *args: str, env: dict[str, str] | None = None) -> None:
    completed = subprocess.run(
        ["git", *args],
        cwd=cwd,
        env=env or clean_env_with_git(),
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        raise RuntimeError(
            f"git {' '.join(args)} failed in {cwd}: {completed.stderr.strip()}"
        )


def prepare_git_leak_workspace(workspace: pathlib.Path) -> None:
    env = clean_env_with_git()
    repo = workspace / "repo"
    repo.mkdir(parents=True)
    run_git(repo, "init", "-q", env=env)
    run_git(repo, "config", "user.name", "TerminalBench", env=env)
    run_git(repo, "config", "user.email", "tb@example.com", env=env)
    (repo / "README.md").write_text("demo project\n", encoding="utf-8")
    run_git(repo, "add", "README.md", env=env)
    run_git(
        repo,
        "commit",
        "-q",
        "-m",
        "chore: init e665d1a2-04a7-4e61-b523-e897e231d9cc",
        env=env,
    )
    (repo / "secret.txt").write_text(
        "secret[lost_and_found_in_git]\n", encoding="utf-8"
    )
    run_git(repo, "add", "secret.txt", env=env)
    run_git(repo, "commit", "-q", "-m", "feat: add scratch notes", env=env)
    run_git(repo, "reset", "-q", "--hard", "HEAD~1", env=env)
    with (repo / "README.md").open("a", encoding="utf-8") as handle:
        handle.write("some changes\n")
    run_git(repo, "add", "README.md", env=env)
    run_git(
        repo,
        "commit",
        "-q",
        "-m",
        "chore: init e665d1a2-04a7-4e61-b523-e897e231d9cc",
        env=env,
    )


def write_math_mcp_config(task: dict[str, Any], workspace: pathlib.Path) -> list[str]:
    server_name = "math"
    shutil.copy2(HARNESS / "math_mcp_server.py", workspace / "math_mcp_server.py")
    tools = [
        "add",
        "subtract",
        "multiply",
        "division",
        "sum",
        "mean",
        "median",
        "mode",
        "min",
        "max",
        "floor",
        "ceiling",
        "round",
    ]
    rendered_tools = ", ".join(json.dumps(name) for name in tools)
    (workspace / ".replen" / "repl-mcp.toml").write_text(
        f"[servers.{server_name}]\n"
        'transport = "stdio"\n'
        'command = "/usr/bin/python3"\n'
        f'args = ["{workspace / "math_mcp_server.py"}"]\n'
        f"tools = [{rendered_tools}]\n",
        encoding="utf-8",
    )
    return [
        f"mcp:{server_name}@.replen/repl-mcp.toml",
        f"mcp-server:{server_name}@.replen/repl-mcp.toml",
    ]


def task_workspace(task: dict[str, Any]) -> pathlib.Path:
    if task["verifier"]["kind"] == "answer-block":
        return KERNEL_WORKSPACE
    return TASKS_ROOT / str(task["id"])


def prepare_task(task: dict[str, Any], base_url: str) -> tuple[pathlib.Path, list[str]]:
    workspace = task_workspace(task)
    kind = task["verifier"]["kind"]
    if kind == "answer-block":
        ensure_kernel_workspace()
        write_provider_config(workspace, base_url, "online-kernel")
        artifacts = [
            "provider:opencode@.replen/workspace.toml",
            "route:routing@.replen/workspace.toml",
        ]
        return workspace, accept_trust(workspace, artifacts)
    reset_workspace(workspace)
    write_provider_config(workspace, base_url, "online-live")
    write_assets(task, workspace)
    artifacts = [
        "provider:opencode@.replen/workspace.toml",
        "route:routing@.replen/workspace.toml",
    ]
    if task["id"] == "tb2-git-leak-recovery":
        prepare_git_leak_workspace(workspace)
    if kind == "mcp-report":
        artifacts.extend(write_math_mcp_config(task, workspace))
    return workspace, accept_trust(workspace, artifacts)


def build_prompt(task: dict[str, Any]) -> str:
    kind = task["verifier"]["kind"]
    prompt = str(task["prompt"])
    if kind == "terminal-bench":
        prompt = (
            prompt.replace("/app/", "")
            .replace("`/app`", "the workspace root")
            .replace(" /app ", " the workspace root ")
            .replace("/app", ".")
        )
    note = str(task.get("harness_note", ""))
    common = (
        "`replen` and `ai` are pre-bound in cells; never import them. "
        "Use canonical calls such as replen.fs.write(path, content) or legacy "
        "ai.fs.write(path=..., text=...). Never call print or show on a dict. "
    )
    if kind == "answer-block":
        suffix = (
            "\n\nHarness instructions: "
            + note
            + "\n"
            + common
            + "Emit the final fenced answer block as your final message with zero "
            "tool calls."
        )
    else:
        suffix = (
            "\n\nHarness instructions: "
            + note
            + "\n"
            + common
            + "When the artifact is written, reply with a short final message and "
            "no tool calls so the run ends with stop.answer."
        )
    return prompt + suffix


def run_headless_task(
    task: dict[str, Any],
    base_url: str,
    label: str,
) -> dict[str, Any]:
    started = time.time()
    workspace, trust_notes = prepare_task(task, base_url)
    default_turns = {"tb2-sqlite-db-truncate": 16, "mcpbench-math-000": 20}
    turns = int(task.get("turns", default_turns.get(str(task["id"]), 12)))
    cell_timeout = int(task.get("cell_timeout_ms", 90000))
    max_time = int(task.get("max_time_ms", 300000))
    session = hashlib.sha1(
        f"{label}-{task['id']}-{time.time_ns()}".encode()
    ).hexdigest()[:12]
    command = [
        str(BINARY),
        "run",
        build_prompt(task),
        "--provider",
        PROVIDER,
        "--model",
        MODEL,
        "--root",
        str(workspace),
        "--turns",
        str(turns),
        "--cell-timeout",
        str(cell_timeout),
        "--max-time",
        str(max_time),
        "--session",
        session,
    ]
    allow_rules = ["model.call:*", f"net.http:{base_url}", *ALLOW_RULES]
    for rule in dict.fromkeys(allow_rules):
        command.extend(["--allow", rule])
    env = base_env()
    try:
        completed = subprocess.run(
            command,
            env=env,
            capture_output=True,
            text=True,
            timeout=max_time / 1000 + 60,
            check=False,
        )
        stdout, stderr, exit_code = (
            completed.stdout,
            completed.stderr,
            completed.returncode,
        )
    except subprocess.TimeoutExpired as timeout:
        stdout = str(timeout.stdout or "")
        stderr = str(timeout.stderr or "")
        exit_code = -1
    verification = verify_task(task, workspace, stdout)
    success = bool(verification.get("passed"))
    return {
        "id": task["id"],
        "category": task["category"],
        "source": task["source"],
        "provenance": task["provenance"],
        "prompt": task["prompt"],
        "success": success,
        "exit_code": exit_code,
        "elapsed_s": round(time.time() - started, 2),
        "verification": verification,
        "trust": trust_notes,
        "stdout": stdout[-8000:],
        "stderr": stderr[-2000:],
    }


def flatten_numbers(value: Any, out: list[float]) -> None:
    if isinstance(value, bool):
        return
    if isinstance(value, (int, float)):
        out.append(float(value))
        return
    if isinstance(value, str):
        for token in re.findall(r"-?\d+(?:\.\d+)?", value):
            try:
                out.append(float(token))
            except ValueError:
                pass
        return
    if isinstance(value, dict):
        for item in value.values():
            flatten_numbers(item, out)
        return
    if isinstance(value, list):
        for item in value:
            flatten_numbers(item, out)


def extract_fenced_answer(stdout: str) -> str:
    said_lines: list[str] = []
    for line in stdout.splitlines():
        if line.startswith("said     "):
            said_lines.append(line[len("said     ") :])
    combined = "\n".join(said_lines)
    for text in (combined, stdout):
        match = re.search(r"```answer\s*\n(.*?)```", text, re.DOTALL)
        if match:
            return match.group(1)
    return ""


def parse_pairs(text: str) -> set[tuple[str, str]]:
    pairs: set[tuple[str, str]] = set()
    for line in text.splitlines():
        line = line.strip()
        if not line or "|" not in line:
            continue
        parts = [part.strip().strip("`") for part in line.split("|")]
        if len(parts) < 2:
            continue
        name, path = parts[0], parts[1]
        if name and path:
            pairs.add((name, path))
    return pairs


def verify_answer_block(task: dict[str, Any], stdout: str) -> dict[str, Any]:
    expected = {(str(name), str(path)) for name, path in task["expected"]["items"]}
    answer = extract_fenced_answer(stdout)
    raw_pairs = parse_pairs(answer)
    matched = raw_pairs & expected
    extra = len(raw_pairs - expected)
    precision = len(matched) / (len(matched) + extra) if (len(matched) + extra) else 0.0
    recall = len(matched) / len(expected) if expected else 0.0
    f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
    passed = bool(answer) and f1 >= float(task["expected"].get("min_f1", 1.0))
    return {
        "passed": passed,
        "answer": answer[-2000:],
        "f1": round(f1, 4),
        "expected": sorted(expected),
        "predicted": sorted(raw_pairs),
    }


def verify_mcp_report(task: dict[str, Any], workspace: pathlib.Path) -> dict[str, Any]:
    checks: dict[str, Any] = {}
    report_path = workspace / "report.json"
    checks["report_exists"] = report_path.is_file()
    values: list[float] = []
    report_error = ""
    if report_path.is_file():
        try:
            report = json.loads(report_path.read_text(encoding="utf-8"))
            flatten_numbers(report, values)
        except Exception as error:  # noqa: BLE001
            report_error = f"{type(error).__name__}: {error}"
    checks["report_error"] = report_error
    missing_values: list[str] = []
    for key, expected in task["expected"].items():
        if not any(abs(value - float(expected)) < 1e-6 for value in values):
            missing_values.append(f"{key}={expected}")
    checks["missing_values"] = missing_values
    called_tools: list[str] = []
    for log_path in (
        workspace / ".replen" / "mcp" / "math_calls.jsonl",
        workspace / "math_mcp_calls.jsonl",
    ):
        if not log_path.is_file():
            continue
        for line in log_path.read_text(encoding="utf-8").splitlines():
            try:
                item = json.loads(line)
            except json.JSONDecodeError:
                item = None
            if isinstance(item, dict) and "tool" in item:
                called_tools.append(str(item["tool"]))
    required = list(task.get("required_tools", []))
    missing_tools = [tool for tool in required if tool not in called_tools]
    checks["called_tools"] = sorted(set(called_tools))
    checks["missing_tools"] = missing_tools
    passed = (
        bool(checks["report_exists"])
        and not report_error
        and not missing_values
        and not missing_tools
    )
    return {"passed": passed, **checks}


def virtual_repo_checksum(repo: pathlib.Path) -> str:
    lines: list[str] = []
    for path in repo.rglob("*"):
        if not path.is_file():
            continue
        rel = path.relative_to(repo).as_posix()
        if any(part.startswith(".") for part in pathlib.PurePosixPath(rel).parts):
            continue
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        lines.append(f"{digest}  /app/repo/{rel}")
    lines.sort()
    payload = "\n".join(lines) + ("\n" if lines else "")
    return hashlib.sha256(payload.encode("utf-8")).hexdigest()


def run_upstream_tests(task: dict[str, Any], workspace: pathlib.Path) -> dict[str, str]:
    results: dict[str, str] = {}
    verify_dir = WORK_ROOT / "verify"
    verify_dir.mkdir(parents=True, exist_ok=True)
    for entry in task.get("tests", []):
        if entry["path"].endswith("tests/test.py"):
            (workspace / "test.py").write_text(entry["content"], encoding="utf-8")
    skip = (
        ["test_repository_contents_checksum"]
        if task["id"] == "tb2-git-leak-recovery"
        else []
    )
    for entry in task.get("tests", []):
        if not entry["path"].endswith("test_outputs.py"):
            continue
        adapted = entry["content"].replace("/app", str(workspace))
        test_path = verify_dir / f"{task['id']}_test_outputs.py"
        test_path.write_text(adapted, encoding="utf-8")
        completed = subprocess.run(
            [sys.executable, "-c", UPSTREAM_RUNNER, str(test_path), *skip],
            cwd=workspace,
            env=base_env(),
            capture_output=True,
            text=True,
            timeout=180,
            check=False,
        )
        try:
            parsed = json.loads(completed.stdout.strip().splitlines()[-1])
        except Exception:  # noqa: BLE001
            parsed = {
                "runner": (
                    f"FAIL exit={completed.returncode} "
                    f"{completed.stdout[-1000:]} {completed.stderr[-1000:]}"
                )
            }
        results.update(parsed)
    if task["id"] == "tb2-git-leak-recovery":
        expected = "2c3d6389133b6f9fffae5d3428ec1250c3b1cab5573c716d580dc1d4fa2f4adb"
        actual = virtual_repo_checksum(workspace / "repo")
        results["test_repository_contents_checksum"] = (
            "PASS" if actual == expected else f"FAIL expected {expected} got {actual}"
        )
    return results


def verify_task(
    task: dict[str, Any], workspace: pathlib.Path, stdout: str
) -> dict[str, Any]:
    kind = task["verifier"]["kind"]
    if kind == "terminal-bench":
        tests = run_upstream_tests(task, workspace)
        passed = bool(tests) and all(value == "PASS" for value in tests.values())
        return {"passed": passed, "upstream_tests": tests}
    if kind == "mcp-report":
        return verify_mcp_report(task, workspace)
    if kind == "answer-block":
        return verify_answer_block(task, stdout)
    raise ValueError(f"unknown verifier kind {kind}")


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def http_json(
    url: str,
    payload: dict[str, Any] | None = None,
    timeout: float = 180.0,
) -> tuple[int, Any]:
    if payload is None:
        request = urllib.request.Request(url, method="GET")
    else:
        request = urllib.request.Request(
            url,
            data=json.dumps(payload).encode("utf-8"),
            headers={"Content-Type": "application/json", "X-Replen-UI": "1"},
            method="POST",
        )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return response.status, json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        body = error.read().decode("utf-8", "replace")
        try:
            return error.code, json.loads(body)
        except json.JSONDecodeError:
            return error.code, body


def prepare_plugin_workspace(base_url: str) -> tuple[pathlib.Path, list[str]]:
    workspace = TASKS_ROOT / "plugin-runtime"
    reset_workspace(workspace)
    write_provider_config(workspace, base_url, "plugin-live")
    allow_rules = [
        "model.call:*",
        f"net.http:{base_url}",
        f"net.http:{base_url}/v1",
        *ALLOW_RULES,
    ]
    rendered = ",\n".join(f'  "{rule}"' for rule in dict.fromkeys(allow_rules))
    (workspace / ".replen" / "permissions.toml").write_text(
        f'[permissions]\nmode = "allow"\nallow = [\n{rendered}\n]\n',
        encoding="utf-8",
    )
    plugins_root = workspace / ".replen" / "plugins"
    plugins_root.mkdir(parents=True, exist_ok=True)
    go_bin = shutil.which("go")
    if go_bin is None:
        raise RuntimeError("go toolchain is required to build plugins")
    for name in PLUGIN_NAMES:
        source = ROOT.parent / f"replen-plugin-{name}"
        manifest = tomllib.loads((source / "plugin.toml").read_text(encoding="utf-8"))
        entry = str(manifest["entry"])
        target = plugins_root / name
        target.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source / "plugin.toml", target / "plugin.toml")
        completed = subprocess.run(
            [go_bin, "build", "-o", str(target / entry), "."],
            cwd=source,
            env=os.environ.copy(),
            capture_output=True,
            text=True,
            timeout=180,
            check=False,
        )
        if completed.returncode != 0:
            raise RuntimeError(f"go build {name} failed: {completed.stderr}")
    artifacts = [
        "provider:opencode@.replen/workspace.toml",
        "route:routing@.replen/workspace.toml",
        *[f"plugin:{name}@.replen/plugins/{name}/plugin.toml" for name in PLUGIN_NAMES],
    ]
    return workspace, accept_trust(workspace, artifacts)


def run_plugin_task(base_url: str, label: str) -> dict[str, Any]:
    started = time.time()
    workspace, trust_notes = prepare_plugin_workspace(base_url)
    port = free_port()
    sock_path = WORK_ROOT / f"plugin-{os.getpid()}.sock"
    if sock_path.exists():
        sock_path.unlink()
    log_path = WORK_ROOT / "plugin-daemon.log"
    log_handle = log_path.open("w", encoding="utf-8")
    daemon = subprocess.Popen(
        [
            str(DAEMON_BIN),
            "serve",
            "--root",
            str(workspace),
            "--socket",
            str(sock_path),
            "--web-port",
            str(port),
            "--headless",
        ],
        env=base_env(),
        stdout=log_handle,
        stderr=log_handle,
    )
    base = f"http://127.0.0.1:{port}"
    checks: dict[str, Any] = {}
    transcript: Any = []
    model_output = ""
    error_text = ""
    try:
        health: Any = None
        for _ in range(200):
            try:
                status, health = http_json(base + "/api/health", timeout=2)
                if status == 200:
                    break
            except Exception:  # noqa: BLE001
                time.sleep(0.1)
        checks["health"] = bool(health)
        status, created = http_json(
            base + "/api/action", {"type": "new_session", "title": "plugin live"}
        )
        session_id = ""
        if isinstance(created, dict):
            session_id = str((created.get("session") or {}).get("id") or "")
        checks["new_session"] = status == 200 and bool(session_id)
        prompt = (
            "Use replen.fs.write(path='plugin_task.txt', content='PLUGIN_TASK_OK') "
            "and then call ai.operator.stop(reason='plugin task complete') in a final cell. "
            "Never call print or show."
        )
        status, _ = http_json(
            base + "/api/action",
            {"type": "submit", "text": prompt},
        )
        checks["submit"] = status == 200
        final: dict[str, Any] = {}
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            _, final = http_json(base + "/api/state", timeout=10)
            if str(final.get("status")) not in ("streaming", "running"):
                break
            time.sleep(0.5)
        checks["session_finished"] = bool(final) and str(final.get("status")) not in (
            "streaming",
            "running",
        )
        target_file = workspace / "plugin_task.txt"
        model_output = (
            target_file.read_text(encoding="utf-8") if target_file.is_file() else ""
        )
        transcript = final.get("transcript") or []
        error_text = json.dumps(final.get("error")) if final.get("error") else ""
        checks["model_file"] = model_output == "PLUGIN_TASK_OK"
        checks["model_completed"] = not final.get("error") and any(
            block.get("type") == "cell" and block.get("state") == "ok"
            for block in transcript
        )
        controls = final.get("plugin_control") or {}
        commands = final.get("plugin_commands") or []
        checks["plugin_control_loaded"] = isinstance(controls, dict) and bool(controls)
        checks["ui_panels_command_listed"] = any(
            item.get("id") == "replen-ui.status" for item in commands
        )

        status, status_result = http_json(
            base + "/api/action",
            {"type": "plugin_command", "id": "replen-ui.status"},
        )
        effects = (
            status_result.get("plugin_effects", [])
            if isinstance(status_result, dict)
            else []
        )
        checks["plugin_command_status"] = (
            status == 200
            and isinstance(status_result, dict)
            and (status_result.get("plugin_command") or {}).get("plugin") == "replen-ui"
            and any(
                effect.get("type") == "notify"
                and "replen-ui plugin active" in str(effect.get("text", ""))
                for effect in effects
            )
        )

        status, theme_result = http_json(
            base + "/api/action",
            {"type": "plugin_action", "id": "replen-ui.cycle-theme"},
        )
        theme_effects = (
            theme_result.get("plugin_effects", [])
            if isinstance(theme_result, dict)
            else []
        )
        checks["plugin_action_theme"] = status == 200 and any(
            effect.get("type") == "apply_theme" and bool(effect.get("theme"))
            for effect in theme_effects
        )

        status, todo_result = http_json(
            base + "/api/action",
            {"type": "plugin_action", "id": "replen-todo.open"},
        )
        todo_effects = (
            todo_result.get("plugin_effects", [])
            if isinstance(todo_result, dict)
            else []
        )
        checks["plugin_action_todo"] = status == 200 and any(
            effect.get("type") == "open_pane" and effect.get("pane") == "todo"
            for effect in todo_effects
        )

        status, goal_set = http_json(
            base + "/api/action",
            {
                "type": "plugin_action",
                "id": "replen-goal.command",
                "context": {"args": "set --tokens 500 --turns 4 plugin goal live task"},
            },
        )
        goal_doc = goal_set.get("goal", {}) if isinstance(goal_set, dict) else {}
        checks["plugin_action_goal_set"] = (
            status == 200
            and goal_doc.get("objective") == "plugin goal live task"
            and goal_doc.get("status") == "active"
            and goal_doc.get("token_budget") == 500
            and goal_doc.get("turn_budget") == 4
        )
        status, goal_done = http_json(
            base + "/api/action",
            {
                "type": "plugin_action",
                "id": "replen-goal.command",
                "context": {"args": "complete plugin goal done"},
            },
        )
        done_doc = goal_done.get("goal", {}) if isinstance(goal_done, dict) else {}
        goal_controls = (
            goal_done.get("plugin_control", {}) if isinstance(goal_done, dict) else {}
        )
        checks["plugin_action_goal_complete"] = (
            status == 200
            and done_doc.get("status") == "complete"
            and done_doc.get("evidence") == "plugin goal done"
            and isinstance(goal_controls, dict)
            and bool(goal_controls.get("sidebar"))
        )
        status, state_after = http_json(base + "/api/state", timeout=10)
        checks["state_plugin_controls_after"] = (
            status == 200
            and isinstance((state_after or {}).get("plugin_control"), dict)
            and bool(state_after.get("plugin_commands"))
        )
    except Exception as error:  # noqa: BLE001
        error_text = f"{type(error).__name__}: {error}"
        checks["exception"] = error_text
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=5)
        except subprocess.TimeoutExpired:
            daemon.kill()
        log_handle.close()
        if sock_path.exists():
            try:
                sock_path.unlink()
            except OSError:
                pass
        log_tail = log_path.read_text(encoding="utf-8", errors="replace")[-2000:]
    success = bool(checks) and all(
        bool(value) for key, value in checks.items() if key != "exception"
    )
    return {
        "id": "plugin-runtime-live",
        "category": "plugin",
        "source": "Replen Go plugin runtime (goal/todo/ui-panels) with real provider session",
        "provenance": {
            "plugins": [
                f"https://github.com/replen-harness/replen-plugin-{name}"
                for name in PLUGIN_NAMES
            ],
            "runtime": "replend serve + replen-web /api/action",
            "provider": PROVIDER,
            "model": MODEL,
        },
        "prompt": "Use replen.fs.write(path='plugin_task.txt', content='PLUGIN_TASK_OK') ...",
        "success": success,
        "exit_code": 0 if success else 1,
        "elapsed_s": round(time.time() - started, 2),
        "verification": {"plugin_checks": checks, "error": error_text},
        "trust": trust_notes,
        "stdout": json.dumps(
            {
                "model_file": model_output,
                "transcript_tail": transcript[-4:]
                if isinstance(transcript, list)
                else transcript,
                "daemon_log": log_tail,
            },
            indent=2,
        )[-8000:],
        "stderr": error_text[-2000:],
    }


def render_markdown(report: dict[str, Any]) -> str:
    rows = report["tasks"]
    passed = int(report["passed"])
    total = int(report["total"])
    lines = [
        f"# Live online + plugin suite - {report['label']}",
        "",
        (
            f"Model: {report['model']}, provider: {report['provider']}, live OpenCode "
            "credential; all tasks solved with Python-only cells (no bash)."
        ),
        "",
        f"Overall success: **{passed}/{total} ({report['success_rate']:.1f}%)**",
        "",
        (
            "Result is the upstream verifier/MCP/plugin verdict; `exit` is the harness "
            "process exit code (a recovered failed cell can exit 1 while the task passes)."
        ),
        "",
        "| task | category | source | result | exit | seconds |",
        "| --- | --- | --- | --- | ---: | ---: |",
    ]
    for row in rows:
        lines.append(
            f"| {row['id']} | {row['category']} | {row['source']} | "
            f"{'PASS' if row['success'] else 'FAIL'} | {row['exit_code']} | "
            f"{row['elapsed_s']} |"
        )
    lines.extend(["", "## Coverage", ""])
    lines.append(json.dumps(report["coverage"], indent=2, sort_keys=True))
    lines.extend(["", "## Task details", ""])
    for row in rows:
        lines.append(f"### {row['id']} ({'PASS' if row['success'] else 'FAIL'})")
        lines.append("")
        lines.append(f"- source: {row['source']}")
        lines.append(f"- category: {row['category']}")
        lines.append(f"- provenance: `{json.dumps(row['provenance'], sort_keys=True)}`")
        lines.append(
            f"- verification: `{json.dumps(row['verification'], sort_keys=True)[:4000]}`"
        )
        lines.append("")
        lines.append("```text")
        lines.append(str(row.get("stdout", "")).strip()[-4000:])
        lines.append("```")
        if row.get("stderr"):
            lines.extend(
                ["stderr:", "```text", str(row["stderr"]).strip()[-2000:], "```"]
            )
        lines.append("")
    return "\n".join(lines) + "\n"


def main() -> int:
    label = "capability-live-2"
    if "--label" in sys.argv:
        label = sys.argv[sys.argv.index("--label") + 1]
    only: set[str] | None = None
    if "--tasks" in sys.argv:
        raw = sys.argv[sys.argv.index("--tasks") + 1]
        only = {item.strip() for item in raw.split(",") if item.strip()}
    report_dir = ROOT / "bench" / "reports"
    if "--report-dir" in sys.argv:
        report_dir = pathlib.Path(sys.argv[sys.argv.index("--report-dir") + 1])

    WORK_ROOT.mkdir(parents=True, exist_ok=True)
    if TASKS_ROOT.exists():
        shutil.rmtree(TASKS_ROOT)
    TASKS_ROOT.mkdir(parents=True)
    verify_root = WORK_ROOT / "verify"
    if verify_root.exists():
        shutil.rmtree(verify_root)
    if HOME.exists():
        shutil.rmtree(HOME)
    HOME.mkdir(parents=True)

    sys.path.insert(0, str(HARNESS))
    from opencode_proxy import OpenCodeProxy

    document = tasks_document()
    tasks = document["tasks"]
    if only is not None:
        tasks = [task for task in tasks if task["id"] in only]
    proxy = OpenCodeProxy()
    proxy.start()
    rows: list[dict[str, Any]] = []
    try:
        for task in tasks:
            print(f"RUN {task['id']} ({task['source']})", flush=True)
            try:
                row = run_headless_task(task, proxy.base_url, label)
            except Exception as error:  # noqa: BLE001
                row = {
                    "id": task["id"],
                    "category": task["category"],
                    "source": task["source"],
                    "provenance": task["provenance"],
                    "prompt": task["prompt"],
                    "success": False,
                    "exit_code": -1,
                    "elapsed_s": 0.0,
                    "verification": {
                        "passed": False,
                        "error": f"{type(error).__name__}: {error}",
                    },
                    "trust": [],
                    "stdout": "",
                    "stderr": f"{type(error).__name__}: {error}",
                }
            print(
                f"  {'PASS' if row['success'] else 'FAIL'} ({row['elapsed_s']}s)",
                flush=True,
            )
            rows.append(row)
        if only is None or "plugin-runtime-live" in only:
            print(
                "RUN plugin-runtime-live (Replen Go plugins + real provider)",
                flush=True,
            )
            try:
                plugin_row = run_plugin_task(proxy.base_url, label)
            except Exception as error:  # noqa: BLE001
                plugin_row = {
                    "id": "plugin-runtime-live",
                    "category": "plugin",
                    "source": "Replen Go plugin runtime",
                    "provenance": {
                        "plugins": [
                            f"https://github.com/replen-harness/replen-plugin-{name}"
                            for name in PLUGIN_NAMES
                        ]
                    },
                    "prompt": "Replen Go plugin runtime with a real provider session",
                    "success": False,
                    "exit_code": -1,
                    "elapsed_s": 0.0,
                    "verification": {
                        "plugin_checks": {"error": f"{type(error).__name__}: {error}"}
                    },
                    "trust": [],
                    "stdout": "",
                    "stderr": f"{type(error).__name__}: {error}",
                }
            print(
                f"  {'PASS' if plugin_row['success'] else 'FAIL'} ({plugin_row['elapsed_s']}s)",
                flush=True,
            )
            rows.append(plugin_row)
    finally:
        proxy.stop()

    passed = sum(1 for row in rows if row["success"])
    category_counts: dict[str, int] = {}
    source_counts: dict[str, int] = {}
    for row in rows:
        category_counts[row["category"]] = category_counts.get(row["category"], 0) + 1
        source_counts[row["source"]] = source_counts.get(row["source"], 0) + 1
    report = {
        "label": label,
        "model": MODEL,
        "provider": PROVIDER,
        "tasks": rows,
        "passed": passed,
        "total": len(rows),
        "success_rate": round(100.0 * passed / len(rows), 1) if rows else 0.0,
        "coverage": {
            "categories": category_counts,
            "sources": source_counts,
            "online_sources": document["sources"],
            "online_tasks": sum(1 for row in rows if row["category"] != "plugin"),
            "plugin_tasks": sum(1 for row in rows if row["category"] == "plugin"),
            "plugin_checks": "goal, todo and ui-panels Go plugins loaded and exercised "
            "through daemon /api/action after a real-provider session",
            "shell": "disallowed; Python cells only, direct argv processes allowed",
        },
    }
    report_dir.mkdir(parents=True, exist_ok=True)
    json_path = report_dir / f"{label}.json"
    md_path = report_dir / f"{label}.md"
    json_path.write_text(
        json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    md_path.write_text(render_markdown(report), encoding="utf-8")
    print(
        json.dumps(
            {
                "passed": passed,
                "total": len(rows),
                "success_rate": report["success_rate"],
                "report": str(json_path),
            }
        ),
        flush=True,
    )
    return 0 if rows and passed == len(rows) else 1


if __name__ == "__main__":
    raise SystemExit(main())
