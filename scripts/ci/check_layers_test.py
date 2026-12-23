#!/usr/bin/env python3
"""Self-test for check_layers: a forbidden facade dependency reds."""

from __future__ import annotations

import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_layers as gate


def fixture(root: pathlib.Path, facade_dep: str) -> None:
    """Create a minimal facade repository fixture."""
    (root / "crates").mkdir(parents=True, exist_ok=True)
    (root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/*"]\n')
    facade = root / "crates" / "automata-base"
    facade.mkdir(parents=True)
    (facade / "Cargo.toml").write_text(
        f'[package]\nname = "automata-base"\n[dependencies]\n{facade_dep} = {{ path = "../x" }}\n'
    )


def main() -> int:
    """Run the self-test cases."""
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        clean = root / "clean"
        clean.mkdir()
        fixture(clean, "automata-core")
        if gate.check_repo(clean):
            print("self-test failed: clean fixture refused", file=sys.stderr)
            return 1
        bad = root / "bad"
        bad.mkdir()
        fixture(bad, "automata-ui")
        problems = gate.check_repo(bad)
        if not any("forbidden" in problem for problem in problems):
            print("self-test failed: forbidden dependency accepted", file=sys.stderr)
            return 1
    print("check_layers self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
