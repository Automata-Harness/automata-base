#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
import json, subprocess, sys, tempfile, unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class BenchToolsTests(unittest.TestCase):
    def test_spot_check_baseline(self):
        result = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/bench/spot_check.py"),
                str(ROOT / "fixtures/bench/baseline.txt"),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        data = json.loads(result.stdout)
        self.assertTrue(data["consistent"])
        self.assertEqual(data["computed"]["pass_rate"], "6/6")

    def test_manifest_validation_refuses_unpinned(self):
        good = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/bench/public_bench.py"),
                str(ROOT / "bench/public/terminal-bench-smoke.toml"),
                "--dry-run",
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(good.returncode, 0, good.stderr)
        plan = json.loads(good.stdout)
        self.assertEqual(plan["suite"], "terminal-bench")
        self.assertEqual(len(plan["selected_tasks"]), 2)
        with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
            bad = Path(temp) / "bad.toml"
            bad.write_text(
                (ROOT / "bench/public/terminal-bench-smoke.toml")
                .read_text()
                .replace("sha256:0000", "sha256:bad")
            )
            refused = subprocess.run(
                [sys.executable, str(ROOT / "scripts/bench/public_bench.py"), str(bad)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(refused.returncode, 1)
            self.assertIn("image_digest", refused.stderr)


if __name__ == "__main__":
    unittest.main()
