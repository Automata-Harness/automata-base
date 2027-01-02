#!/usr/bin/env python3
"""Measure one-call batch resolution for call-chain tasks."""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TASKS = Path(__file__).resolve().with_name("tasks_harness.json")
sys.path.insert(0, str(ROOT / "extensions" / "repl-tools" / "knowledge"))
import knowledge  # noqa: E402


def main() -> int:
    data = json.loads(TASKS.read_text(encoding="utf-8"))
    for task in data["tasks"]:
        if task["category"] != "call-chain":
            continue
        items = task["expected"]["items"]
        names = [item["name"] for item in items]
        out = knowledge.resolve_many(symbols=names)
        hits = 0
        details = []
        for result, expected in zip(out["results"], items):
            match = result["matches"][0]["target"] if result["matches"] else None
            good = bool(
                match
                and match["path"] == expected["path"]
                and int(match["range"][0]) == int(expected["line"])
            )
            hits += 1 if good else 0
            details.append(
                {
                    "name": result["query"],
                    "path": match["path"] if match else None,
                    "line": match["range"][0] if match else None,
                    "ok": good,
                }
            )
        tokens = (len(json.dumps(out, separators=(",", ":"))) + 3) // 4
        print(
            f"{task['id']:20s} hits={hits}/{len(items)} out_tok={tokens} details={details}",
            flush=True,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
