#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-test for generated docs site link and accessibility checks."""

from __future__ import annotations

import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_site
import check_site


def write_fixture(root: pathlib.Path) -> None:
    (root / "docs").mkdir(parents=True)
    (root / "README.md").write_text(
        "# Demo\n\nRead [guide](docs/guide.md#details).\n", encoding="utf-8"
    )
    (root / "docs/guide.md").write_text(
        "# Guide\n\n## Details\n\nBack to [overview](../README.md).\n",
        encoding="utf-8",
    )


def main() -> int:
    with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
        root = pathlib.Path(temp) / "repo"
        root.mkdir()
        write_fixture(root)
        site = pathlib.Path(temp) / "site"
        build_site.build_docs(root, site, ("stable", "next"))
        problems = check_site.check_site(site, ("stable", "next"))
        if problems:
            print(
                f"check_site self-test: clean site refused {problems}", file=sys.stderr
            )
            return 1
        target = site / "next" / "docs" / "guide.html"
        target.write_text(
            target.read_text(encoding="utf-8").replace(
                "</article>", '<a href="missing.html">bad</a></article>'
            ),
            encoding="utf-8",
        )
        if not check_site.check_site(site, ("stable", "next")):
            print("check_site self-test: broken link accepted", file=sys.stderr)
            return 1
    print("check_site self-test ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
