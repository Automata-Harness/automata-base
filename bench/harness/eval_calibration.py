#!/usr/bin/env python3
"""Calibration and closeness report for tools.knowledge on the harness task suite."""

from __future__ import annotations

import argparse
import json
import sys
import time
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TASKS = Path(__file__).resolve().with_name("tasks_harness.json")
sys.path.insert(0, str(ROOT / "extensions" / "repl-tools" / "knowledge"))
import knowledge  # noqa: E402


def query_for(task: dict) -> str:
    prompt = str(task["prompt"])
    for marker in ("When finished, end with", "End with a fenced"):
        if marker in prompt:
            prompt = prompt.split(marker, 1)[0]
    lines = [line.strip() for line in prompt.splitlines() if line.strip()]
    lines = [
        line for line in lines if not line.startswith(("You are a ", "Work against"))
    ]
    return " ".join(lines)


def expected_items(task: dict) -> list[tuple[str, str]]:
    expected = task["expected"]
    if expected["type"] == "chain":
        return [(item["name"], item["path"]) for item in expected["items"]]
    return [(item[0], item[1]) for item in expected["items"]]


def item_hit(
    task: dict, results: list[dict], name: str, path: str
) -> tuple[bool, int | None]:
    for idx, result in enumerate(results, start=1):
        target = result["target"]
        if str(target.get("path")) != path:
            continue
        id_name = str(target.get("id", "")).split(":")[-1]
        text = (str(result.get("brief", "")) + " " + id_name).casefold()
        if not name or name.lstrip("*").casefold() in text:
            return True, idx
    return False, None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--limit", type=int, default=10)
    parser.add_argument("--budget-tokens", type=int, default=2000)
    parser.add_argument(
        "--report-mode",
        action="store_true",
        help="query via knowledge.search(report=task prompt)",
    )
    parser.add_argument("--out", default="/tmp/opencode/knowledge-calibration.json")
    parser.add_argument("--tasks", default="")
    args = parser.parse_args()
    data = json.loads(TASKS.read_text(encoding="utf-8"))
    tasks = data["tasks"]
    if args.tasks:
        selected = {item.strip() for item in args.tasks.split(",")}
        tasks = [
            task
            for task in tasks
            if task["id"] in selected or task["category"] in selected
        ]
    buckets: dict[str, dict[str, int]] = {
        name: Counter() for name in ("high", "medium", "low", "none")
    }
    all_top1 = 0
    rows = []
    for task in tasks:
        text = query_for(task)
        started = time.time()
        if args.report_mode:
            out = knowledge.search(
                report=str(task["prompt"]),
                limit=args.limit,
                budget_tokens=args.budget_tokens,
            )
        else:
            out = knowledge.search(
                aspects=[text], limit=args.limit, budget_tokens=args.budget_tokens
            )
        elapsed = round(time.time() - started, 2)
        results = out.get("results", [])
        items = expected_items(task)
        ranks = []
        any_rank = None
        for name, path in items:
            hit, rank = item_hit(task, results, name, path)
            ranks.append(rank)
            if hit and any_rank is None:
                any_rank = rank
        top = results[0] if results else None
        confidence = str(top.get("confidence", "none")) if top else "none"
        action = str(top.get("suggested_action", "abstain")) if top else "abstain"
        closeness = float(top.get("closeness", 0.0)) if top else 0.0
        gap = float(out.get("score_gap", 0.0))
        top1_ok = bool(any_rank == 1)
        if top1_ok:
            all_top1 += 1
        buckets.setdefault(confidence, Counter())["tasks"] += 1
        buckets[confidence]["top1"] += 1 if top1_ok else 0
        buckets[confidence]["top5"] += (
            1 if any_rank is not None and any_rank <= 5 else 0
        )
        response_tokens = (len(json.dumps(results, separators=(",", ":"))) + 3) // 4
        row = {
            "task": task["id"],
            "category": task["category"],
            "mode": "report" if args.report_mode else "aspects",
            "ranks": ranks,
            "top1": top1_ok,
            "closeness": closeness,
            "score_gap": gap,
            "confidence": confidence,
            "action": action,
            "match": (top or {}).get("match", {}).get("kind") if top else None,
            "out_tok": response_tokens,
            "elapsed_s": elapsed,
        }
        rows.append(row)
        print(
            f"{task['id']:28s} ranks={ranks} close={closeness:.3f} gap={gap:.3f} "
            f"conf={confidence:6s} action={action:11s} match={row['match']} out_tok={response_tokens}",
            flush=True,
        )
    print("\nBUCKETS")
    for name in ("high", "medium", "low", "none"):
        c = buckets.get(name, Counter())
        if c:
            print(f"{name:6s} tasks={c['tasks']} top1={c['top1']} top5={c['top5']}")
    print(f"TOP1 {all_top1}/{len(rows)}")
    out_path = Path(args.out)
    out_path.write_text(
        json.dumps(
            {"rows": rows, "buckets": {k: dict(v) for k, v in buckets.items()}},
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
