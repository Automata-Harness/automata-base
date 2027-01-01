#!/usr/bin/env python3
"""Write a commit message file that the project's checker accepts.

Usage:
    python3 scripts/commitmsg.py OUT.txt "subject" <<'BODY'
    body lines, any length, wrapped at 80 on word boundaries
    BODY

Why this exists: `scripts/check-commit-msg` refuses a body line over 80
characters, and a coordinator writing prose by hand hits that limit most times.
The cost is not the error, it is the turn spent re-wrapping. This wraps once, on
word boundaries, and leaves the subject alone so the 72-character rule still
fails loudly when the subject itself is too long.
"""

from __future__ import annotations

import sys
from pathlib import Path

WIDTH = 80
# `main` takes the output path and the subject, and nothing else.
USAGE_ARGS = 2


def wrap(text: str) -> list[str]:
    """Wrap `text` at `WIDTH` on word boundaries, one paragraph per line."""
    out: list[str] = []
    for paragraph in text.split("\n"):
        if not paragraph.strip():
            out.append("")
            continue
        line = ""
        for word in paragraph.split():
            if not line:
                line = word
            elif len(line) + 1 + len(word) <= WIDTH:
                line += " " + word
            else:
                out.append(line)
                line = word
        if line:
            out.append(line)
    return out


def main(argv: list[str]) -> int:
    """Write the message file `argv[0]` from the subject and stdin, and the code."""
    if len(argv) < USAGE_ARGS:
        print(__doc__, file=sys.stderr)
        return 2
    path = Path(argv[0])
    subject = argv[1]
    body = sys.stdin.read()

    lines = [subject]
    if body.strip():
        lines.append("")
        lines.extend(wrap(body.rstrip("\n")))
    # A trailing blank line is not part of the message.
    while lines and not lines[-1]:
        lines.pop()
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
