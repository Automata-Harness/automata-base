#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
import importlib.util, subprocess, sys, tempfile, unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location(
    "chaos_fuzz", ROOT / "scripts/faults/chaos_fuzz.py"
)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)


class ChaosFuzzUnitTests(unittest.TestCase):
    def test_mutated_frames_are_deterministic_and_bounded(self):
        first = mod.mutated_frames(seed=4242, count=24)
        second = mod.mutated_frames(seed=4242, count=24)
        self.assertEqual(first, second)
        self.assertEqual(len(first), 24)
        self.assertTrue(all(isinstance(frame, bytes) for frame in first))
        self.assertTrue(any(b"\x00" in frame or b"\xff" in frame for frame in first))

    def test_missing_binary_is_explicit_skip_not_green(self):
        with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
            result = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/faults/chaos_fuzz.py"),
                    "--replen",
                    str(Path(temp) / "missing"),
                    "--daemon",
                    str(Path(temp) / "missing-daemon"),
                    "--web",
                    str(Path(temp) / "missing-web"),
                    "--out",
                    str(Path(temp) / "out"),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn("missing", result.stderr)


if __name__ == "__main__":
    unittest.main()
