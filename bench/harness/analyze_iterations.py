#!/usr/bin/env python3
"""Recalculate harness benchmark results with infrastructure failures separated."""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "bench" / "reports"


def classify_infra(row: dict) -> str | None:
    m = row.get("metrics", {})
    if m.get("infra_failure"):
        return str(m["infra_failure"].get("class", "infra"))
    if row.get("timed_out"):
        return "timeout"
    stderr = ""
    text = row.get("run_dir", "")
    if text:
        path = Path(text) / "stderr.txt"
        if path.is_file():
            stderr = path.read_text(encoding="utf-8", errors="ignore")
    if "Balance too low" in stderr or "provider failed" in stderr:
        return "provider"
    return None


def summarize(rows: list[dict], arms: list[str], exclude_infra: bool = True) -> dict:
    out = {}
    for arm in arms:
        arm_rows = [r for r in rows if r["arm"] == arm]
        valid = [r for r in arm_rows if not (exclude_infra and classify_infra(r))]
        infra = [r for r in arm_rows if exclude_infra and classify_infra(r)]
        successes = [r for r in valid if r["metrics"].get("success")]
        tokens = sum(int(r["metrics"].get("tokens", 0)) for r in valid)
        calls = sum(int(r["metrics"].get("repl_calls", 0)) for r in valid)
        repl_fail = sum(int(r["metrics"].get("repl_failures", 0)) for r in valid)
        inner_fail = sum(int(r["metrics"].get("inner_tool_failures", 0)) for r in valid)
        inner_calls = sum(int(r["metrics"].get("inner_tool_calls", 0)) for r in valid)
        classes: dict[str, int] = {}
        fresh_input = 0
        weighted_input = 0
        weighted_output = 0
        weighted_reasoning = 0
        incomplete_usage = 0
        for r in valid:
            m = r["metrics"]
            for cls, count in (m.get("failure_classes") or {}).items():
                classes[cls] = classes.get(cls, 0) + int(count)
            cache_read = int(m.get("cache_read_tokens", 0) or 0)
            cache_write = int(m.get("cache_write_tokens", 0) or 0)
            input_tokens = int(m.get("input_tokens", 0) or 0)
            output_tokens = int(m.get("output_tokens", 0) or 0)
            reasoning_tokens = int(m.get("reasoning_tokens", 0) or 0)
            fresh = int(
                m.get(
                    "fresh_input_tokens",
                    max(0, input_tokens - cache_read - cache_write),
                )
                or 0
            )
            fresh_input += fresh
            weighted_input += int(
                m.get("weighted_input_tokens", fresh * 4 + cache_read + cache_write * 2)
                or 0
            )
            weighted_output += int(
                m.get("weighted_output_tokens", output_tokens * 12) or 0
            )
            weighted_reasoning += int(
                m.get("weighted_reasoning_tokens", reasoning_tokens * 12) or 0
            )
            if m.get("token_usage_complete") is False:
                incomplete_usage += 1
        out[arm] = {
            "attempted": len(arm_rows),
            "valid": len(valid),
            "infra_failed": len(infra),
            "infra_classes": sorted(set(str(classify_infra(r)) for r in infra)),
            "successes": len(successes),
            "success_rate": round(len(successes) / len(valid), 4) if valid else None,
            "mean_tokens": round(tokens / len(valid), 2) if valid else None,
            "tokens_per_success": round(tokens / len(successes), 2)
            if successes
            else None,
            "mean_calls": round(calls / len(valid), 2) if valid else None,
            "calls_per_success": round(calls / len(successes), 2)
            if successes
            else None,
            "repl_failures": repl_fail,
            "repl_failure_rate": round(repl_fail / calls, 4) if calls else 0.0,
            "inner_tool_calls": inner_calls,
            "inner_tool_failures": inner_fail,
            "inner_tool_failure_rate": round(inner_fail / inner_calls, 4)
            if inner_calls
            else 0.0,
            "tasks_with_any_tool_failure": sum(
                1 for r in valid if r["metrics"].get("tool_failures")
            ),
            "mean_fresh_input_tokens": round(fresh_input / len(valid), 2)
            if valid
            else None,
            "mean_weighted_input_tokens": round(weighted_input / len(valid), 2)
            if valid
            else None,
            "mean_weighted_output_tokens": round(weighted_output / len(valid), 2)
            if valid
            else None,
            "mean_weighted_reasoning_tokens": round(weighted_reasoning / len(valid), 2)
            if valid
            else None,
            "token_usage_incomplete": incomplete_usage,
            "failure_classes": dict(sorted(classes.items())),
        }
    return out


def main() -> int:
    labels = sys.argv[1:] or [
        "harness-iteration1",
        "harness-iteration2",
        "harness-iteration3",
    ]
    arms = ["knowledge", "naive_db", "naive_grep"]
    for label in labels:
        path = REPORTS / f"harness-{label}.json"
        if not path.is_file():
            continue
        data = json.loads(path.read_text(encoding="utf-8"))
        rows = data["rows"]
        print(f"=== {label} ===")
        valid_rows = [r for r in rows if not classify_infra(r)]
        print(
            "valid_rows",
            len(valid_rows),
            "of",
            len(rows),
            "all",
            json.dumps(summarize(rows, arms, False)),
        )
        print("valid", json.dumps(summarize(rows, arms, True), sort_keys=True))
        # complete tasks: every arm has a valid row
        tasks = sorted({r["task"] for r in rows})
        complete = []
        for task in tasks:
            task_rows = [r for r in rows if r["task"] == task]
            if len(task_rows) == len(arms) and all(
                not classify_infra(r) for r in task_rows
            ):
                complete.append(task)
        complete_rows = [r for r in rows if r["task"] in complete]
        print(
            "complete_tasks",
            len(complete),
            "excluded_for_infra",
            sorted(set(tasks) - set(complete)),
        )
        print(
            "complete", json.dumps(summarize(complete_rows, arms, True), sort_keys=True)
        )
        # category summary valid only
        cats = sorted({r["category"] for r in rows})
        for cat in cats:
            subset = [r for r in rows if r["category"] == cat]
            print("cat", cat, json.dumps(summarize(subset, arms, True), sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
