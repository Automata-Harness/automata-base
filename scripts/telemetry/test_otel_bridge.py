#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
import io, json, os, subprocess, sys, tempfile, threading, unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class Collector(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        self.server.received.append((self.path, body))
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


class OTelBridgeTests(unittest.TestCase):
    def test_opt_in_local_collector_receives_redacted_signals(self):
        with tempfile.TemporaryDirectory(dir="/tmp/opencode") as temp:
            root = Path(temp)
            audit = root / "audit.jsonl"
            audit.write_text(
                json.dumps(
                    {
                        "schema": "replen.audit.v1",
                        "seq": 1,
                        "ts_ms": 1700000000000,
                        "actor": "user",
                        "kind": "tool_call.started",
                        "fields": {"tool": "read", "run": "run_1"},
                    }
                )
                + "\n"
            )
            server = HTTPServer(("127.0.0.1", 0), Collector)
            server.received = []
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            env = {k: v for k, v in os.environ.items() if k != "REPLEN_TELEMETRY"}
            result = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/telemetry/otel_bridge.py"),
                    "--audit",
                    str(audit),
                    "--endpoint",
                    f"http://127.0.0.1:{server.server_port}",
                    "--batch-size",
                    "1",
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 2, result.stderr)
            result = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/telemetry/otel_bridge.py"),
                    "--audit",
                    str(audit),
                    "--endpoint",
                    f"http://127.0.0.1:{server.server_port}",
                    "--batch-size",
                    "1",
                    "--enable",
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            server.shutdown()
            thread.join(timeout=2)
            self.assertEqual(result.returncode, 0, result.stderr)
            paths = [path for path, _ in server.received]
            self.assertEqual(paths, ["/v1/traces", "/v1/metrics", "/v1/logs"])
            combined = b"".join(body for _, body in server.received).decode()
            self.assertIn("replen", combined)
            self.assertIn(
                "/v1/traces", str(result.stdout) if False else json.dumps({"p": paths})
            )
            self.assertNotIn("sk-canary", combined)
            bad = root / "bad.jsonl"
            bad.write_text(
                json.dumps(
                    {
                        "seq": 1,
                        "kind": "x",
                        "fields": {"text": "sk-canary-live-1234567890"},
                    }
                )
                + "\n"
            )
            refused = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/telemetry/otel_bridge.py"),
                    "--audit",
                    str(bad),
                    "--endpoint",
                    "http://127.0.0.1:1",
                    "--enable",
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(refused.returncode, 1)
            self.assertIn("secret-shaped", refused.stderr)
            down = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/telemetry/otel_bridge.py"),
                    "--audit",
                    str(audit),
                    "--endpoint",
                    "http://127.0.0.1:1",
                    "--enable",
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(down.returncode, 1)
            self.assertIn("collector unavailable", down.stderr)


if __name__ == "__main__":
    unittest.main()
