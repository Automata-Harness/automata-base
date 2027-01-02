#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
import importlib.util, tempfile, threading, unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location(
    "usage_budget", ROOT / "scripts/budget/usage_budget.py"
)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)


class UsageBudgetTests(unittest.TestCase):
    def test_concurrent_reservations_prevent_overspend_and_refund_settle(self):
        with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
            ledger = mod.Ledger(Path(temp) / "usage.json")
            ledger.set_budget("workspace", 100, soft=0.5)
            results = []

            def worker(i):
                try:
                    ledger.reserve(f"r{i}", "workspace", 30, "openai", "m")
                    results.append(f"r{i}")
                except PermissionError:
                    pass

            threads = [threading.Thread(target=worker, args=(i,)) for i in range(6)]
            [t.start() for t in threads]
            [t.join() for t in threads]
            self.assertEqual(len(results), 3)
            summary = ledger.summary()
            active = sorted(summary["reservations"], key=lambda r: r["scope"])
            ids = sorted(results)
            ledger.settle(ids[0], actual=20)
            ledger.refund(ids[1])
            ledger.settle(ids[2], cost_unknown=True)
            summary = ledger.summary()
            self.assertEqual(summary["scopes"]["workspace"]["spent"], 20.0)
            self.assertEqual(summary["scopes"]["workspace"]["reserved"], 0.0)
            self.assertEqual(summary["unknown_cost_calls"], 1)
            self.assertTrue(summary["alerts"])
            self.assertTrue(ledger.check_rate("model", 2, 60, now=1000)["allowed"])
            self.assertTrue(ledger.check_rate("model", 2, 60, now=1001)["allowed"])
            denied = ledger.check_rate("model", 2, 60, now=1002)
            self.assertFalse(denied["allowed"])


if __name__ == "__main__":
    unittest.main()
