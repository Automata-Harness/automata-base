#!/usr/bin/env python3
"""Self-test for the local docs link checker."""

from __future__ import annotations

import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_docs_links as gate


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        (root / "docs").mkdir()
        (root / "README.md").write_text("[ok](docs/guide.md)\n")
        (root / "docs/guide.md").write_text("# Guide\n")
        if gate.check(root):
            print("docs link self-test: valid links refused", file=sys.stderr)
            return 1
        (root / "README.md").write_text("[broken](docs/missing.md)\n")
        if not gate.check(root):
            print("docs link self-test: broken link accepted", file=sys.stderr)
            return 1
    print("check_docs_links self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
