#!/usr/bin/env python3
"""Generate or apply GitHub repository rulesets from ops/rulesets.toml."""

from __future__ import annotations

import argparse
import json
import pathlib
import shutil
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]
REPOS = [
    "replen",
    "replen-base",
    "replen-daemon",
    "replen-tui",
    "replen-gui",
    "replen-plugin-sdk",
    "replen-plugin-goal",
    "replen-plugin-todo",
    "replen-plugin-ui-panels",
    "replen-tool-git",
    "replen-tool-knowledge",
    "replen-tool-todo",
    "replen-tool-workspace",
]


def load_policy(path: pathlib.Path | None = None) -> dict:
    """Load ruleset policy from TOML."""
    return tomllib.loads(
        (path or ROOT / "ops/rulesets.toml").read_text(encoding="utf-8")
    )


def build_ruleset(policy: dict, name: str) -> dict:
    """Return GitHub ruleset API payload for one named ruleset."""
    data = policy["ruleset"][name]
    conditions: dict[str, object] = {
        "ref_name": {"include": data["include"], "exclude": []}
    }
    rules: list[dict[str, object]] = []
    if data["target"] == "branch":
        rules.append(
            {
                "type": "pull_request",
                "parameters": {
                    "required_approving_review_count": data[
                        "required_approving_review_count"
                    ],
                    "dismiss_stale_reviews_on_push": data["dismiss_stale"],
                    "require_code_owner_review": data["require_code_owner_review"],
                    "require_last_push_approval": data["require_latest_push"],
                    "required_review_thread_resolution": data[
                        "require_conversation_resolution"
                    ],
                },
            }
        )
        if data["require_linear_history"]:
            rules.append({"type": "required_linear_history"})
        if data["block_force_push"]:
            rules.append({"type": "non_fast_forward"})
        if data["block_deletion"]:
            rules.append({"type": "deletion"})
        checks = list(
            policy["policy"].get("dev_checks", [policy["policy"]["required_check"]])
        )
        if name == "main":
            checks.extend(policy["policy"]["main_extra_checks"])
        rules.append(
            {
                "type": "required_status_checks",
                "parameters": {
                    "strict_required_status_checks_policy": True,
                    "do_not_enforce_on_create": False,
                    "required_status_checks": [
                        {"context": context} for context in checks
                    ],
                },
            }
        )
    else:
        if data["block_update"]:
            rules.append({"type": "update"})
        if data["block_deletion"]:
            rules.append({"type": "deletion"})
    return {
        "name": f"replen-{name}",
        "target": data["target"],
        "enforcement": data["enforcement"],
        "conditions": conditions,
        "rules": rules,
        "bypass_actors": [],
    }


def main() -> int:
    """Print or apply rulesets for the configured repositories."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--org", default="")
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--repo", action="append", default=[])
    args = parser.parse_args()
    policy = load_policy()
    payloads = {name: build_ruleset(policy, name) for name in policy["ruleset"]}
    if args.dry_run or not args.apply:
        print(json.dumps(payloads, indent=2, sort_keys=True))
        return 0
    if not args.org:
        print("rulesets: --apply requires --org", file=sys.stderr)
        return 2
    gh = shutil.which("gh")
    if gh is None:
        print("rulesets: gh missing", file=sys.stderr)
        return 2
    repos = args.repo or REPOS
    for repo in repos:
        listed = subprocess.run(
            [gh, "api", f"repos/{args.org}/{repo}/rulesets"],
            capture_output=True,
            text=True,
            check=False,
        )
        if listed.returncode != 0:
            print(f"rulesets: failed to list {repo}: {listed.stderr}", file=sys.stderr)
            return 1
        existing = {
            item["name"]: item["id"] for item in json.loads(listed.stdout or "[]")
        }
        for payload in payloads.values():
            name = payload["name"]
            if name in existing:
                arguments = [
                    gh,
                    "api",
                    f"repos/{args.org}/{repo}/rulesets/{existing[name]}",
                    "--method",
                    "PUT",
                    "--input",
                    "-",
                ]
            else:
                arguments = [
                    gh,
                    "api",
                    f"repos/{args.org}/{repo}/rulesets",
                    "--method",
                    "POST",
                    "--input",
                    "-",
                ]
            result = subprocess.run(
                arguments,
                input=json.dumps(payload),
                capture_output=True,
                text=True,
                check=False,
            )
            if result.returncode != 0:
                print(f"rulesets: failed for {repo}: {result.stderr}", file=sys.stderr)
                return 1
    print(f"rulesets: applied to {len(repos)} repositories")
    return 0


if __name__ == "__main__":
    sys.exit(main())
