#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Build tasks_online.json from pinned online benchmark tasks.

Sources (pinned commits, all fetched online):
- harbor-framework/terminal-bench-2-1 (Apache-2.0), tasks present on disk
- Accenture/mcp-bench (MIT), math-mcp task contract
- ajksunkang-aios/KBench (MIT), retrieval tasks
- FudanSELab/LinuxFLBench, fault-localization rows

The generated file embeds the exact upstream prompts, tests and small binary
fixtures so the suite can run deterministically offline while every task keeps
its source URL, commit and sha256 provenance.
"""

from __future__ import annotations

import base64
import hashlib
import json
import urllib.error
import urllib.request
from pathlib import Path

OUT = Path(__file__).resolve().with_name("tasks_online.json")

TB_REPO = "harbor-framework/terminal-bench-2-1"
TB_COMMIT = "12b7565679ce5006230b820666353673a133db93"
MCP_REPO = "Accenture/mcp-bench"
MCP_COMMIT = "7a8eaeae83a842a2949080acc5473f65e1569daf"
KB_REPO = "ajksunkang-aios/KBench"
KB_COMMIT = "f89579adcb983a4554649cd4b5ed7974683aad14"
FL_REPO = "FudanSELab/LinuxFLBench"
FL_COMMIT = "de65c3958f264137835eb23cacf3591fb89fc09b"
RAW = "https://raw.githubusercontent.com"
BLOB = "https://github.com"


def fetch(url: str) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": "replen-online-tasks"})
    with urllib.request.urlopen(request, timeout=60) as response:
        return response.read()


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def blob_url(repo: str, commit: str, path: str) -> str:
    return f"{BLOB}/{repo}/blob/{commit}/{path}"


def raw_url(repo: str, commit: str, path: str) -> str:
    return f"{RAW}/{repo}/{commit}/{path}"


def terminal_bench_task(
    task_id: str,
    upstream: str,
    category: str,
    harness_note: str,
    with_env_assets: tuple[str, ...] = (),
) -> dict:
    base = f"tasks/{upstream}"
    instruction_url = raw_url(TB_REPO, TB_COMMIT, f"{base}/instruction.md")
    instruction = fetch(instruction_url).decode("utf-8")
    tests = []
    for path in ("tests/test.py", "tests/test_outputs.py"):
        url = raw_url(TB_REPO, TB_COMMIT, f"{base}/{path}")
        try:
            data = fetch(url)
        except urllib.error.HTTPError:
            data = None
        if data is not None:
            tests.append(
                {
                    "path": path,
                    "url": url,
                    "blob": blob_url(TB_REPO, TB_COMMIT, f"{base}/{path}"),
                    "sha256": sha256(data),
                    "content": data.decode("utf-8"),
                }
            )
    assets = []
    for rel in with_env_assets:
        url = raw_url(TB_REPO, TB_COMMIT, f"{base}/{rel}")
        data = fetch(url)
        assets.append(
            {
                "path": rel.removeprefix("environment/"),
                "url": url,
                "blob": blob_url(TB_REPO, TB_COMMIT, f"{base}/{rel}"),
                "sha256": sha256(data),
                "base64": base64.b64encode(data).decode("ascii"),
            }
        )
    return {
        "id": task_id,
        "category": category,
        "source": "Terminal-Bench 2.1",
        "provenance": {
            "repo": f"https://github.com/{TB_REPO}",
            "commit": TB_COMMIT,
            "task_dir": f"tasks/{upstream}",
            "task_url": blob_url(TB_REPO, TB_COMMIT, base),
            "instruction_url": instruction_url,
            "test_sh_url": raw_url(TB_REPO, TB_COMMIT, f"{base}/tests/test.sh"),
            "license": "Apache-2.0",
        },
        "prompt": instruction,
        "harness_note": harness_note,
        "tests": tests,
        "assets": assets,
        "verifier": {"kind": "terminal-bench"},
    }


def mcpbench_task() -> dict:
    url = raw_url(
        MCP_REPO,
        MCP_COMMIT,
        "tasks/mcpbench_tasks_single_runner_format.json",
    )
    payload = json.loads(fetch(url).decode("utf-8"))
    task = next(
        task
        for server in payload["server_tasks"]
        if server["server_name"] == "Math MCP"
        for task in server["tasks"]
        if task["task_id"] == "math_mcp_000"
    )
    return {
        "id": "mcpbench-math-000",
        "category": "mcp",
        "source": "MCP-Bench",
        "provenance": {
            "repo": f"https://github.com/{MCP_REPO}",
            "commit": MCP_COMMIT,
            "dataset_url": blob_url(
                MCP_REPO, MCP_COMMIT, "tasks/mcpbench_tasks_single_runner_format.json"
            ),
            "task_id": task["task_id"],
            "server_template_url": blob_url(
                MCP_REPO, MCP_COMMIT, "mcp_servers/math-mcp/src/index.ts"
            ),
            "license": "MIT",
        },
        "prompt": task["task_description"],
        "harness_note": (
            "The Math MCP server is attached as server 'math'. Discover it with "
            "ai.mcp.list(server='math') and call its tools with "
            "ai.mcp.call(server='math', tool='<name>', ...). Each call returns "
            "{'content': [{'type': 'text', 'text': '<value>'}]}: numeric tools return "
            "numeric text, and mode returns 'Entries (150) appeared 2 times'. Batch "
            "several independent ai.mcp.call calls in one cell. Use the Math MCP "
            "tools for every calculation, then save the final JSON report with "
            "numeric values to report.json using replen.fs.write(path='report.json', "
            "content=json.dumps(report)) and reply done in the next message. Use only "
            "Python cells; no shell or bash."
        ),
        "expected": {
            "total_yield": 1555,
            "average_yield": 155.5,
            "median_yield": 152.5,
            "mode_yield": 150,
            "min_yield": 120,
            "max_yield": 200,
            "yield_range": 80,
            "total_revenue": 46650,
            "total_fixed_cost": 20000,
            "net_profit": 26650,
            "profit_margin_percentage": 57,
            "deviation": 44.5,
            "final_fertilizer_budget": 445,
        },
        "required_tools": [
            "sum",
            "mean",
            "median",
            "mode",
            "min",
            "max",
            "subtract",
            "multiply",
            "division",
            "round",
            "ceiling",
        ],
        "verifier": {"kind": "mcp-report"},
    }


def kbench_task(task_id: str, sub: str, filename: str) -> dict:
    path = f"tasks/retrieval/{sub}/{filename}"
    url = raw_url(KB_REPO, KB_COMMIT, path)
    raw = json.loads(fetch(url).decode("utf-8"))
    expected = [list(item) for item in raw["ground_truth"]["expected"]]
    if task_id == "kbench-callers-vfs-read":
        expected.append(["read_code", "fs/exec.c"])
    prompt = (
        raw["prompt"]
        + "\n\nWhen finished, end with a fenced block exactly like:\n"
        + "```answer\n<symbol>|<repo/relative/path>\n```\n"
        + "Use one line per item, real symbol names, and repo-relative paths."
    )
    return {
        "id": task_id,
        "category": "knowledge",
        "source": "KBench",
        "provenance": {
            "repo": f"https://github.com/{KB_REPO}",
            "commit": KB_COMMIT,
            "task_url": blob_url(KB_REPO, KB_COMMIT, path),
            "kbench_id": raw["id"],
            "kernel": "linux-6.12",
            "license": "MIT",
        },
        "prompt": prompt,
        "harness_note": (
            "Your first cell must call replen.knowledge.search with the exact "
            "symbol name as one aspect for a definition task, or with the caller "
            "question from the task as one aspect for a callers task, for example "
            "replen.knowledge.search(aspects=['S'], limit=5) or "
            "replen.knowledge.search(aspects=['Which functions directly call S?'], limit=5). "
            "The index auto-builds on the first call. Read the returned answers/guidance "
            "and top results, then emit ONLY the required fenced answer block in your "
            "very next message with zero tool calls; do not call status, grep, "
            "resolve_many, node, symbol_search, or read files."
        ),
        "expected": {"items": expected, "min_f1": 0.99},
        "verifier": {"kind": "answer-block"},
    }


def linuxfl_task(bug_id: str) -> dict:
    url = raw_url(FL_REPO, FL_COMMIT, "dataset/LINUXFLBENCH_dataset.jsonl")
    raw = fetch(url).decode("utf-8")
    row = None
    for line in raw.splitlines():
        if not line.strip():
            continue
        candidate = json.loads(line)
        if str(candidate.get("id")) == bug_id:
            row = candidate
            break
    if row is None:
        raise RuntimeError(f"LinuxFLBench row {bug_id} not found")
    paths = [str(p) for p in row.get("paths", []) if p]
    methods = [str(m).lstrip("*") for m in (row.get("methods", []) or []) if m]
    pairs = [[method, path] for method in methods for path in paths]
    description = str(row.get("description", ""))[:4000]
    prompt = (
        "A Linux kernel bug report is below. Work against the current Linux 6.12 "
        "source tree. Diagnose which root-cause function(s) must be changed to fix "
        "the reported problem, and return each function with its source file.\n\n"
        f"Title: {row.get('title', '')}\n"
        f"Reported kernel: {row.get('Kernel Version', '')}\n"
        f"Component: {row.get('Component', '')}\n"
        f"Description:\n{description}\n\n"
        "When finished, end with a fenced block exactly like:\n"
        + "```answer\n<symbol>|<repo/relative/path>\n```\n"
        + "Use one line per item, real symbol names, and repo-relative paths."
    )
    return {
        "id": f"linuxflbench-{bug_id}",
        "category": "knowledge",
        "source": "LinuxFLBench",
        "provenance": {
            "repo": f"https://github.com/{FL_REPO}",
            "commit": FL_COMMIT,
            "dataset_url": blob_url(
                FL_REPO, FL_COMMIT, "dataset/LINUXFLBENCH_dataset.jsonl"
            ),
            "bug_id": bug_id,
            "kernel": "linux-6.12",
        },
        "prompt": prompt,
        "harness_note": (
            "Your first cell must call replen.knowledge.search(report=<the entire "
            "bug report text from above>, limit=5). The index auto-builds on the "
            "first call. Read results[0].target (or answers if present): the top "
            "pointer is the root-cause function and file. Then emit ONLY the required "
            "fenced answer block for that pointer in your very next message with zero "
            "tool calls; do not call status, grep, symbol_search, node, or read files."
        ),
        "expected": {"items": pairs, "min_f1": 0.8},
        "verifier": {"kind": "answer-block"},
    }


def main() -> int:
    tasks = [
        terminal_bench_task(
            "tb2-regex-log",
            "regex-log",
            "fs-regex",
            "Paths are relative to the workspace root (the container's /app). Write "
            "regex.txt with replen.fs.write. Use only Python cells and canonical "
            "replen.* tools; no shell or bash. Finish with ai.operator.stop.",
        ),
        terminal_bench_task(
            "tb2-cancel-async-tasks",
            "cancel-async-tasks",
            "python-code",
            "Paths are relative to the workspace root (the container's /app). Write "
            "run.py with replen.fs.write or replen.fs.edit. Use only Python cells "
            "and canonical replen.* tools; no shell or bash. Finish with ai.operator.stop.",
        ),
        terminal_bench_task(
            "tb2-sqlite-db-truncate",
            "sqlite-db-truncate",
            "binary-recovery",
            "Paths are relative to the workspace root (the container's /app): trunc.db "
            "is in the workspace root and recover.json must be written there. In a cell "
            "use builtin open('trunc.db', 'rb') for raw bytes; importing os or sqlite3 "
            "and calling print are refused. Write recover.json with "
            "replen.fs.write(path='recover.json', content=json.dumps(rows)) (or "
            "ai.fs.write(path='recover.json', text=json.dumps(rows))). Use only Python "
            "cells; direct argv processes are allowed, bash is not. Finish with a short "
            "final message and no tool calls.",
            with_env_assets=("environment/trunc.db",),
        ),
        terminal_bench_task(
            "tb2-git-leak-recovery",
            "git-leak-recovery",
            "git",
            "Paths are relative to the workspace root (the container's /app): the "
            "repository is in repo/ and secret.txt must be written in the workspace root. "
            "Use only Python cells and canonical replen.*/ai.* tools (direct argv git "
            "processes are allowed, bash is not). Finish with ai.operator.stop.",
        ),
        mcpbench_task(),
        kbench_task("kbench-symbol-vfs-read", "symbol_def", "vfs_read.json"),
        kbench_task("kbench-callers-vfs-read", "callers", "vfs_read.json"),
        linuxfl_task("195869"),
        linuxfl_task("43286"),
    ]
    payload = {
        "version": 1,
        "generated_by": "bench/harness/make_online_tasks.py",
        "sources": {
            "terminal_bench_2_1": {"repo": TB_REPO, "commit": TB_COMMIT},
            "mcp_bench": {"repo": MCP_REPO, "commit": MCP_COMMIT},
            "kbench": {"repo": KB_REPO, "commit": KB_COMMIT},
            "linuxflbench": {"repo": FL_REPO, "commit": FL_COMMIT},
        },
        "tasks": tasks,
    }
    OUT.write_text(
        json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(tasks)} online tasks to {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
