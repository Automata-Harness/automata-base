#!/usr/bin/env python3
"""Direct retrieval quality of tools.knowledge and tools.naive_db on the harness tasks."""

from __future__ import annotations

import argparse
import json
import re
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKSPACE = Path("/tmp/opencode/linux-kernel-bench")
TASKS = Path(__file__).resolve().with_name("tasks_harness.json")


def query_for(task: dict) -> str:
    prompt = str(task["prompt"])
    for marker in ("When finished, end with", "End with a fenced"):
        if marker in prompt:
            prompt = prompt.split(marker, 1)[0]
    lines = [line.strip() for line in prompt.splitlines() if line.strip()]
    # Drop generic framing lines; keep the actual task question/report.
    lines = [
        line for line in lines if not line.startswith(("You are a ", "Work against"))
    ]
    return " ".join(lines)


def matches(result: dict, arm: str, name: str, path: str) -> bool:
    if arm == "knowledge":
        target = result["target"]
        rp = str(target.get("path", ""))
        name_from_id = str(target.get("id", "")).split(":")[-1]
        text = (
            str(target.get("name", ""))
            + " "
            + name_from_id
            + " "
            + str(result.get("brief", ""))
        ).casefold()
        name_cf = name.lstrip("*").casefold()
        return rp == path and (not name_cf or name_cf in text)
    rp = str(result.get("path", ""))
    text = (str(result.get("snippet", "")) + " " + rp).casefold()
    return rp == path and (not name or name.lstrip("*").casefold() in text)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--arm", choices=["knowledge", "naive_db"], default="knowledge")
    parser.add_argument("--limit", type=int, default=10)
    parser.add_argument("--tasks", default="")
    parser.add_argument("--report-mode", action="store_true")
    args = parser.parse_args()
    sys.path.insert(0, str(ROOT / "extensions" / "repl-tools" / "knowledge"))
    sys.path.insert(0, str(Path(__file__).resolve().parent / "naive_db_tool"))
    if args.arm == "knowledge":
        import knowledge as tool

        def search(text: str):
            if args.report_mode:
                return tool.search(
                    report=text, limit=args.limit, budget_tokens=16000
                ).get("results", [])
            return tool.search(
                aspects=[text], limit=args.limit, budget_tokens=16000
            ).get("results", [])
    else:
        import naive_db as tool

        def search(text: str):
            return tool.search(queries=[text], limit=args.limit).get("results", [])

    data = json.loads(TASKS.read_text(encoding="utf-8"))
    tasks = data["tasks"]
    if args.tasks:
        selected = {item.strip() for item in args.tasks.split(",")}
        tasks = [
            task
            for task in tasks
            if task["id"] in selected or task["category"] in selected
        ]
    for task in tasks:
        text = str(task["prompt"]) if args.report_mode else query_for(task)
        started = time.time()
        results = search(text)
        elapsed = round(time.time() - started, 2)
        response_tokens = (len(json.dumps(results, separators=(",", ":"))) + 3) // 4
        expected = task["expected"]
        if expected["type"] == "chain":
            items = [(it["name"], it["path"]) for it in expected["items"]]
        else:
            items = [(it[0], it[1]) for it in expected["items"]]
        ranks = []
        for name, path in items:
            rank = None
            for idx, result in enumerate(results, start=1):
                if matches(result, args.arm, name, path):
                    rank = idx
                    break
            ranks.append(rank)
        top = []
        for result in results[:3]:
            if args.arm == "knowledge":
                name = (
                    result["target"].get("name")
                    or str(result["target"].get("id", "")).split(":")[-1]
                )
                top.append((result["target"].get("path"), str(name)[:28]))
            else:
                top.append((result.get("path"), result.get("line")))
        print(
            f"{task['id']:28s} {task['category']:19s} time={elapsed:5.2f}s out_tok={response_tokens} ranks={ranks} top3={top}",
            flush=True,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
