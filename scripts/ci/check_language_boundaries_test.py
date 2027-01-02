#!/usr/bin/env python3
"""Self-test for the 14-repository boundary audit."""

from __future__ import annotations

import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_language_boundaries as gate

LIB_DEPS = {
    "replen-daemon": [("replen-base", "../replen-base")],
    "replen-ui-web": [("replen-base", "../replen-base")],
    "replen-tui-lib": [("replen-base", "../replen-base")],
    "replen-gui-lib": [("replen-base", "../replen-base")],
}
BIN_DEPS = {
    "replen-cli": [("replen-daemon", "../replen-daemon")],
    "replend": [("replen-daemon", "../replen-daemon")],
    "replen-web": [("replen-daemon", "../replen-daemon")],
    "replen-tui": [("replen-tui-lib", "../replen-tui-lib")],
    "replen-tui-mcp": [("replen-tui-lib", "../replen-tui-lib")],
    "replen-gui": [("replen-gui-lib", "../replen-gui-lib")],
    "replen-coord": [("replen-base", "../replen-base")],
    "replen-bench": [("replen-base", "../replen-base")],
    "replen-sandbox-exec": [],
}


def deps_text(deps: list[tuple[str, str]]) -> str:
    return "".join(
        f'{name} = {{ version = "0.1.0", path = "{path}" }}\n' for name, path in deps
    )


def fixture(root: pathlib.Path) -> None:
    (root / "src").mkdir(parents=True)
    (root / "src/lib.rs").write_text("")
    (root / "Cargo.toml").write_text(
        '[package]\nname = "replen-base"\npublish = true\n'
        '[features]\nui = []\nmcp = ["ui"]\nfull = ["ui", "mcp"]\n'
    )
    (root / ".gitmodules").write_text(
        "".join(
            f'[submodule "x"]\n\tpath = {path}\n\turl = ../x.git\n\tbranch = dev\n'
            for path in gate.SUBMODULE_PATHS
        )
    )
    for rel in gate.SUBMODULE_PATHS:
        directory = root / rel
        directory.mkdir(parents=True, exist_ok=True)
    (root / "components/replen-base").symlink_to("..")
    for name, deps in LIB_DEPS.items():
        repo = root / "components" / name
        (repo / "src").mkdir(parents=True)
        (repo / "src/lib.rs").write_text("")
        publish = "true" if name == "replen-daemon" else "false"
        (repo / "Cargo.toml").write_text(
            f'[package]\nname = "{name}"\npublish = {publish}\n'
            f"[dependencies]\n{deps_text(deps)}"
        )
    for name, deps in BIN_DEPS.items():
        repo = root / "components" / name
        (repo / "src").mkdir(parents=True)
        (repo / "src/main.rs").write_text("fn main() {}\n")
        binary = "replen" if name == "replen-cli" else name
        (repo / "Cargo.toml").write_text(
            f'[package]\nname = "{name}"\npublish = false\n'
            f'[[bin]]\nname = "{binary}"\npath = "src/main.rs"\n'
            f"[dependencies]\n{deps_text(deps)}"
        )


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        clean = pathlib.Path(tmp) / "clean"
        fixture(clean)
        problems = gate.check_root(clean)
        if problems:
            print(
                f"boundary self-test failed: clean fixture refused: {problems}",
                file=sys.stderr,
            )
            return 1
        bad = pathlib.Path(tmp) / "bad-publish"
        fixture(bad)
        manifest = bad / "components/replen-tui-lib/Cargo.toml"
        manifest.write_text(
            manifest.read_text().replace("publish = false", "publish = true")
        )
        if not any("publish must be False" in p for p in gate.check_root(bad)):
            print(
                "boundary self-test failed: published UI library accepted",
                file=sys.stderr,
            )
            return 1
        git_dep = pathlib.Path(tmp) / "git-dep"
        fixture(git_dep)
        manifest = git_dep / "components/replen-coord/Cargo.toml"
        manifest.write_text(
            manifest.read_text().replace(
                'replen-base = { version = "0.1.0", path = "../replen-base" }',
                'replen-base = { git = "https://example.invalid/replen-base.git" }',
            )
        )
        if not any("git" in p for p in gate.check_root(git_dep)):
            print("boundary self-test failed: git dependency accepted", file=sys.stderr)
            return 1
        old = pathlib.Path(tmp) / "old-crates"
        fixture(old)
        (old / "crates").mkdir()
        if not any("crates/" in p for p in gate.check_root(old)):
            print(
                "boundary self-test failed: old crates directory accepted",
                file=sys.stderr,
            )
            return 1
        nested = pathlib.Path(tmp) / "nested"
        fixture(nested)
        (nested / "components/replen-daemon/nested").mkdir()
        (nested / "components/replen-daemon/nested/Cargo.toml").write_text("")
        if not any("nested Cargo manifests" in p for p in gate.check_root(nested)):
            print(
                "boundary self-test failed: nested manifest accepted", file=sys.stderr
            )
            return 1
    print("check_language_boundaries self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
