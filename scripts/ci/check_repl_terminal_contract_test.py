#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-test for the REPL terminal contract checker."""

from __future__ import annotations

import argparse
import json
import pathlib
import shutil
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_repl_terminal_contract as gate

ROOT = pathlib.Path(__file__).resolve().parents[2]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        (root / "docs").mkdir()
        shutil.copy2(
            ROOT / "docs" / "repl-terminals.md", root / "docs" / "repl-terminals.md"
        )
        shutil.copytree(ROOT / gate.FIXTURES, root / gate.FIXTURES)
        command_data = json.loads(
            (root / gate.FIXTURES / "commands.json").read_text(encoding="utf-8")
        )
        for entry in command_data["commands"]:
            target = root / entry["path"]
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("# stub\n", encoding="utf-8")
        valid = gate.check(root, run_discovery=False)
        if valid:
            print(
                "repl terminal contract self-test: valid fixture refused",
                file=sys.stderr,
            )
            for problem in valid:
                print(problem, file=sys.stderr)
            return 1

        tools_path = root / gate.FIXTURES / "tools.json"
        tools = json.loads(tools_path.read_text(encoding="utf-8"))
        tools["tools"][0]["python_tool"] = "tools.terminal.create"
        tools_path.write_text(json.dumps(tools), encoding="utf-8")
        if not gate.check(root, run_discovery=False):
            print(
                "repl terminal contract self-test: bad tool mapping accepted",
                file=sys.stderr,
            )
            return 1
        tools["tools"][0]["python_tool"] = "replen.terminal.create"
        tools_path.write_text(json.dumps(tools), encoding="utf-8")

        example_path = root / gate.FIXTURES / "examples" / "run-ok.json"
        example = json.loads(example_path.read_text(encoding="utf-8"))
        example["state"] = "bogus"
        example_path.write_text(json.dumps(example), encoding="utf-8")
        if not gate.check(root, run_discovery=False):
            print(
                "repl terminal contract self-test: bad run state accepted",
                file=sys.stderr,
            )
            return 1

        command_path = root / gate.FIXTURES / "commands.json"
        commands = json.loads(command_path.read_text(encoding="utf-8"))
        commands["commands"][0]["path"] = "missing-script.py"
        command_path.write_text(json.dumps(commands), encoding="utf-8")
        if not gate.check(root, run_discovery=False):
            print(
                "repl terminal contract self-test: missing command path accepted",
                file=sys.stderr,
            )
            return 1
    print("check_repl_terminal_contract self-test ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
