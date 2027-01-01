#!/usr/bin/env python3
"""Self-test for manifest contracts: bad entry and target fixtures fail."""

from __future__ import annotations

import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_contracts as gate


def main() -> int:
    if gate.parse_targets(["tui", "web"]) != ["tui", "web"]:
        print("contract self-test: valid targets refused", file=sys.stderr)
        return 1
    for bad in ([], ["cli"], ["tui", "tui"], "some"):
        if gate.parse_targets(bad) is not None:
            print(f"contract self-test: bad targets accepted {bad!r}", file=sys.stderr)
            return 1
    with tempfile.TemporaryDirectory() as tmp:
        package = pathlib.Path(tmp)
        (package / "tool.py").write_text("def run() -> None:\n    pass\n")
        if gate.resolve_entry(package, "tool:run") is not None:
            print("contract self-test: valid entry refused", file=sys.stderr)
            return 1
        if gate.resolve_entry(package, "tool:missing") is None:
            print("contract self-test: missing attribute accepted", file=sys.stderr)
            return 1
        plugin_dir = package / "goal"
        plugin_dir.mkdir()
        manifest = plugin_dir / "plugin.toml"
        manifest.write_text(
            'name = "replen-goal"\n'
            'version = "0.1.0"\n'
            'entry = "replen-plugin-goal"\n'
            "capabilities = []\n"
        )
        if gate.check_plugin(manifest, "goal") != []:
            print("contract self-test: canonical plugin name refused", file=sys.stderr)
            return 1
        manifest.write_text(
            'name = "goal"\n'
            'version = "0.1.0"\n'
            'entry = "replen-plugin-goal"\n'
            "capabilities = []\n"
        )
        if not gate.check_plugin(manifest, "goal"):
            print("contract self-test: legacy plugin name accepted", file=sys.stderr)
            return 1
    print("check_contracts self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
