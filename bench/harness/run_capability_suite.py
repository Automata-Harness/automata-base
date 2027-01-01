#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Live capability suite: real LLM provider, canonical Python-only harness tools.

Runs representative online-benchmark-style tasks (Terminal-Bench 2.1, OpenMCP,
mcp-vs-cli-bench, KBench/LinuxFLBench) against the real headless harness with a
live OpenCode Go model. Every task uses only canonical `replen.*`/legacy
`ai.*` Python tools, direct-argv program execution and an MCP server; no shell
scripts are available. Every task has an explicit pass/fail row so success rates
are complete (no infrastructure row is silently dropped).
"""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import time
from collections.abc import Callable

ROOT = pathlib.Path(__file__).resolve().parents[2]
HARNESS = pathlib.Path(__file__).resolve().parent
WORKSPACE = pathlib.Path("/tmp/opencode/capability-live")
HOME = pathlib.Path("/tmp/opencode/capability-live-home")
BINARY = pathlib.Path(
    os.environ.get(
        "REPLEN_BIN",
        pathlib.Path.home() / "workspace/replen/replen-daemon/target/debug/replen",
    )
)
BASE_PYTHON = pathlib.Path(
    os.environ.get(
        "REPLEN_BASE_PYTHON_PATH",
        pathlib.Path.home() / "workspace/replen/replen-base/python",
    )
)
MODEL = "deepseek-v4.1-flash"
PROVIDER = "opencode"

MCP_SCRIPT = """import json
import sys

for line in sys.stdin:
    try:
        message = json.loads(line)
    except json.JSONDecodeError:
        continue
    if "id" not in message:
        continue
    method = message.get("method")
    params = message.get("params") or {}
    if method == "initialize":
        result = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "demo", "version": "1.0.0"},
        }
    elif method == "tools/list":
        result = {
            "tools": [
                {
                    "name": "uppercase",
                    "description": "Uppercase the given text.",
                    "annotations": {"readOnlyHint": True},
                    "inputSchema": {
                        "type": "object",
                        "properties": {"text": {"type": "string"}},
                        "required": ["text"],
                    },
                }
            ]
        }
    elif method == "tools/call":
        arguments = params.get("arguments") or {}
        text = str(arguments.get("text", "")).upper()
        result = {"content": [{"type": "text", "text": text}], "isError": False}
    else:
        result = {}
    print(
        json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}),
        flush=True,
    )
"""


def reset_workspace() -> None:
    if WORKSPACE.exists():
        shutil.rmtree(WORKSPACE)
    (WORKSPACE / ".replen").mkdir(parents=True)
    (WORKSPACE / ".replen" / "projects.toml").write_text(
        'version = "1.0"\n\n[[project]]\nid = "demo"\nname = "demo"\n'
        'root = "."\nlanguages = ["python", "rust", "markdown"]\n',
        encoding="utf-8",
    )
    (WORKSPACE / "README.md").write_text(
        "# Capability demo\nTOKEN: FS_READ_7Q2\n", encoding="utf-8"
    )
    (WORKSPACE / "note.txt").write_text("alpha old beta\n", encoding="utf-8")
    (WORKSPACE / "move_src.txt").write_text("movable payload\n", encoding="utf-8")
    (WORKSPACE / "src").mkdir()
    (WORKSPACE / "src" / "sample.py").write_text(
        "def needle_symbol(value):\n    return value + 1\n",
        encoding="utf-8",
    )
    (WORKSPACE / "mcp_demo.py").write_text(MCP_SCRIPT, encoding="utf-8")
    (WORKSPACE / ".replen" / "repl-mcp.toml").write_text(
        '[servers.demo]\ntransport = "stdio"\n'
        f'command = "/usr/bin/python3"\nargs = ["{WORKSPACE}/mcp_demo.py"]\n'
        'tools = ["uppercase"]\n',
        encoding="utf-8",
    )
    git_env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(HOME),
        "LC_ALL": "C",
        "GIT_AUTHOR_NAME": "Capability Test",
        "GIT_AUTHOR_EMAIL": "cap@example.invalid",
        "GIT_COMMITTER_NAME": "Capability Test",
        "GIT_COMMITTER_EMAIL": "cap@example.invalid",
    }
    for args in (
        ["git", "init", "-q", "-b", "main", str(WORKSPACE)],
        ["git", "-C", str(WORKSPACE), "config", "commit.gpgsign", "false"],
        ["git", "-C", str(WORKSPACE), "add", "README.md"],
        ["git", "-C", str(WORKSPACE), "commit", "-q", "-m", "initial token"],
    ):
        subprocess.run(args, check=True, env=git_env)
    (WORKSPACE / "README.md").write_text(
        "# Capability demo\nTOKEN: FS_READ_7Q2\nsecond line\n", encoding="utf-8"
    )
    subprocess.run(
        ["git", "-C", str(WORKSPACE), "add", "README.md"],
        check=True,
        env=git_env,
    )
    subprocess.run(
        ["git", "-C", str(WORKSPACE), "commit", "-q", "-m", "second token"],
        check=True,
        env=git_env,
    )
    (WORKSPACE / "README.md").write_text(
        "# Capability demo\nTOKEN: FS_READ_7Q2\nsecond line\ndirty line\n",
        encoding="utf-8",
    )


def configure(base_url: str) -> None:
    (WORKSPACE / ".replen" / "workspace.toml").write_text(
        f'''version = "1.0"

[workspace]
name = "capability-live"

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
languages = ["python", "rust", "markdown"]
vision = false
max_size = 4
''',
        encoding="utf-8",
    )


def accept_trust(base_url: str) -> list[str]:
    env = os.environ.copy()
    env.update(base_env())
    notes: list[str] = []
    artifacts = [
        "provider:opencode@.replen/workspace.toml",
        "route:routing@.replen/workspace.toml",
        "mcp:demo@.replen/repl-mcp.toml",
        "mcp-server:demo@.replen/repl-mcp.toml",
    ]
    for artifact in artifacts:
        proc = subprocess.run(
            [str(BINARY), "trust", "accept", artifact, "--root", str(WORKSPACE)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        notes.append(
            f"{artifact}: {proc.returncode} {proc.stdout.strip()} {proc.stderr.strip()}"
        )
    return notes


def base_env() -> dict[str, str]:
    env = os.environ.copy()
    env["REPLEN_HOME"] = str(HOME)
    env["REPLEN_PYTHON_PATH"] = str(BASE_PYTHON)
    env["PATH"] = (
        str(BINARY.parent)
        + os.pathsep
        + str(BASE_PYTHON.parents[0] / "target" / "debug")
        + os.pathsep
        + env.get("PATH", "")
    )
    return env


Verifier = Callable[[pathlib.Path, str], bool]


def contains(text: str) -> Verifier:
    def check(_workspace: pathlib.Path, stdout: str) -> bool:
        return text in stdout

    return check


def prepare_fs_read() -> None:
    pass


def prepare_fs_edit() -> None:
    (WORKSPACE / "note.txt").write_text("alpha old beta\n", encoding="utf-8")


def prepare_fs_write() -> None:
    target = WORKSPACE / "written.txt"
    if target.exists():
        target.unlink()


def prepare_fs_move_delete() -> None:
    (WORKSPACE / "move_src.txt").write_text("movable payload\n", encoding="utf-8")
    target = WORKSPACE / "moved.txt"
    if target.exists():
        target.unlink()


def prepare_git_inspect() -> None:
    pass


def prepare_git_commit() -> None:
    (WORKSPACE / "git_commit.txt").write_text("commit me\n", encoding="utf-8")


def prepare_knowledge_repl() -> None:
    shutil.rmtree(WORKSPACE / ".replen" / "knowledge", ignore_errors=True)


def prepare_knowledge_ai() -> None:
    graph = WORKSPACE / ".replen" / "index"
    if graph.exists():
        shutil.rmtree(graph)


def prepare_anything() -> None:
    pass


def verify_fs_edit(workspace: pathlib.Path, _stdout: str) -> bool:
    return (workspace / "note.txt").read_text(encoding="utf-8") == "alpha new beta\n"


def verify_fs_write(workspace: pathlib.Path, _stdout: str) -> bool:
    path = workspace / "written.txt"
    return path.is_file() and path.read_text(encoding="utf-8").strip() == "WRITE_OK_55"


def verify_fs_move_delete(workspace: pathlib.Path, _stdout: str) -> bool:
    moved = workspace / "moved.txt"
    return (
        moved.is_file()
        and moved.read_text(encoding="utf-8") == "movable payload\n"
        and not (workspace / "move_src.txt").exists()
    )


def verify_git_commit(workspace: pathlib.Path, _stdout: str) -> bool:
    done = subprocess.run(
        ["git", "-C", str(workspace), "log", "-1", "--pretty=%s"],
        capture_output=True,
        text=True,
        check=False,
    )
    return done.stdout.strip() == "capability live commit"


def verify_knowledge_repl(workspace: pathlib.Path, stdout: str) -> bool:
    index = workspace / ".replen" / "knowledge" / "index.sqlite"
    return index.is_file() and "src/sample.py" in stdout


def verify_knowledge_ai(workspace: pathlib.Path, stdout: str) -> bool:
    graph = workspace / ".replen" / "index" / "graph.db"
    return graph.is_file() and "needle_symbol" in stdout


def verify_todo(workspace: pathlib.Path, stdout: str) -> bool:
    return "t1" in stdout and ("done" in stdout.lower() or "complete" in stdout.lower())


TASKS: list[dict[str, object]] = [
    {
        "id": "fs-read",
        "category": "fs",
        "source": "Terminal-Bench 2.1 task idiom (file inspection)",
        "prompt": "Use replen.fs.read to read README.md and return only the text after 'TOKEN:'. Return the token as the cell's last expression.",
        "prepare": prepare_fs_read,
        "verify": contains("FS_READ_7Q2"),
    },
    {
        "id": "fs-edit",
        "category": "fs",
        "source": "Terminal-Bench 2.1 task idiom (text edit)",
        "prompt": "Use replen.fs.edit(path='note.txt', old='old', new='new') once, then return the resulting file text. Do not use shell or Python file APIs.",
        "prepare": prepare_fs_edit,
        "verify": verify_fs_edit,
    },
    {
        "id": "fs-write",
        "category": "fs",
        "source": "mcp-bench tool-use idiom (file create)",
        "prompt": "Use replen.fs.write to create written.txt with content WRITE_OK_55 (no trailing newline required). Return done when written.",
        "prepare": prepare_fs_write,
        "verify": verify_fs_write,
    },
    {
        "id": "fs-move-delete",
        "category": "fs",
        "source": "Terminal-Bench 2.1 task idiom (file move/delete)",
        "prompt": "Use replen.fs.move to move move_src.txt to moved.txt, and leave move_src.txt absent. Return moved.",
        "prepare": prepare_fs_move_delete,
        "verify": verify_fs_move_delete,
    },
    {
        "id": "git-inspect",
        "category": "git",
        "source": "mcp-vs-cli-bench repository operations",
        "prompt": "Use replen.git.repo_info(path='.'), replen.git.status(path='.'), replen.git.log(path='.'), and replen.git.diff(path='.') to inspect the repository. Return the latest commit subject and the modified path.",
        "prepare": prepare_git_inspect,
        "verify": lambda ws, out: "second token" in out and "README.md" in out,
    },
    {
        "id": "git-commit",
        "category": "git",
        "source": "mcp-vs-cli-bench repository operations",
        "prompt": "Call replen.git.stage(path='.', paths=['git_commit.txt']) then replen.git.commit(path='.', message='capability live commit') in one cell, and return the returned commit id string. Do not call show.",
        "prepare": prepare_git_commit,
        "verify": verify_git_commit,
    },
    {
        "id": "knowledge-repl-autobuild",
        "category": "knowledge",
        "source": "KBench retrieval task idiom",
        "prompt": "Use replen.knowledge.search(aspects=['needle_symbol']) to locate the symbol and return its repository-relative path. The index does not exist yet; the first call builds it.",
        "prepare": prepare_knowledge_repl,
        "verify": verify_knowledge_repl,
    },
    {
        "id": "ai-knowledge-autobuild",
        "category": "knowledge",
        "source": "LinuxFLBench fault-localization task idiom",
        "prompt": "Use ai.knowledge.symbol_search(query='needle_symbol') to find needle_symbol and return its project and key. The derived graph does not exist yet; the first call must build it.",
        "prepare": prepare_knowledge_ai,
        "verify": verify_knowledge_ai,
    },
    {
        "id": "workspace-info",
        "category": "workspace",
        "source": "KBench workspace orientation idiom",
        "prompt": "Use replen.workspace.info() and replen.workspace.resolve_path(path='src/sample.py'). Return the project id and resolved workspace-relative path.",
        "prepare": prepare_anything,
        "verify": lambda ws, out: "demo" in out and "src/sample.py" in out,
    },
    {
        "id": "todo-flow",
        "category": "todo",
        "source": "OpenMCP key-step progress idiom",
        "prompt": "Use replen.todo.add_item(title='capability todo', kind='test'), then start_item(item_id) on its id, then complete_item(item_id, judgement='done'). Return the item id and final status.",
        "prepare": prepare_anything,
        "verify": verify_todo,
    },
    {
        "id": "terminal-process",
        "category": "terminal",
        "source": "Terminal-Bench 2.1 task idiom (single process, argv only)",
        "prompt": "Use replen.terminal.start(id='proc', argv=['/bin/echo', 'PROC_OK_42']) and return its captured stdout.",
        "prepare": prepare_anything,
        "verify": contains("PROC_OK_42"),
    },
    {
        "id": "terminal-python",
        "category": "terminal",
        "source": "Terminal-Bench 2.1 task idiom (Python execution)",
        "prompt": "Use replen.terminal.run(code='21 * 2', id='main') and return its last_expression.",
        "prepare": prepare_anything,
        "verify": contains("42"),
    },
    {
        "id": "mcp-call",
        "category": "mcp",
        "source": "OpenMCP / mcp-vs-cli-bench MCP tool call",
        "prompt": "Use ai.mcp.list(server='demo') and ai.mcp.call(server='demo', tool='uppercase', text='harness') and return the tool result text.",
        "prepare": prepare_anything,
        "verify": contains("HARNESS"),
    },
]


def run_task(task: dict[str, object], base_url: str) -> dict[str, object]:
    prepare = task["prepare"]
    assert callable(prepare)
    prepare()
    env = base_env()
    command = [
        str(BINARY),
        "run",
        str(task["prompt"])
        + "\n\nNever call print or show on a dict; return the requested result as the cell's last expression.",
        "--provider",
        PROVIDER,
        "--model",
        MODEL,
        "--root",
        str(WORKSPACE),
        "--turns",
        "6",
        "--cell-timeout",
        "60000",
        "--session",
        hashlib.sha1(f"{base_url}-{task['id']}".encode()).hexdigest()[:12],
        "--allow",
        "model.call:*",
        "--allow",
        f"net.http:{base_url}",
        "--allow",
        "fs.read:**",
        "--allow",
        "fs.list:**",
        "--allow",
        "fs.write:**",
        "--allow",
        "fs.edit:**",
        "--allow",
        "fs.delete:**",
        "--allow",
        "fs.move:**",
        "--allow",
        "git.read:**",
        "--allow",
        "git.write:**",
        "--allow",
        "proc.exec:**",
        "--allow",
        "knowledge.read:**",
        "--allow",
        "knowledge.write:**",
        "--allow",
        "vault.read:**",
        "--allow",
        "mcp.call:**",
        "--allow",
        "mcp.call:demo/uppercase",
        "--allow",
        "mcp.call:demo/*",
        "--allow",
        "tool.call:**",
        "--allow",
        "plugin.call:**",
    ]
    started = time.time()
    try:
        completed = subprocess.run(
            command,
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
            check=False,
        )
        stdout, stderr, code = completed.stdout, completed.stderr, completed.returncode
    except subprocess.TimeoutExpired as timeout:
        stdout = timeout.stdout or ""
        stderr = timeout.stderr or ""
        code = -1
    verify = task["verify"]
    assert callable(verify)
    success = bool(verify(WORKSPACE, stdout)) and "stop.answer" in stdout
    return {
        "id": task["id"],
        "category": task["category"],
        "source": task["source"],
        "prompt": task["prompt"],
        "success": success,
        "exit_code": code,
        "elapsed_s": round(time.time() - started, 2),
        "stdout": stdout[-6000:],
        "stderr": stderr[-2000:],
    }


def render_markdown(report: dict[str, object]) -> str:
    rows = report["tasks"]
    assert isinstance(rows, list)
    passed = sum(1 for row in rows if row["success"])
    lines = [
        f"# Harness capability suite - {report['label']}",
        "",
        f"Model: {report['model']}, provider: {report['provider']}, "
        f"live OpenCode credential, Python-only canonical tools (no shell).",
        "",
        f"Overall success: **{passed}/{len(rows)} ({report['success_rate']:.1f}%)**",
        "",
        "| task | category | source | result | exit | seconds |",
        "| --- | --- | --- | --- | ---: | ---: |",
    ]
    for row in rows:
        lines.append(
            f"| {row['id']} | {row['category']} | {row['source']} | "
            f"{'PASS' if row['success'] else 'FAIL'} | {row['exit_code']} | {row['elapsed_s']} |"
        )
    lines.extend(["", "## Coverage", "", str(report["coverage"])])
    lines.extend(["", "## Raw outputs", ""])
    for row in rows:
        lines.extend(
            [
                f"### {row['id']} ({'PASS' if row['success'] else 'FAIL'})",
                "```text",
                str(row["stdout"]).strip(),
                "```",
            ]
        )
        if row["stderr"]:
            lines.extend(["stderr:", "```text", str(row["stderr"]).strip(), "```"])
    return "\n".join(lines) + "\n"


def main() -> int:
    label = "capability-live"
    if "--label" in sys.argv:
        label = sys.argv[sys.argv.index("--label") + 1]
    if HOME.exists():
        shutil.rmtree(HOME)
    reset_workspace()
    sys.path.insert(0, str(HARNESS))
    from opencode_proxy import OpenCodeProxy

    proxy = OpenCodeProxy()
    proxy.start()
    try:
        configure(proxy.base_url)
        trust_notes = accept_trust(proxy.base_url)
        rows = []
        for task in TASKS:
            print(f"RUN {task['id']}", flush=True)
            row = run_task(task, proxy.base_url)
            print(f"  {'PASS' if row['success'] else 'FAIL'}", flush=True)
            rows.append(row)
        passed = sum(1 for row in rows if row["success"])
        report = {
            "label": label,
            "model": MODEL,
            "provider": PROVIDER,
            "tasks": rows,
            "success_rate": round(100.0 * passed / len(rows), 1),
            "trust": trust_notes,
            "coverage": {
                "tool_surfaces": sorted({row["category"] for row in rows}),
                "mcp": "demo stdio MCP server mounted and called",
                "plugins": "Go plugin repos tested by go test (goal/todo/ui-panels)",
                "shell": "disallowed; direct argv only",
            },
        }
        reports = ROOT / "bench" / "reports"
        reports.mkdir(parents=True, exist_ok=True)
        (reports / f"{label}.json").write_text(
            json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        (reports / f"{label}.md").write_text(render_markdown(report), encoding="utf-8")
        print(
            json.dumps(
                {
                    "passed": passed,
                    "total": len(rows),
                    "success_rate": report["success_rate"],
                }
            )
        )
        return 0 if passed == len(rows) else 1
    finally:
        proxy.stop()


if __name__ == "__main__":
    raise SystemExit(main())
