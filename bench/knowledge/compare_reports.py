#!/usr/bin/env python3
"""Summarize iteration reports under bench/reports."""

from __future__ import annotations

import json
import sys
from pathlib import Path


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    reports = sorted((root / "bench" / "reports").glob("iteration*.json"))
    rows = []
    for path in reports:
        data = json.loads(path.read_text(encoding="utf-8"))
        label = data["label"]
        arms = data["aggregates"]["arms"]
        rows.append((label, arms))
    print("| iteration | arm | success | mean tokens | tokens/success | mean calls |")
    print("|---|---|---:|---:|---:|---:|")
    for label, arms in rows:
        for arm in ("knowledge", "naive_db", "naive_grep"):
            if arm not in arms:
                continue
            a = arms[arm]
            print(
                f"| {label} | {arm} | {a['successes']}/{a['tasks']} | {a['mean_tokens']} | {a.get('tokens_per_success')} | {a['mean_calls']} |"
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
