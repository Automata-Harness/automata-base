#!/usr/bin/env python3
"""Self-test for check_ci_config: unpinned action and pull_request_target fail."""

from __future__ import annotations
import pathlib, sys, tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_ci_config as c


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        wf = root / ".github/workflows/ci.yml"
        wf.parent.mkdir(parents=True)
        wf.write_text(
            "name: CI\non: pull_request_target\npermissions: {}\njobs:\n  ci-required:\n    timeout-minutes: 5\n    runs-on: ubuntu-24.04\n    steps:\n      - uses: actions/checkout@v4\n"
        )
        problems = c.check_workflow(wf)
        text = "\n".join(problems)
        if "pull_request_target" not in text or "not pinned" not in text:
            print("self-test failed:", problems, file=sys.stderr)
            return 1
        wf.write_text(
            "name: CI\non:\n  pull_request:\n  merge_group:\n  push:\npermissions: {}\njobs:\n  ci-required:\n    if: always()\n    timeout-minutes: 5\n    runs-on: ubuntu-24.04\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n"
        )
        if c.check_workflow(wf):
            print("self-test failed: clean workflow refused", file=sys.stderr)
            return 1
    print("ci-config self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
