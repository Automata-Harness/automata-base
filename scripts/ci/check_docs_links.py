#!/usr/bin/env python3
"""Validate local relative Markdown links in docs and README files."""

from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
LINK = re.compile(r"\[[^\]]*\]\(([^)#][^)]*)")


def check(root: pathlib.Path) -> list[str]:
    """Return broken relative markdown links."""
    problems: list[str] = []
    documents = [root / "README.md", *sorted((root / "docs").rglob("*.md"))]
    for document in documents:
        if not document.is_file():
            continue
        for match in LINK.finditer(document.read_text(encoding="utf-8")):
            target = match.group(1).split("#", 1)[0].strip()
            if not target or "://" in target or target.startswith(("mailto:", "/")):
                continue
            resolved = (document.parent / target).resolve()
            if not resolved.exists():
                problems.append(f"{document.relative_to(root)}: broken link {target}")
    return problems


def main() -> int:
    """Run the local docs link check."""
    problems = check(ROOT)
    if problems:
        for problem in problems:
            print(f"docs-links: {problem}", file=sys.stderr)
        return 1
    print("docs-links: local links resolve")
    return 0


if __name__ == "__main__":
    sys.exit(main())
