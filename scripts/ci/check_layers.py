#!/usr/bin/env python3
"""Verify the headless facade stays free of UI, daemon and adapter crates."""

from __future__ import annotations

import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]
FORBIDDEN = (
    "automata-ui",
    "automata-app",
    "automata-evals",
    "automata-cli",
    "automata-daemon",
    "automata-web",
    "automata-ui-web",
    "automata-tui",
    "automata-tui-mcp",
    "automata-gui",
)


def check_repo(root: pathlib.Path) -> list[str]:
    """Return every facade layer violation in one repository."""
    manifest = root / "crates" / "automata-base" / "Cargo.toml"
    if not manifest.is_file():
        return ["crates/automata-base/Cargo.toml missing"]
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    problems: list[str] = []
    problems.extend(
        f"facade depends on forbidden crate: {dep}"
        for dep in data.get("dependencies", {})
        if dep in FORBIDDEN
    )
    base_ws = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    members = base_ws.get("workspace", {}).get("members", [])
    if members != ["crates/*"]:
        problems.append(f"base workspace members should be crates/*, got {members!r}")
    # Every unsafe declaration must stay forbidden; exactly one crate exempts
    # itself for syscalls.
    exemptions = []
    for source in sorted((root / "crates").glob("*/src/*.rs")):
        text = source.read_text(encoding="utf-8")
        if re.search(r"#!\[allow\(unsafe_code\)\]", text):
            exemptions.append(source.parent.parent.name)
    if [name for name in exemptions if name != "automata-sandbox-exec"]:
        problems.append(f"unexpected unsafe exemption: {exemptions}")
    return problems


def main() -> int:
    """Run the layer gate."""
    problems = check_repo(ROOT)
    if problems:
        for problem in problems:
            print(f"layers: {problem}", file=sys.stderr)
        return 1
    print("layers: headless facade and unsafe exemption are clean")
    return 0


if __name__ == "__main__":
    sys.exit(main())
