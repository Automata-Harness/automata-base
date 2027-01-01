#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-test for documented examples validation."""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_examples


def main() -> int:
    with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
        root = pathlib.Path(temp)
        (root / "examples" / "automations").mkdir(parents=True)
        (root / "examples" / "integrations").mkdir(parents=True)
        (root / "examples" / "engine-adapter").mkdir(parents=True)
        automation = {
            "id": "demo",
            "name": "Demo",
            "enabled": True,
            "trigger": {"type": "manual"},
            "action": {"type": "prompt", "text": "ok"},
            "catch_up": "skip",
        }
        for name in check_examples.AUTOMATIONS:
            record = dict(automation, id=name.removesuffix(".json"))
            (root / "examples/automations" / name).write_text(json.dumps(record))
        policy = {field: [] for field in check_examples.POLICY_FIELDS}
        policy["allowed_repositories"] = ["my-org/*"]
        (root / "examples/integrations/replen-policy.json").write_text(
            json.dumps(policy)
        )
        for name in check_examples.GITHUB_TEMPLATES:
            (root / "examples/integrations" / name).write_text(
                "permissions:\n  contents: read\njobs:\n  x:\n    steps:\n"
                "      - uses: replen-harness/replen@v0.1.0\n"
            )
        (root / "examples/integrations/gitlab-ci.yml").write_text(
            "REPLEN_EVENT_FILE scripts/integrations/replen_ci.py\n"
        )
        (root / "examples/engine-adapter/trace-row.json").write_text(
            json.dumps({"tick": 1, "actions": []})
        )
        (root / "examples/engine-adapter/README.md").write_text("engine demo\n")
        problems = check_examples.check(root)
        if problems:
            print(f"check_examples self-test: clean failed {problems}", file=sys.stderr)
            return 1
        (root / "examples/integrations/replen-policy.json").write_text("{}")
        if not check_examples.check(root):
            print("check_examples self-test: empty policy accepted", file=sys.stderr)
            return 1
    print("check_examples self-test ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
