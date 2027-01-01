#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Validate documented example files used by the docs and CI gates."""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/ci"))
import check_docs_examples  # noqa: E402

AUTOMATIONS = {"idle-summary.json", "ci-failure.json", "daily-review.json"}
GITHUB_TEMPLATES = {
    "github-ci-fix.yml",
    "github-comment.yml",
    "github-issue-to-pr.yml",
    "github-pr-review.yml",
}
POLICY_FIELDS = {
    "allowed_repositories",
    "allowed_target_branches",
    "allowed_actions",
    "trigger_label",
    "require_human_approval",
    "max_turns",
    "max_tokens",
    "max_time_ms",
    "max_tool_calls",
}


def check(root: pathlib.Path) -> list[str]:
    """Return validation problems for the repository examples tree."""
    problems = check_docs_examples.check(root)
    automations_dir = root / "examples" / "automations"
    present = {path.name for path in automations_dir.glob("*.json")}
    for missing in sorted(AUTOMATIONS - present):
        problems.append(f"examples/automations: missing {missing}")
    policy_path = root / "examples" / "integrations" / "replen-policy.json"
    try:
        policy = json.loads(policy_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        problems.append(f"examples/integrations/replen-policy.json: {error}")
    else:
        if not isinstance(policy, dict):
            problems.append("examples/integrations/replen-policy.json: not an object")
        else:
            missing = POLICY_FIELDS - set(policy)
            if missing:
                problems.append(
                    "examples/integrations/replen-policy.json: missing "
                    + ", ".join(sorted(missing))
                )
            if policy.get("allowed_repositories") != ["my-org/*"]:
                problems.append(
                    "examples/integrations/replen-policy.json: broad example scope changed"
                )
    for name in sorted(GITHUB_TEMPLATES):
        path = root / "examples" / "integrations" / name
        if not path.is_file():
            problems.append(f"examples/integrations: missing {name}")
            continue
        text = path.read_text(encoding="utf-8")
        if "\t" in text:
            problems.append(f"examples/integrations/{name}: tab character")
        if "permissions:" not in text or "jobs:" not in text:
            problems.append(f"examples/integrations/{name}: missing workflow keys")
        if "replen-harness/replen@v0.1.0" not in text:
            problems.append(f"examples/integrations/{name}: missing pinned action")
    gitlab = root / "examples" / "integrations" / "gitlab-ci.yml"
    if not gitlab.is_file():
        problems.append("examples/integrations: missing gitlab-ci.yml")
    else:
        text = gitlab.read_text(encoding="utf-8")
        if (
            "REPLEN_EVENT_FILE" not in text
            or "scripts/integrations/replen_ci.py" not in text
        ):
            problems.append(
                "examples/integrations/gitlab-ci.yml: missing runner command"
            )
    trace_path = root / "examples" / "engine-adapter" / "trace-row.json"
    try:
        trace = json.loads(trace_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        problems.append(f"examples/engine-adapter/trace-row.json: {error}")
    else:
        if not isinstance(trace, dict) or not {"tick", "actions"} <= set(trace):
            problems.append(
                "examples/engine-adapter/trace-row.json: missing tick/actions"
            )
    readme = root / "examples" / "engine-adapter" / "README.md"
    if (
        not readme.is_file()
        or "engine" not in readme.read_text(encoding="utf-8").lower()
    ):
        problems.append("examples/engine-adapter/README.md: missing engine overview")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=ROOT)
    args = parser.parse_args()
    problems = check(args.root)
    if problems:
        for problem in problems:
            print(f"docs-examples: {problem}", file=sys.stderr)
        return 1
    print("docs-examples: automation, integration and adapter examples validate")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
