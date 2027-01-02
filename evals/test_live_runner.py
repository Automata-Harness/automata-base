#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Tests for the opt-in live eval runner, redaction and promotion."""

from __future__ import annotations

import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent
RUNNER = ROOT / "live_runner.py"


def write_runner(path: Path, secret: str, exit_code: int = 0) -> None:
    path.write_text(
        "#!/usr/bin/env python3\n"
        "import json, sys\n"
        f"print(json.dumps({{'ok': True, 'tokens': 42, 'cost_usd': 0.01, 'trace_id': 'trace-1', 'tool_actions': ['read']}}))\n"
        f"print('debug {secret} redaction canary', file=sys.stderr)\n"
        f"sys.exit({exit_code})\n"
    )
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


def matrix_text(secret_env: str, max_cost: float = 1.0) -> str:
    return f"""schema_version = 1
budget_cap_usd = 5.0
timeout_seconds = 10
retention_days = 30

[[cells]]
id = "fixture-cell"
provider = "fixture"
model = "fixture-model"
effort = "low"
secret_env = "{secret_env}"
max_tokens = 1000
max_cost_usd = {max_cost}
timeout_ms = 5000
prompt = "return ok"
quirks = ["fixture"]
"""


class LiveRunnerTests(unittest.TestCase):
    def test_live_run_redacts_secrets_and_promotes_approved_fixture(self) -> None:
        secret = "sk-canary-live-secret-0123456789"
        with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
            root = Path(temp)
            fake = root / "fake-replen"
            write_runner(fake, secret)
            matrix = root / "matrix.toml"
            matrix.write_text(matrix_text("TEST_LIVE_KEY"))
            out = root / "out"
            env = {**os.environ, "TEST_LIVE_KEY": secret}
            result = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--matrix",
                    str(matrix),
                    "--runner",
                    str(fake),
                    "--out",
                    str(out),
                    "--baseline",
                    str(ROOT / "mock_baseline.json"),
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            report = json.loads((out / "report.json").read_text())
            cell = report["cells"][0]
            self.assertEqual(cell["status"], "pass")
            self.assertEqual(cell["tokens"], 42)
            self.assertEqual(cell["cost_usd"], 0.01)
            self.assertEqual(cell["tool_actions"], ["read"])
            self.assertIn("baseline_comparison", report)
            for path in out.rglob("*"):
                if path.is_file():
                    self.assertNotIn(secret, path.read_text(errors="ignore"), path)
                    self.assertNotIn("sk-canary", path.read_text(errors="ignore"), path)
            self.assertTrue((out / "checksums.sha256").is_file())
            self.assertTrue((out / "retention.json").is_file())
            fixture = root / "fixture.json"
            approval = root / "approval.json"
            promoted = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--promote-report",
                    str(out / "report.json"),
                    "--cell",
                    "fixture-cell",
                    "--approver",
                    "owner@example.test",
                    "--out-fixture",
                    str(fixture),
                    "--approval-record",
                    str(approval),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(promoted.returncode, 0, promoted.stderr)
            self.assertEqual(approval.stat().st_mode & 0o777, 0o600)
            validated = subprocess.run(
                [sys.executable, str(RUNNER), "--validate-fixture", str(fixture)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(validated.returncode, 0, validated.stderr)
            parsed = json.loads(validated.stdout)
            self.assertTrue(parsed["valid"])
            self.assertEqual(parsed["approver"], "owner@example.test")
            self.assertEqual(parsed["quirks"], ["fixture"])

    def test_missing_secret_skips_non_green_and_failed_cell_cannot_promote(
        self,
    ) -> None:
        secret = "sk-canary-fail-0123456789"
        with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
            root = Path(temp)
            fake = root / "fake-replen"
            write_runner(fake, secret, exit_code=1)
            matrix = root / "matrix.toml"
            matrix.write_text(matrix_text("MISSING_LIVE_KEY"))
            out = root / "skip"
            env = {
                key: value
                for key, value in os.environ.items()
                if key != "MISSING_LIVE_KEY"
            }
            skipped = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--matrix",
                    str(matrix),
                    "--runner",
                    str(fake),
                    "--out",
                    str(out),
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(skipped.returncode, 2, skipped.stderr)
            report = json.loads((out / "report.json").read_text())
            self.assertEqual(report["cells"][0]["status"], "skipped_missing_secret")
            self.assertFalse(report["cells"][0]["passed"])
            failed_out = root / "failed"
            failed = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--matrix",
                    str(matrix),
                    "--runner",
                    str(fake),
                    "--out",
                    str(failed_out),
                ],
                env={**env, "MISSING_LIVE_KEY": secret},
                capture_output=True,
                text=True,
            )
            self.assertEqual(failed.returncode, 1, failed.stderr)
            promote = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--promote-report",
                    str(failed_out / "report.json"),
                    "--cell",
                    "fixture-cell",
                    "--approver",
                    "owner@example.test",
                    "--out-fixture",
                    str(root / "bad.json"),
                    "--approval-record",
                    str(root / "bad.approval"),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(promote.returncode, 1)
            write_runner(fake, secret, exit_code=0)
            matrix.write_text(matrix_text("TEST_LIVE_KEY", max_cost=0.001))
            capped = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--matrix",
                    str(matrix),
                    "--runner",
                    str(fake),
                    "--out",
                    str(root / "cap"),
                ],
                env={**env, "TEST_LIVE_KEY": secret},
                capture_output=True,
                text=True,
            )
            self.assertTrue(
                (root / "cap/report.json").exists(), capped.stderr + capped.stdout
            )
            self.assertEqual(capped.returncode, 1, capped.stderr)
            cap_report = json.loads((root / "cap/report.json").read_text())
            self.assertEqual(cap_report["cells"][0]["reason"], "cost_cap_exceeded")


if __name__ == "__main__":
    unittest.main()
