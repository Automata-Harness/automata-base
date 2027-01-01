#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-24 check the generated terminal prompt and tool-description snapshot."""

from __future__ import annotations

import os
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SNAPSHOT = ROOT / "docs" / "references" / "terminal-prompt.md"
HEADER = "# Terminal prompt snapshot\n\nGenerated from replen_runtime.replen_api.prompt_text(); do not edit.\n\n"
REQUIRED = (
    "Implicit defaults",
    "Explicit non-implicit rules",
    "replen.terminal.run",
    "replen.fs.edit",
    "replen.git.repo_info",
    "auto-subscribes",
    "Host tool call ids provide idempotency",
)


def load_runtime() -> None:
    """Put the pinned base Python runtime first on sys.path."""
    candidates: list[pathlib.Path] = []
    env = os.environ.get("REPLEN_BASE_PYTHON")
    if env:
        candidates.append(pathlib.Path(env))
    candidates.extend(
        [
            ROOT / "components" / "base" / "python",
            ROOT.parent / "replen-base" / "python",
        ]
    )
    for path in candidates:
        if (path / "replen_runtime" / "replen_api.py").is_file():
            sys.path.insert(0, str(path))
            return
    raise SystemExit("cannot locate replen-base Python runtime")


def expected_snapshot() -> str:
    """Build the generated prompt snapshot text."""
    load_runtime()
    from replen_runtime.replen_api import prompt_text

    return HEADER + prompt_text() + "\n"


def check() -> list[str]:
    """Return snapshot drift and stale-name problems."""
    problems: list[str] = []
    if not SNAPSHOT.is_file():
        return [f"missing {SNAPSHOT.relative_to(ROOT)}"]
    actual = SNAPSHOT.read_text(encoding="utf-8")
    expected = expected_snapshot()
    if actual != expected:
        problems.append(
            "terminal-prompt snapshot is stale; regenerate with python3 scripts/ci/check_terminal_prompt_snapshot.py --write"
        )
    for stale in ("tools.", "rrepl"):
        if stale in actual:
            problems.append(f"stale name {stale!r} in terminal prompt snapshot")
    for needle in REQUIRED:
        if needle not in actual:
            problems.append(f"missing implicit-contract marker {needle!r}")
    return problems


def main() -> int:
    """Check or write the generated prompt snapshot."""
    if "--write" in sys.argv[1:]:
        SNAPSHOT.parent.mkdir(parents=True, exist_ok=True)
        SNAPSHOT.write_text(expected_snapshot(), encoding="utf-8")
        print(f"terminal-prompt: wrote {SNAPSHOT.relative_to(ROOT)}")
        return 0
    problems = check()
    if problems:
        for problem in problems:
            print(f"terminal-prompt: {problem}", file=sys.stderr)
        return 1
    print("terminal-prompt: snapshot matches canonical registry and implicit contract")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
