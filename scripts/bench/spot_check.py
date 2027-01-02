#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Recompute benchmark aggregates from raw task lines and check the report."""

import json, statistics, sys
from pathlib import Path


def parse(text):
    tasks = {}
    declared = {}
    for line in text.splitlines():
        parts = line.split()
        if not parts:
            continue
        if parts[0] == "task":
            row = dict(p.split("=", 1) for p in parts[1:] if "=" in p)
            for key in ("cost_micros", "wall_ms", "tokens_in", "tokens_out"):
                if key not in row:
                    raise ValueError(f"task {row.get('id')} missing {key}")
            tasks[row["id"]] = {
                "accepted": row["accepted"] == "yes",
                "cost_micros": int(row["cost_micros"]),
                "wall_ms": int(row["wall_ms"]),
                "tokens_in": int(row["tokens_in"]),
                "tokens_out": int(row["tokens_out"]),
            }
        elif parts[0] == "aggregate":
            key = parts[1]
            if "=" in key:
                k, v = key.split("=", 1)
                declared[k] = v
            elif len(parts) >= 3:
                declared[key] = parts[2]
    if not tasks:
        raise ValueError("no task lines")
    return tasks, declared


def main():
    path = Path(sys.argv[1] if len(sys.argv) > 1 else "fixtures/bench/baseline.txt")
    tasks, declared = parse(path.read_text())
    accepted = sum(1 for t in tasks.values() if t["accepted"])
    computed = {
        "pass_rate": f"{accepted}/{len(tasks)}",
        "mean": {
            k: round(statistics.mean(t[k] for t in tasks.values()), 3)
            for k in ("cost_micros", "wall_ms", "tokens_in", "tokens_out")
        },
        "median": {
            k: statistics.median(t[k] for t in tasks.values())
            for k in ("cost_micros", "wall_ms", "tokens_in", "tokens_out")
        },
        "cost_per_point_micros": round(
            sum(t["cost_micros"] for t in tasks.values())
            / (100.0 * accepted / len(tasks)),
            3,
        )
        if accepted
        else None,
    }
    problems = []
    if declared.get("pass_rate") != computed["pass_rate"]:
        problems.append("pass_rate mismatch")
    out = {
        "report": str(path),
        "tasks": len(tasks),
        "computed": computed,
        "declared": declared,
        "consistent": not problems,
    }
    print(json.dumps(out, indent=2, sort_keys=True))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
