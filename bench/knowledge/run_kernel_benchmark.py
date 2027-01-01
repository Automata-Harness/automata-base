#!/usr/bin/env python3
"""Hard multi-step benchmark over the curated Linux kernel workspace."""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "extensions" / "repl-tools" / "knowledge"))
sys.path.insert(0, str(ROOT / "bench" / "knowledge"))
import knowledge as K  # noqa: E402
import run_benchmark as R  # noqa: E402
from prepare_kernel_workspace import DEFAULT_SOURCE, DEFAULT_WORKSPACE, prepare  # noqa: E402


def rg_grep(workspace: Path, query: list[str], max_lines: int = 50) -> dict[str, Any]:
    terms = K._tokens(" ".join(query))
    if not terms:
        return {"query": query, "lines": [], "output": "", "matched_lines": 0}
    args = ["rg", "-n", "-i", "--no-heading", "--color", "never", "-m", "4"]
    for term in terms[:10]:
        args += ["-e", term]
    args += ["."]
    try:
        proc = subprocess.run(
            args, cwd=workspace, capture_output=True, text=True, timeout=30, check=False
        )
    except (OSError, subprocess.SubprocessError):
        corpus = R.load_corpus(workspace)
        old = R.naive_grep_search(corpus, " ".join(query), max_lines=max_lines)
        return {"query": query, **old}
    parsed: list[tuple[str, int, str, int]] = []
    for raw in proc.stdout.splitlines():
        pieces = raw.split(":", 2)
        if len(pieces) < 3:
            continue
        path = pieces[0].lstrip("./")
        try:
            line_no = int(pieces[1])
        except ValueError:
            continue
        text = pieces[2]
        lowered = text.lower()
        distinct = sum(1 for term in terms if term in lowered)
        parsed.append((path, line_no, text[:240], distinct))
    parsed.sort(key=lambda item: (-item[3], item[0], item[1]))
    shown = parsed[:max_lines]
    rendered = "\n".join(
        f"{path}:{line}:{text}" for path, line, text, _distinct in shown
    )
    return {
        "query": query,
        "matched_lines": len(parsed),
        "lines": [list(item[:3]) for item in shown],
        "output": rendered,
    }


def expected_match(
    step: dict[str, Any], path: str, text: str, read_start: int, read_end: int
) -> bool:
    expected = step["expected"]
    if "target_id" in expected:
        return False
    if path != expected.get("path"):
        return False
    line = int(expected.get("line", 0))
    return read_start <= line <= read_end


def run_step(
    arm: str,
    workspace: Path,
    db_path: Path,
    step: dict[str, Any],
    max_reads: int,
) -> dict[str, Any]:
    expected = step["expected"]
    selected = None
    calls = 0
    tokens = 0
    success = False
    if arm == "knowledge":
        out = K.search(step["query"], limit=5, budget_tokens=3000)
        tokens += R.toks(out)
        calls += 1
        results = out.get("results", [])
        if "target_id" in expected:
            success = any(
                r.get("target", {}).get("id") == expected["target_id"] for r in results
            )
            selected = results[0]["target"]["id"] if results else None
            return {
                "success": success,
                "tokens": tokens,
                "calls": calls,
                "selected": selected,
            }
        for result in results[:max_reads]:
            target = result["target"]
            path = str(target["path"])
            start, end = int(target["range"][0]), int(target["range"][1])
            text = R.read_lines(workspace, path, start, end)
            tokens += R.toks(text)
            calls += 1
            selected = f"{path}:{start}-{end}"
            if expected_match(step, path, text, start, end):
                success = True
                break
        return {
            "success": success,
            "tokens": tokens,
            "calls": calls,
            "selected": selected,
        }
    if arm == "naive_db":
        out = R.naive_db_search(db_path, step["query"], limit=5)
        tokens += R.toks(out)
        calls += 1
        results = out.get("results", [])
        if "target_id" in expected:
            for result in results[:max_reads]:
                path = str(result["path"])
                line = int(result["line"])
                text = R.read_lines(workspace, path, line - 40, line + 40)
                tokens += R.toks(text)
                calls += 1
            return {
                "success": False,
                "tokens": tokens,
                "calls": calls,
                "selected": None,
            }
        for result in results[:max_reads]:
            path = str(result["path"])
            line = int(result["line"])
            start, end = line - 40, line + 40
            text = R.read_lines(workspace, path, start, end)
            tokens += R.toks(text)
            calls += 1
            selected = f"{path}:{start}-{end}"
            if expected_match(step, path, text, start, end):
                success = True
                break
        return {
            "success": success,
            "tokens": tokens,
            "calls": calls,
            "selected": selected,
        }
    if arm == "naive_grep":
        out = rg_grep(workspace, step["query"])
        tokens += R.toks(out.get("output", ""))
        calls += 1
        lines = out.get("lines", [])
        if "target_id" in expected:
            seen: set[str] = set()
            for path, line, _text in lines:
                if str(path) in seen:
                    continue
                seen.add(str(path))
                text = R.read_lines(
                    workspace, str(path), int(line) - 40, int(line) + 40
                )
                tokens += R.toks(text)
                calls += 1
                if len(seen) >= max_reads:
                    break
            return {
                "success": False,
                "tokens": tokens,
                "calls": calls,
                "selected": None,
            }
        seen = set()
        for path, line, _text in lines:
            if str(path) in seen:
                continue
            seen.add(str(path))
            start, end = int(line) - 40, int(line) + 40
            text = R.read_lines(workspace, str(path), start, end)
            tokens += R.toks(text)
            calls += 1
            selected = f"{path}:{line}"
            if expected_match(step, str(path), text, start, end):
                success = True
                break
            if len(seen) >= max_reads:
                break
        return {
            "success": success,
            "tokens": tokens,
            "calls": calls,
            "selected": selected,
        }
    raise ValueError(f"unknown arm {arm}")


def run_task(
    arm: str, workspace: Path, db_path: Path, task: dict[str, Any]
) -> dict[str, Any]:
    total_tokens = 0
    total_calls = 0
    steps: list[dict[str, Any]] = []
    max_reads = int(task.get("max_reads_per_step", 3))
    for step in task["steps"]:
        result = run_step(arm, workspace, db_path, step, max_reads)
        total_tokens += int(result["tokens"])
        total_calls += int(result["calls"])
        steps.append(result)
    budget_exceeded = total_calls > int(task.get("max_calls", 24))
    success = all(step["success"] for step in steps) and not budget_exceeded
    return {
        "tokens": total_tokens,
        "calls": total_calls,
        "steps": steps,
        "step_successes": sum(1 for step in steps if step["success"]),
        "step_count": len(steps),
        "success": success,
        "budget_exceeded": budget_exceeded,
    }


def aggregate(rows: list[dict[str, Any]], arms: list[str]) -> dict[str, Any]:
    out: dict[str, Any] = {"arms": {}}
    for arm in arms:
        arm_rows = [row for row in rows if row["arm"] == arm]
        successes = [row for row in arm_rows if row["success"]]
        total_steps = sum(row["step_count"] for row in arm_rows)
        step_successes = sum(row["step_successes"] for row in arm_rows)
        tokens = sum(row["tokens"] for row in arm_rows)
        calls = sum(row["calls"] for row in arm_rows)
        success_tokens = sum(row["tokens"] for row in successes)
        success_calls = sum(row["calls"] for row in successes)
        out["arms"][arm] = {
            "tasks": len(arm_rows),
            "successes": len(successes),
            "success_rate": round(len(successes) / len(arm_rows), 4)
            if arm_rows
            else 0.0,
            "step_successes": step_successes,
            "step_total": total_steps,
            "step_success_rate": round(step_successes / total_steps, 4)
            if total_steps
            else 0.0,
            "total_tokens": tokens,
            "mean_tokens": round(tokens / len(arm_rows), 2) if arm_rows else 0.0,
            "tokens_per_success": round(tokens / len(successes), 2)
            if successes
            else None,
            "mean_tokens_on_success": round(success_tokens / len(successes), 2)
            if successes
            else None,
            "total_calls": calls,
            "mean_calls": round(calls / len(arm_rows), 2) if arm_rows else 0.0,
            "calls_per_success": round(calls / len(successes), 2)
            if successes
            else None,
            "mean_calls_on_success": round(success_calls / len(successes), 2)
            if successes
            else None,
        }
    return out


def render_markdown(
    label: str, rows: list[dict[str, Any]], agg: dict[str, Any], stats: dict[str, Any]
) -> str:
    lines = [f"# Linux kernel hard benchmark — {label}", ""]
    lines.append(
        "Curated Linux 6.12 core-kernel workspace: " + json.dumps(stats, sort_keys=True)
    )
    lines.append("")
    lines.append(
        "Each task has 4-5 steps; every step requires reading the live definition line."
    )
    lines.append(
        "Arms process every step (up to 3 reads per step), budget 24 calls per task."
    )
    lines.append(
        "Tokens = ceil(chars/4) of all tool outputs; calls include search/grep and reads."
    )
    lines.append("")
    lines.append("## Overall")
    lines.append("")
    lines.append(
        "| arm | success | step success | mean tokens | tokens/success | mean calls | calls/success |"
    )
    lines.append("|---|---:|---:|---:|---:|---:|---:|")
    for arm, a in agg["arms"].items():
        lines.append(
            f"| {arm} | {a['successes']}/{a['tasks']} | {a['step_successes']}/{a['step_total']} "
            f"({a['step_success_rate'] * 100:.1f}%) | {a['mean_tokens']} | {a['tokens_per_success']} | "
            f"{a['mean_calls']} | {a['calls_per_success']} |"
        )
    lines.append("")
    lines.append("## Per task")
    lines.append("")
    arms = list(agg["arms"].keys())
    lines.append(
        "| task | category | steps | "
        + " | ".join(f"{arm} success/steps/tokens/calls" for arm in arms)
        + " |"
    )
    lines.append("|---|---|---|" + "---|" * len(arms))
    by_task: dict[str, dict[str, dict[str, Any]]] = {}
    categories: dict[str, str] = {}
    for row in rows:
        by_task.setdefault(row["task"], {})[row["arm"]] = row
        categories[row["task"]] = row["category"]
    for task_id in sorted(by_task):
        task_rows = by_task[task_id]
        steps = next(iter(task_rows.values()))["step_count"]
        cells = []
        for arm in arms:
            r = task_rows.get(arm)
            if r is None:
                cells.append("-")
            else:
                cells.append(
                    f"{'PASS' if r['success'] else 'FAIL'} / {r['step_successes']}/{r['step_count']} / {r['tokens']} / {r['calls']}"
                )
        lines.append(
            f"| {task_id} | {categories[task_id]} | {steps} | "
            + " | ".join(cells)
            + " |"
        )
    lines.append("")
    if "knowledge" in arms:
        for baseline in [arm for arm in arms if arm != "knowledge"]:
            k = agg["arms"]["knowledge"]
            b = agg["arms"][baseline]
            lines.append(f"## Knowledge vs {baseline}")
            lines.append("")
            lines.append(
                f"- Task success: knowledge {k['successes']}/{k['tasks']} vs {baseline} {b['successes']}/{b['tasks']}"
            )
            lines.append(
                f"- Step success: knowledge {k['step_successes']}/{k['step_total']} vs {baseline} {b['step_successes']}/{b['step_total']}"
            )
            lines.append(
                f"- Mean tokens: knowledge {k['mean_tokens']} vs {baseline} {b['mean_tokens']}"
            )
            lines.append(
                f"- Mean calls: knowledge {k['mean_calls']} vs {baseline} {b['mean_calls']}"
            )
            lines.append(
                f"- Tokens/success: knowledge {k['tokens_per_success']} vs {baseline} {b['tokens_per_success']}"
            )
            lines.append(
                f"- Calls/success: knowledge {k['calls_per_success']} vs {baseline} {b['calls_per_success']}"
            )
            lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--label", default="iteration-kernel1")
    parser.add_argument("--workspace", type=Path, default=DEFAULT_WORKSPACE)
    parser.add_argument("--source", type=Path, default=DEFAULT_SOURCE)
    parser.add_argument("--out", default="")
    parser.add_argument("--arms", default="knowledge,naive_db,naive_grep")
    parser.add_argument("--rebuild-index", action="store_true")
    parser.add_argument("--rebuild-naive", action="store_true")
    args = parser.parse_args()
    prepare(args.source, args.workspace)
    os.environ["REPLEN_WORKSPACE_ROOT"] = str(args.workspace.resolve())
    os.chdir(args.workspace)
    arms = [arm.strip() for arm in args.arms.split(",") if arm.strip()]
    if args.rebuild_index:
        db = args.workspace / ".replen" / "knowledge" / "index.sqlite"
        for suffix in ("", "-wal", "-shm"):
            p = Path(str(db) + suffix)
            if p.exists():
                p.unlink()
    t0 = time.time()
    refresh = K.refresh()
    index_seconds = round(time.time() - t0, 2)
    status = K.status()
    naive_path = args.workspace / ".replen" / "bench" / "kernel_naive.sqlite"
    t1 = time.time()
    if args.rebuild_naive or not naive_path.exists():
        corpus = R.load_corpus(args.workspace)
        naive_path = R.build_naive_db(args.workspace, corpus)
        naive_seconds = round(time.time() - t1, 2)
        file_count = len(corpus)
    else:
        naive_seconds = 0.0
        file_count = status.get("indexed_files", 0)
    tasks_data = json.loads(
        (ROOT / "bench" / "knowledge" / "tasks_kernel.json").read_text(encoding="utf-8")
    )
    tasks = tasks_data["tasks"]
    rows: list[dict[str, Any]] = []
    for task in tasks:
        for arm in arms:
            result = run_task(arm, args.workspace, naive_path, task)
            rows.append(
                {
                    "arm": arm,
                    "task": task["id"],
                    "category": task["category"],
                    "tokens": result["tokens"],
                    "calls": result["calls"],
                    "success": result["success"],
                    "step_successes": result["step_successes"],
                    "step_count": result["step_count"],
                    "budget_exceeded": result["budget_exceeded"],
                    "steps": result["steps"],
                }
            )
            print(
                f"{arm:10s} {task['id']:22s} success={result['success']} steps={result['step_successes']}/{result['step_count']} "
                f"tokens={result['tokens']} calls={result['calls']}",
                flush=True,
            )
    agg = aggregate(rows, arms)
    stats = {
        "workspace": str(args.workspace),
        "kernel": tasks_data.get("kernel"),
        "indexed_files": status.get("indexed_files"),
        "target_count": status.get("targets"),
        "index_kinds": status.get("kinds"),
        "index_seconds": index_seconds,
        "naive_build_seconds": naive_seconds,
        "naive_corpus_files": file_count,
        "refresh": refresh,
    }
    out = (
        Path(args.out)
        if args.out
        else ROOT / "bench" / "reports" / f"kernel-{args.label}.json"
    )
    out.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "label": args.label,
        "stats": stats,
        "tasks": tasks,
        "rows": rows,
        "aggregates": agg,
    }
    out.write_text(
        json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    md = out.with_suffix(".md")
    md.write_text(render_markdown(args.label, rows, agg, stats), encoding="utf-8")
    print(f"wrote {out} and {md}")
    for arm, a in agg["arms"].items():
        print(
            f"SUMMARY {arm}: success={a['successes']}/{a['tasks']} steps={a['step_successes']}/{a['step_total']} "
            f"mean_tokens={a['mean_tokens']} tokens_per_success={a['tokens_per_success']} mean_calls={a['mean_calls']} calls_per_success={a['calls_per_success']}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
