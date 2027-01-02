#!/usr/bin/env python3
"""Reproducible naive-vs-knowledge benchmark for harness knowledge tasks.

Arms:
  naive_db     SQLite FTS5 over raw file windows, snippets + read-window agent
  naive_grep   grep-style line search + read-window agent
  knowledge    tools.knowledge.search pointer targets + exact-range read

Accounted per task: serialized tool-output tokens (chars/4) and tool calls.
Run from the worktree root: python3 bench/knowledge/run_benchmark.py --label iteration1
"""

from __future__ import annotations

import argparse
import json
import math
import re
import shutil
import sqlite3
import sys
import time
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "extensions" / "repl-tools" / "knowledge"))
import knowledge as K  # noqa: E402


def toks(text: Any) -> int:
    if isinstance(text, str):
        return max(1, math.ceil(len(text) / 4))
    return max(
        1,
        math.ceil(
            len(
                json.dumps(
                    text, sort_keys=True, separators=(",", ":"), ensure_ascii=False
                )
            )
            / 4
        ),
    )


def compact(value: Any) -> str:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def load_corpus(root: Path) -> dict[str, str]:
    corpus: dict[str, str] = {}
    for path in K._iter_files(root):
        text = K._file_text(path)
        if text is not None:
            corpus[path.relative_to(root).as_posix()] = text
    return corpus


def build_naive_db(root: Path, corpus: dict[str, str]) -> Path:
    db_path = root / ".replen" / "bench" / "naive.sqlite"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    if db_path.exists():
        db_path.unlink()
    conn = sqlite3.connect(db_path)
    conn.executescript(
        "CREATE VIRTUAL TABLE chunks USING fts5(path UNINDEXED, start UNINDEXED, end UNINDEXED, text, tokenize='unicode61');"
    )
    rows = []
    for path, text in corpus.items():
        lines = text.splitlines()
        for start in range(0, max(1, len(lines)), 40):
            window = lines[start : start + 40]
            if not window:
                continue
            rows.append((path, start + 1, start + len(window), "\n".join(window)))
    conn.executemany(
        "INSERT INTO chunks(path, start, end, text) VALUES (?,?,?,?)", rows
    )
    conn.commit()
    conn.close()
    return db_path


def naive_db_search(
    db_path: Path, query: str | list[str], limit: int = 5
) -> dict[str, Any]:
    query_text = " ".join(query) if isinstance(query, list) else query
    terms = K._tokens(query_text)
    if not terms:
        return {"query": query, "results": []}
    match = " OR ".join(f'"{term}"' for term in terms)
    query = query_text
    conn = sqlite3.connect(db_path)
    conn.row_factory = sqlite3.Row
    rows = conn.execute(
        "SELECT path, start, end, text, bm25(chunks) AS rank FROM chunks WHERE chunks MATCH ? ORDER BY rank LIMIT ?",
        (match, limit),
    ).fetchall()
    conn.close()
    results = []
    for row in rows:
        lines = str(row["text"]).splitlines()
        start = int(row["start"])
        hit_idx = 0
        lowered = query.lower()
        for idx, line in enumerate(lines):
            if any(term in line.lower() for term in terms):
                hit_idx = idx
                break
        snippet = "\n".join(lines[max(0, hit_idx - 3) : hit_idx + 6])
        results.append(
            {
                "path": str(row["path"]),
                "line": start + hit_idx,
                "end_line": start + len(lines) - 1,
                "snippet": snippet,
                "rank": float(row["rank"]),
            }
        )
    return {"query": query, "matched": len(results), "results": results}


def naive_grep_search(
    corpus: dict[str, str], query: str, max_lines: int = 40
) -> dict[str, Any]:
    terms = K._tokens(query)
    if not terms:
        return {"query": query, "lines": []}
    pattern = re.compile("|".join(re.escape(t) for t in terms), re.I)
    hits: list[tuple[str, int, str, int]] = []
    for path, text in corpus.items():
        for idx, line in enumerate(text.splitlines(), start=1):
            if pattern.search(line):
                distinct = sum(1 for term in terms if term in line.lower())
                hits.append((path, idx, line[:240], distinct))
    hits.sort(key=lambda item: (-item[3], item[0], item[1]))
    shown = hits[:max_lines]
    rendered = "\n".join(f"{p}:{line}:{txt}" for p, line, txt, _ in shown)
    return {
        "query": query,
        "matched_lines": len(hits),
        "lines": [list(x[:3]) for x in shown],
        "output": rendered,
    }


def read_lines(root: Path, path: str, start: int, end: int) -> str:
    full = root / path
    try:
        text = full.read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return ""
    lines = text.splitlines()
    start = max(1, start)
    end = min(len(lines), max(start, end))
    return "\n".join(lines[start - 1 : end])


def _matches_expected(
    task: dict[str, Any], path: str, text: str, line: int | None = None
) -> bool:
    expected = task["expected"]
    if expected.get("none"):
        return False
    if "target_id" in expected:
        return False
    if "path_prefix" in expected:
        return path.startswith(expected["path_prefix"])
    if path != expected.get("path"):
        return False
    if "name" in expected:
        return re.search(rf"\b{re.escape(expected['name'])}\b", text) is not None
    return True


def arm_knowledge(root: Path, task: dict[str, Any], max_reads: int) -> dict[str, Any]:
    output = K.search(task["query"], limit=5, budget_tokens=2000)
    used_tokens = toks(output)
    calls = 1
    expected = task["expected"]
    if expected.get("none"):
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": output.get("matched", 0) == 0,
            "selected": None,
        }
    results = output.get("results", [])
    if "target_id" in expected:
        selected = results[0]["target"]["id"] if results else None
        ok = any(r["target"]["id"] == expected["target_id"] for r in results)
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": ok,
            "selected": selected,
        }
    if "path_prefix" in expected:
        selected = results[0]["target"]["path"] if results else None
        ok = bool(selected) and str(selected).startswith(expected["path_prefix"])
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": ok,
            "selected": selected,
        }
    if not task.get("needs_read", True) and expected.get("path"):
        selected = results[0]["target"]["path"] if results else None
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": selected == expected["path"],
            "selected": selected,
        }
    selected = None
    for result in results[:max_reads]:
        target = result["target"]
        path = str(target["path"])
        start, end = target["range"]
        text = read_lines(root, path, int(start), int(end))
        used_tokens += toks(text)
        calls += 1
        selected = f"{path}:{start}-{end}:{target.get('name')}"
        if _matches_expected(task, path, text, int(start)):
            return {
                "tokens": used_tokens,
                "tool_calls": calls,
                "success": True,
                "selected": selected,
            }
    return {
        "tokens": used_tokens,
        "tool_calls": calls,
        "success": False,
        "selected": selected,
    }


def arm_naive_db(
    root: Path, db_path: Path, task: dict[str, Any], max_reads: int
) -> dict[str, Any]:
    output = naive_db_search(db_path, task["query"])
    used_tokens = toks(output)
    calls = 1
    expected = task["expected"]
    if expected.get("none"):
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": len(output["results"]) == 0,
            "selected": None,
        }
    results = output["results"]
    if "target_id" in expected:
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": False,
            "selected": None,
        }
    if "path_prefix" in expected:
        selected = results[0]["path"] if results else None
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": bool(selected)
            and str(selected).startswith(expected["path_prefix"]),
            "selected": selected,
        }
    if not task.get("needs_read", True) and expected.get("path"):
        selected = results[0]["path"] if results else None
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": selected == expected["path"],
            "selected": selected,
        }
    selected = None
    for result in results[:max_reads]:
        path = str(result["path"])
        line = int(result["line"])
        text = read_lines(root, path, line - 40, line + 40)
        used_tokens += toks(text)
        calls += 1
        selected = f"{path}:{line}"
        if _matches_expected(task, path, text, line):
            return {
                "tokens": used_tokens,
                "tool_calls": calls,
                "success": True,
                "selected": selected,
            }
    return {
        "tokens": used_tokens,
        "tool_calls": calls,
        "success": False,
        "selected": selected,
    }


def arm_naive_grep(
    root: Path, corpus: dict[str, str], task: dict[str, Any], max_reads: int
) -> dict[str, Any]:
    output = naive_grep_search(corpus, " ".join(task["query"]))
    used_tokens = toks(output.get("output", ""))
    calls = 1
    expected = task["expected"]
    lines = output["lines"]
    if expected.get("none"):
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": len(lines) == 0,
            "selected": None,
        }
    if "target_id" in expected:
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": False,
            "selected": None,
        }
    if "path_prefix" in expected:
        selected = lines[0][0] if lines else None
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": bool(selected)
            and str(selected).startswith(expected["path_prefix"]),
            "selected": selected,
        }
    if not task.get("needs_read", True) and expected.get("path"):
        selected = lines[0][0] if lines else None
        return {
            "tokens": used_tokens,
            "tool_calls": calls,
            "success": selected == expected["path"],
            "selected": selected,
        }
    # deterministic agent reads up to max_reads distinct top files around their best hit
    seen: set[str] = set()
    selected = None
    for path, line, _text in lines:
        if str(path) in seen:
            continue
        seen.add(str(path))
        text = read_lines(root, str(path), int(line) - 40, int(line) + 40)
        used_tokens += toks(text)
        calls += 1
        selected = f"{path}:{line}"
        if _matches_expected(task, str(path), text, int(line)):
            return {
                "tokens": used_tokens,
                "tool_calls": calls,
                "success": True,
                "selected": selected,
            }
        if len(seen) >= max_reads:
            break
    return {
        "tokens": used_tokens,
        "tool_calls": calls,
        "success": False,
        "selected": selected,
    }


def aggregate(rows: list[dict[str, Any]], arms: list[str]) -> dict[str, Any]:
    out: dict[str, Any] = {"arms": {}, "categories": {}}
    for arm in arms:
        arm_rows = [r for r in rows if r["arm"] == arm]
        successes = sum(1 for r in arm_rows if r["success"])
        tokens = sum(int(r["tokens"]) for r in arm_rows)
        calls = sum(int(r["tool_calls"]) for r in arm_rows)
        success_rows = [r for r in arm_rows if r["success"]]
        success_tokens = sum(int(r["tokens"]) for r in success_rows)
        success_calls = sum(int(r["tool_calls"]) for r in success_rows)
        out["arms"][arm] = {
            "tasks": len(arm_rows),
            "successes": successes,
            "success_rate": round(successes / len(arm_rows), 4) if arm_rows else 0.0,
            "total_tokens": tokens,
            "mean_tokens": round(tokens / len(arm_rows), 2) if arm_rows else 0.0,
            "median_tokens": sorted(int(r["tokens"]) for r in arm_rows)[
                len(arm_rows) // 2
            ]
            if arm_rows
            else 0,
            "total_calls": calls,
            "mean_calls": round(calls / len(arm_rows), 3) if arm_rows else 0.0,
            "tokens_per_success": round(tokens / successes, 2) if successes else None,
            "mean_tokens_on_success": round(success_tokens / len(success_rows), 2)
            if success_rows
            else None,
            "mean_calls_on_success": round(success_calls / len(success_rows), 3)
            if success_rows
            else None,
        }
        cats = sorted({r["category"] for r in arm_rows})
        for cat in cats:
            cr = [r for r in arm_rows if r["category"] == cat]
            cs = sum(1 for r in cr if r["success"])
            out["categories"].setdefault(cat, {})[arm] = {
                "tasks": len(cr),
                "successes": cs,
                "mean_tokens": round(sum(int(r["tokens"]) for r in cr) / len(cr), 2),
                "mean_calls": round(sum(int(r["tool_calls"]) for r in cr) / len(cr), 3),
            }
    return out


def render_markdown(
    label: str, rows: list[dict[str, Any]], agg: dict[str, Any], builds: dict[str, Any]
) -> str:
    lines: list[str] = [f"# Knowledge benchmark report — {label}", ""]
    lines.append(
        "Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);"
    )
    lines.append(
        "naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;"
    )
    lines.append(
        "naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read."
    )
    lines.append(
        "Search/read outputs are serialized compactly for token accounting; no model inference cost is included."
    )
    lines.append("")
    lines.append(f"Index build: `{json.dumps(builds, sort_keys=True)}`")
    lines.append("")
    lines.append("## Overall")
    lines.append("")
    lines.append(
        "| arm | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |"
    )
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
    for arm, a in agg["arms"].items():
        lines.append(
            f"| {arm} | {a['successes']}/{a['tasks']} | {a['success_rate'] * 100:.1f}% | {a['total_tokens']} | {a['mean_tokens']} | {a['tokens_per_success']} | {a['mean_tokens_on_success']} | {a['mean_calls_on_success']} | {a['mean_calls']} |"
        )
    lines.append("")
    lines.append("## Per category")
    lines.append("")
    lines.append("| category | arm | success | mean tokens | mean calls |")
    lines.append("|---|---|---:|---:|---:|")
    for cat in sorted(agg["categories"]):
        for arm, a in sorted(agg["categories"][cat].items()):
            lines.append(
                f"| {cat} | {arm} | {a['successes']}/{a['tasks']} | {a['mean_tokens']} | {a['mean_calls']} |"
            )
    lines.append("")
    lines.append("## Per-task results")
    lines.append("")
    arms = list(agg["arms"].keys())
    lines.append(
        "| task | category | "
        + " | ".join(f"{arm} success/tokens/calls" for arm in arms)
        + " |"
    )
    lines.append("|---|---|" + "---|" * len(arms))
    by_task: dict[str, dict[str, dict[str, Any]]] = {}
    for row in rows:
        by_task.setdefault(row["task"], {})[row["arm"]] = row
    for task_id in sorted(by_task):
        cat = next(iter(by_task[task_id].values()))["category"]
        cells = []
        for arm in arms:
            r = by_task[task_id].get(arm)
            if r is None:
                cells.append("-")
            else:
                cells.append(
                    f"{'PASS' if r['success'] else 'FAIL'} / {r['tokens']} / {r['tool_calls']}"
                )
        lines.append(f"| {task_id} | {cat} | " + " | ".join(cells) + " |")
    lines.append("")
    # automatic comparisons vs naive_db and naive_grep
    if "knowledge" in arms:
        for baseline in [a for a in arms if a != "knowledge"]:
            k = agg["arms"]["knowledge"]
            b = agg["arms"][baseline]
            lines.append(f"## Knowledge vs {baseline}")
            lines.append("")
            lines.append(
                f"- Success: knowledge {k['successes']}/{k['tasks']} vs {baseline} {b['successes']}/{b['tasks']}"
            )
            lines.append(
                f"- Mean tokens: knowledge {k['mean_tokens']} vs {baseline} {b['mean_tokens']} ({((k['mean_tokens'] / b['mean_tokens']) - 1) * 100:+.1f}%)"
                if b["mean_tokens"]
                else "- Mean tokens: baseline zero"
            )
            lines.append(
                f"- Mean tool calls: knowledge {k['mean_calls']} vs {baseline} {b['mean_calls']} ({((k['mean_calls'] / b['mean_calls']) - 1) * 100:+.1f}%)"
                if b["mean_calls"]
                else "- Mean tool calls: baseline zero"
            )
            better_tokens = 0
            worse_tokens = 0
            better_success = 0
            worse_success = 0
            for task_id, arm_rows in by_task.items():
                kr = arm_rows.get("knowledge")
                br = arm_rows.get(baseline)
                if not kr or not br:
                    continue
                if kr["tokens"] < br["tokens"]:
                    better_tokens += 1
                elif kr["tokens"] > br["tokens"]:
                    worse_tokens += 1
                if kr["success"] and not br["success"]:
                    better_success += 1
                elif br["success"] and not kr["success"]:
                    worse_success += 1
            lines.append(
                f"- Per-task token wins/losses: {better_tokens}/{worse_tokens}; success wins/losses: {better_success}/{worse_success}"
            )
            lines.append("")
    lines.append("## Task notes")
    lines.append("")
    for row in rows:
        if row["arm"] == "knowledge":
            lines.append(
                f"- `{row['task']}`: knowledge selected `{row['selected']}` (success={row['success']})"
            )
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--label", default="iteration")
    parser.add_argument("--out", default="")
    parser.add_argument("--max-reads", type=int, default=3)
    parser.add_argument("--arms", default="knowledge,naive_db,naive_grep")
    args = parser.parse_args()
    arms = [a.strip() for a in args.arms.split(",") if a.strip()]
    root = ROOT
    import os

    os.chdir(root)
    cfg = root / ".replen" / "knowledge" / "config.toml"
    example = root / "bench" / "knowledge" / "knowledge.example.toml"
    if not cfg.exists() and example.exists():
        cfg.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(example, cfg)
    t0 = time.time()
    refresh = K.refresh()
    knowledge_build = round(time.time() - t0, 2)
    corpus = load_corpus(root)
    t1 = time.time()
    db_path = build_naive_db(root, corpus)
    naive_build = round(time.time() - t1, 2)
    tasks = json.loads(
        (root / "bench" / "knowledge" / "tasks.json").read_text(encoding="utf-8")
    )["tasks"]
    rows: list[dict[str, Any]] = []
    for task in tasks:
        for arm in arms:
            if arm == "knowledge":
                result = arm_knowledge(root, task, args.max_reads)
            elif arm == "naive_db":
                result = arm_naive_db(root, db_path, task, args.max_reads)
            elif arm == "naive_grep":
                result = arm_naive_grep(root, corpus, task, args.max_reads)
            else:
                raise SystemExit(f"unknown arm {arm}")
            rows.append(
                {
                    "arm": arm,
                    "task": task["id"],
                    "category": task["category"],
                    "query": task["query"],
                    "tokens": result["tokens"],
                    "tool_calls": result["tool_calls"],
                    "success": bool(result["success"]),
                    "selected": result["selected"],
                    "expected": task["expected"],
                }
            )
            print(
                f"{arm:10s} {task['id']:22s} success={result['success']} tokens={result['tokens']} calls={result['tool_calls']}",
                flush=True,
            )
    agg = aggregate(rows, arms)
    builds = {
        "knowledge_refresh_seconds": knowledge_build,
        "naive_db_build_seconds": naive_build,
        "files": len(corpus),
        "index_targets": refresh.get("targets"),
        "refresh": refresh,
    }
    out = (
        Path(args.out)
        if args.out
        else root / "bench" / "reports" / f"{args.label}.json"
    )
    out.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "label": args.label,
        "tasks": tasks,
        "rows": rows,
        "aggregates": agg,
        "builds": builds,
    }
    out.write_text(
        json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    md_path = out.with_suffix(".md")
    md_path.write_text(render_markdown(args.label, rows, agg, builds), encoding="utf-8")
    print(f"wrote {out} and {md_path}")
    for arm, a in agg["arms"].items():
        print(
            f"SUMMARY {arm}: success={a['successes']}/{a['tasks']} rate={a['success_rate']} mean_tokens={a['mean_tokens']} mean_calls={a['mean_calls']}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
