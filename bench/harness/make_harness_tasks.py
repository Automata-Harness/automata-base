#!/usr/bin/env python3
"""Build the harness-level Linux 6.12 knowledge benchmark task suite.

Sources are pinned online benchmarks:
- KBench retrieval and bugfix tasks (MIT, commit KBENCH_REF)
- LinuxFLBench fault-localization dataset (commit LINUXFL_REF)
- call-chain tasks from the earlier kernel suite (derived from Linux 6.12)
"""

from __future__ import annotations

import ast
import json
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
KBENCH = "ajksunkang-aios/KBench"
KBENCH_REF = "f89579adcb983a4554649cd4b5ed7974683aad14"
LINUXFL = "FudanSELab/LinuxFLBench"
LINUXFL_REF = "de65c3958f264137835eb23cacf3591fb89fc09b"
RAW = "https://raw.githubusercontent.com"
OUT = Path(__file__).resolve().with_name("tasks_harness.json")
WORKSPACE = Path("/tmp/opencode/linux-kernel-bench")

ANSWER_SET = (
    "When finished, end with a fenced block exactly like:\n"
    "```answer\n"
    "<symbol>|<repo/relative/path>\n"
    "```\n"
    "Use one line per item, real symbol names, and repo-relative paths."
)
ANSWER_CHAIN = (
    "When finished, end with a fenced block exactly like:\n"
    "```answer\n"
    "<function>|<repo/relative/path>|<definition_start_line>\n"
    "```\n"
    "Use one line per function in the order requested; the line is the 1-based line where the definition signature starts."
)


def fetch(url: str) -> str:
    with urllib.request.urlopen(url, timeout=30) as response:
        return response.read().decode("utf-8")


def kbench_retrieval(sub: str, name: str) -> dict:
    url = f"{RAW}/{KBENCH}/{KBENCH_REF}/tasks/retrieval/{sub}/{name}"
    return json.loads(fetch(url))


def set_task(
    task_id: str,
    category: str,
    prompt: str,
    items: list[list[str]],
    source: str,
    provenance: dict,
    format_hint: str = ANSWER_SET,
    min_f1: float = 0.99,
) -> dict:
    return {
        "id": task_id,
        "category": category,
        "source": source,
        "provenance": provenance,
        "prompt": prompt + "\n\n" + format_hint,
        "expected": {"type": "set", "items": items, "min_f1": min_f1},
    }


def build_retrieval() -> list[dict]:
    tasks = []
    specs = [
        ("kb-symbol-vfs-read", "symbol_def", "vfs_read.json"),
        ("kb-callers-vfs-read", "callers", "vfs_read.json"),
        ("kb-struct-file-operations", "struct_def", "file_operations.json"),
        ("kb-callers-ext4-read-iter", "callers", "ext4_file_read_iter.json"),
    ]
    for task_id, sub, filename in specs:
        raw = kbench_retrieval(sub, filename)
        expected = [list(item) for item in raw["ground_truth"]["expected"]]
        if task_id == "kb-callers-vfs-read":
            # Linux 6.12 adds read_code in fs/exec.c as a direct caller; KBench's
            # newer snapshot predates/differs from this tree. Ground truth is
            # verified against the actual 6.12 source.
            expected.append(["read_code", "fs/exec.c"])
        tasks.append(
            set_task(
                task_id,
                "retrieval",
                raw["prompt"],
                expected,
                "KBench",
                {
                    "url": f"https://github.com/{KBENCH}/blob/{KBENCH_REF}/tasks/retrieval/{sub}/{filename}",
                    "kbench_id": raw["id"],
                },
            )
        )
    comprehension_prompt = (
        "Trace how Linux 6.12 dispatches a file read from the VFS into the ext4 filesystem. "
        "In a few sentences explain the path, and give pointers for: the VFS entry function vfs_read, "
        "the file_operations struct definition, the ext4 file_operations table variable, and the "
        "ext4 function assigned to the .read_iter field. Return all four symbols and files."
    )
    tasks.append(
        set_task(
            "explain-vfs-read-ext4",
            "comprehension",
            comprehension_prompt,
            [
                ["vfs_read", "fs/read_write.c"],
                ["file_operations", "include/linux/fs.h"],
                ["ext4_file_operations", "fs/ext4/file.c"],
                ["ext4_file_read_iter", "fs/ext4/file.c"],
            ],
            "derived from KBench retrieval facts",
            {
                "url": f"https://github.com/{KBENCH}/tree/{KBENCH_REF}/tasks/retrieval",
                "derived_from": [
                    "ksys_read",
                    "file_operations",
                    "ext4_file_operations",
                    "ext4_file_read_iter",
                ],
            },
        )
    )
    return tasks


def build_chains() -> list[dict]:
    data = json.loads(
        (ROOT / "bench" / "knowledge" / "tasks_kernel.json").read_text(encoding="utf-8")
    )
    wanted = {
        "kernel-open-chain": "chain-open",
        "kernel-socket-send": "chain-socket-send",
        "kernel-fork-exec": "chain-fork-exec",
        "kernel-sched-wakeup": "chain-sched",
    }
    tasks = []
    for raw in data["tasks"]:
        task_id = wanted.get(raw["id"])
        if not task_id:
            continue
        items = []
        names = []
        for step in raw["steps"]:
            exp = step["expected"]
            if "target_id" in exp:
                continue
            items.append(
                {
                    "name": exp["name"],
                    "path": exp["path"],
                    "line": exp["line"],
                    "line_tolerance": 2,
                }
            )
            names.append(exp["name"])
        prompt = (
            "Trace this Linux 6.12 kernel call chain and locate every function definition in order:\n"
            + " -> ".join(names)
            + "\nFor each function, report the definition (not a prototype, caller, or comment mention) "
            "with its repo-relative file and the 1-based line where its definition signature starts."
        )
        tasks.append(
            {
                "id": task_id,
                "category": "call-chain",
                "source": "Linux 6.12 kernel chain suite",
                "provenance": {
                    "derived_from": "bench/knowledge/tasks_kernel.json",
                    "kernel": "linux-6.12",
                    "chain": names,
                },
                "prompt": prompt + "\n\n" + ANSWER_CHAIN,
                "expected": {"type": "chain", "items": items},
            }
        )
    return tasks


def build_fault_localization() -> list[dict]:
    url = f"{RAW}/{LINUXFL}/{LINUXFL_REF}/dataset/LINUXFLBENCH_dataset.jsonl"
    raw = fetch(url)
    wanted = {"195869", "101521", "43286", "4249"}
    tasks = []
    for line in raw.splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        bug_id = str(row.get("id"))
        if bug_id not in wanted:
            continue
        paths = [str(p) for p in row.get("paths", []) if p]
        methods = [str(m).lstrip("*") for m in (row.get("methods", []) or []) if m]
        pairs = [[m, p] for m in methods for p in paths]
        if not pairs:
            continue
        description = str(row.get("description", ""))[:4000]
        prompt = (
            "A Linux kernel bug report is below. Work against the current Linux 6.12 source tree. "
            "Diagnose which root-cause function(s) must be changed to fix the reported problem, and return "
            "each function with its source file.\n\n"
            f"Title: {row.get('title', '')}\n"
            f"Reported kernel: {row.get('Kernel Version', '')}\n"
            f"Component: {row.get('Component', '')}\n"
            f"Description:\n{description}"
        )
        tasks.append(
            set_task(
                "fl-" + bug_id,
                "fault-localization",
                prompt,
                pairs,
                "LinuxFLBench",
                {
                    "url": f"https://github.com/{LINUXFL}/blob/{LINUXFL_REF}/dataset/LINUXFLBENCH_dataset.jsonl",
                    "bug_id": bug_id,
                    "kernel_version": row.get("Kernel Version", ""),
                },
                min_f1=0.8,
            )
        )
    tasks.sort(key=lambda item: item["id"])
    return tasks


def _parse_oracle_methods(raw: list[str]) -> list[tuple[str, str]]:
    out = []
    for item in raw or []:
        try:
            value = ast.literal_eval(item)
        except (ValueError, SyntaxError):
            continue
        if isinstance(value, (list, tuple)) and len(value) >= 2:
            out.append((str(value[0]), str(value[1])))
    return out


def build_bugfix() -> list[dict]:
    # Only instances whose oracle function and file both exist in Linux 6.12
    # are selected: udf_find_entry and tcf_ctinfo_search from older kernels were
    # renamed or removed by 6.12, making those instances unanswerable here.
    selected = [
        ("3674e1e163310d45ad3b0371f90b06b56af44697", "nft-tunnel-get-init"),
        ("76c0afb6e24e6dc4093c36801d0b3a61b486ec4d", "nilfs-sufile-resize"),
        ("89740d8d8416726adeba5953543037142b3b20be", "keyctl-pkey-params-parse"),
    ]
    tasks = []
    for sha, alias in selected:
        meta_url = f"{RAW}/{KBENCH}/{KBENCH_REF}/tasks/bugfix/{sha}/meta.yml"
        crash_url = f"{RAW}/{KBENCH}/{KBENCH_REF}/tasks/bugfix/{sha}/crash.txt"
        meta = fetch(meta_url)
        files = []
        raw_methods = []
        for line in meta.splitlines():
            if line.startswith("oracle_files:"):
                files = json.loads(line.split(":", 1)[1].strip())
            elif line.startswith("oracle_methods:"):
                raw_methods = json.loads(line.split(":", 1)[1].strip())
        methods = _parse_oracle_methods(raw_methods)
        crash = fetch(crash_url)
        if len(crash) > 3500:
            crash = crash[:3500] + "\n... [crash report truncated]"
        pairs = [[method, path] for method, path in methods]
        if not pairs:
            pairs = [["", path] for path in files]
        prompt = (
            "A syzkaller-style Linux kernel crash report is below. Work against the current Linux 6.12 source tree. "
            "Locate the root-cause file and function in the current tree. "
            "A short proposed fix idea is welcome, but the graded result is the root-cause function|file pair.\n\n"
            f"Crash report:\n{crash}"
        )
        prompt += "\n\nEnd with a fenced ```kbench block with one `<function>|<repo/relative/path>` line per root-cause item."
        tasks.append(
            {
                "id": "syz-" + alias,
                "category": "crash-localization",
                "source": "KBench bugfix / KGym",
                "provenance": {
                    "url": f"https://github.com/{KBENCH}/tree/{KBENCH_REF}/tasks/bugfix/{sha}",
                    "instance_id": sha,
                    "oracle_files": files,
                    "oracle_methods": raw_methods,
                },
                "prompt": prompt,
                "expected": {"type": "set", "items": pairs, "min_f1": 0.8},
            }
        )
    return tasks


def main() -> int:
    provenance = {
        "kbench": {"repo": f"https://github.com/{KBENCH}", "commit": KBENCH_REF},
        "linuxflbench": {
            "repo": f"https://github.com/{LINUXFL}",
            "commit": LINUXFL_REF,
        },
        "kernel": "linux-6.12",
        "workspace": str(WORKSPACE),
    }
    tasks = (
        build_retrieval() + build_chains() + build_fault_localization() + build_bugfix()
    )
    ids = [task["id"] for task in tasks]
    if len(ids) != len(set(ids)):
        raise SystemExit("duplicate task ids")
    payload = {"version": 1, "sources": provenance, "tasks": tasks}
    OUT.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    counts: dict[str, int] = {}
    for task in tasks:
        counts[task["category"]] = counts.get(task["category"], 0) + 1
    print(f"wrote {OUT} with {len(tasks)} tasks: {counts}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
