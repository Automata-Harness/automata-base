#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-test for community policy and consistency validation."""

from __future__ import annotations

import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import community_check


def main() -> int:
    repo_problems = community_check.check_repo(community_check.ROOT)
    if repo_problems:
        print(
            f"community-check self-test: repo refused {repo_problems}", file=sys.stderr
        )
        return 1
    with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
        workspace = pathlib.Path(temp)
        target = workspace / "replen-base"
        target.mkdir()
        problems = community_check.check_consistency(community_check.ROOT, workspace)
        if not any(problem.endswith("SECURITY.md: missing") for problem in problems):
            print(
                "community-check self-test: missing repo file not flagged",
                file=sys.stderr,
            )
            return 1
        for rel in community_check.CANONICAL_FILES:
            destination = target / rel
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes((community_check.ROOT / rel).read_bytes())
        (target / "SECURITY.md").write_text("tampered\n", encoding="utf-8")
        problems = community_check.check_consistency(community_check.ROOT, workspace)
        if not any("differs from umbrella" in problem for problem in problems):
            print("community-check self-test: drift not flagged", file=sys.stderr)
            return 1
    print("community-check self-test ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
