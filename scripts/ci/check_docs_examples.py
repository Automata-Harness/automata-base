#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Validate documented JSON examples against the closed automation schema."""

from __future__ import annotations

import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
TRIGGERS = {"manual", "interval", "cron", "event"}
ACTIONS = {"plugin_command", "plugin_action", "prompt", "host_effect"}
CATCH_UP = {"skip", "run_once", "all"}
ON_FAILURE = {"disable", "keep"}


def check(root: pathlib.Path) -> list[str]:
    """Return validation problems for every documented example JSON file."""
    problems: list[str] = []
    examples = sorted((root / "examples" / "automations").glob("*.json"))
    if not examples:
        return ["examples/automations: no automation examples found"]
    for path in examples:
        relative = path.relative_to(root)
        try:
            record = json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as error:
            problems.append(f"{relative}: invalid JSON: {error}")
            continue
        if not isinstance(record, dict):
            problems.append(f"{relative}: record must be a JSON object")
            continue
        for key in ("id", "name", "enabled", "trigger", "action"):
            if key not in record:
                problems.append(f"{relative}: missing {key}")
        trigger = record.get("trigger")
        if not isinstance(trigger, dict) or trigger.get("type") not in TRIGGERS:
            problems.append(
                f"{relative}: trigger.type must be one of {sorted(TRIGGERS)}"
            )
        action = record.get("action")
        if not isinstance(action, dict) or action.get("type") not in ACTIONS:
            problems.append(f"{relative}: action.type must be one of {sorted(ACTIONS)}")
        if record.get("catch_up") not in CATCH_UP:
            problems.append(f"{relative}: catch_up must be one of {sorted(CATCH_UP)}")
        policy = record.get("policy")
        if isinstance(policy, dict) and policy.get("on_failure") not in ON_FAILURE:
            problems.append(
                f"{relative}: policy.on_failure must be one of {sorted(ON_FAILURE)}"
            )
    return problems


def main() -> int:
    """Run the documented-example validation check."""
    problems = check(ROOT)
    if problems:
        for problem in problems:
            print(f"docs-examples: {problem}", file=sys.stderr)
        return 1
    print("docs-examples: documented JSON examples validate")
    return 0


if __name__ == "__main__":
    sys.exit(main())
