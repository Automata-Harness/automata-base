#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-test for the documented JSON example validator."""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_docs_examples as gate


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        directory = root / "examples" / "automations"
        directory.mkdir(parents=True)
        record = {
            "id": "demo",
            "name": "Demo",
            "enabled": True,
            "trigger": {"type": "manual"},
            "action": {"type": "prompt", "text": "hello"},
            "catch_up": "skip",
            "policy": {"on_failure": "keep"},
        }
        (directory / "demo.json").write_text(json.dumps(record), encoding="utf-8")
        if gate.check(root):
            print("docs examples self-test: valid example refused", file=sys.stderr)
            return 1
        record["trigger"] = {"type": "bogus"}
        (directory / "demo.json").write_text(json.dumps(record), encoding="utf-8")
        if not gate.check(root):
            print("docs examples self-test: invalid trigger accepted", file=sys.stderr)
            return 1
    print("check_docs_examples self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
