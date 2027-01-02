#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-24 documentation consistency check for generationed hot reload."""

from __future__ import annotations

import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
DOC = ROOT / "docs" / "hot-reload.md"
REQUIRED_TOPICS = (
    "config.changed",
    "providers.changed",
    "permissions.changed",
    "config.diagnostic",
    "provider swap",
    "Go plugin",
    "REPL-Tool",
    "environment profile",
    "nix-shell",
    "permission tightening",
    "failed",
    "startup-only",
    "generation-aware",
    "never mutates a live",
)
REQUIRED_PATHS = (
    "components/replen-daemon",
    "src/replen-config",
    "components/replen-ui-web/tests/web/run.mjs",
    "components/replen-tui/tests/tui/mcp_terminal.py",
    "scripts/e2e/terminal_e2e.sh",
)
REQUIRED_TESTS = (
    "generation::tests::",
    "staged_reload",
    "test_repl_tools_generation.py",
    "test_environment_hot_reload_keeps_existing_terminal_environment",
    "test_reload_under_load_stress_covers_failure_swap_permissions_and_drain",
)


def check() -> list[str]:
    """Return missing topic/path/test references."""
    if not DOC.is_file():
        return [f"missing {DOC.relative_to(ROOT)}"]
    text = DOC.read_text(encoding="utf-8")
    problems = [
        f"hot-reload doc missing topic: {topic}"
        for topic in REQUIRED_TOPICS
        if topic not in text
    ]
    problems.extend(
        f"hot-reload doc missing path: {path}"
        for path in REQUIRED_PATHS
        if path not in text
    )
    problems.extend(
        f"hot-reload doc missing test: {test}"
        for test in REQUIRED_TESTS
        if test not in text
    )
    return problems


def main() -> int:
    """Exit 0 when the hot-reload documentation covers every required topic."""
    problems = check()
    if problems:
        for problem in problems:
            print(f"hot-reload-docs: {problem}", file=sys.stderr)
        return 1
    print("hot-reload-docs: topics, commands and test references covered")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
