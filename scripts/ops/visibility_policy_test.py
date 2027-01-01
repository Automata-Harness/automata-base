#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-test for the per-repository visibility policy."""

from __future__ import annotations

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import visibility_policy as policy


def clean() -> dict[str, str]:
    """Return a small policy that is expected to pass."""
    return {"replen": "public", "replen-staging": "private"}


def check(name: str, problems: list[str], expected: int) -> int:
    """Fail when the problem count differs from expected."""
    if len(problems) != expected:
        print(f"visibility-policy self-test: {name}: {problems}", file=sys.stderr)
        return 1
    return 0


def main() -> int:
    """Run the policy cases."""
    expected = clean()
    if check("clean", policy.evaluate(expected, dict(expected)), 0):
        return 1
    drifted = dict(expected)
    drifted["replen"] = "private"
    if check("visibility drift", policy.evaluate(expected, drifted), 1):
        return 1
    missing = dict(expected)
    del missing["replen"]
    if check("missing repository", policy.evaluate(expected, missing), 1):
        return 1
    extra = dict(expected)
    extra["replen-extra"] = "public"
    if check("unexpected repository", policy.evaluate(expected, extra), 1):
        return 1
    normalized = policy.normalize([{"name": "replen", "isPrivate": False}])
    if normalized != {"replen": "public"}:
        print("visibility-policy self-test: normalize failed", file=sys.stderr)
        return 1
    loaded = policy.load_policy()
    if len(loaded) != 14 or list(loaded.values()).count("public") != 13:
        print("visibility-policy self-test: ops/visibility.toml shape", file=sys.stderr)
        return 1
    print("visibility-policy self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
