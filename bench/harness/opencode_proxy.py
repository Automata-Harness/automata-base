"""Tiny loopback proxy that adds OpenCode Go routing headers to OpenAI requests."""

from __future__ import annotations

import json
import os
import sqlite3
import threading
import time
import urllib.error
import urllib.request
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

OPENCODE_DB = Path(
    os.environ.get("OPENCODE_DB", Path.home() / ".local/share/opencode/opencode.db")
)
UPSTREAM = "https://opencode.ai/inference/go/openai/v1"


def read_token() -> str:
    conn = sqlite3.connect(f"file:{OPENCODE_DB}?mode=ro", uri=True, timeout=5)
    try:
        row = conn.execute(
            "SELECT value FROM credential WHERE integration_id = 'opencode' AND active = 1 "
            "ORDER BY time_updated DESC LIMIT 1"
        ).fetchone()
    finally:
        conn.close()
    if row is None:
        raise RuntimeError("no active OpenCode credential")
    value = json.loads(str(row[0]))
    token = str(value.get("access", ""))
    expires = value.get("expires")
    if not token:
        raise RuntimeError("OpenCode credential has no access token")
    if isinstance(expires, (int, float)) and expires < time.time() * 1000:
        raise RuntimeError("OpenCode access token expired")
    return token


class _Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    session_id = "ses_" + uuid.uuid4().hex

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        return

    def _forward(self) -> None:
        length = int(self.headers.get("Content-Length", "0") or "0")
        body = self.rfile.read(length) if length else b""
        path = self.path
        while path.startswith("/v1/"):
            path = path[3:]
        if path == "/v1":
            path = ""
        upstream = UPSTREAM + path
        headers = {
            "Authorization": "Bearer " + read_token(),
            "Content-Type": self.headers.get("Content-Type", "application/json"),
            "Accept": self.headers.get("Accept", "application/json"),
            "User-Agent": "opencode/2.6.6",
            "x-opencode-session": self.session_id,
        }
        request = urllib.request.Request(
            upstream,
            data=body if self.command != "GET" else None,
            headers=headers,
            method=self.command,
        )
        try:
            with urllib.request.urlopen(request, timeout=300) as response:
                payload = response.read()
                status = response.status
                content_type = response.headers.get("Content-Type", "application/json")
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(payload)
        except urllib.error.HTTPError as error:
            payload = error.read()
            self.send_response(error.code)
            self.send_header(
                "Content-Type", error.headers.get("Content-Type", "application/json")
            )
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(payload)
        except Exception as error:  # noqa: BLE001
            payload = json.dumps(
                {"error": {"message": f"proxy error: {error}"}}
            ).encode()
            self.send_response(502)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(payload)

    def do_POST(self) -> None:  # noqa: N802
        self._forward()

    def do_GET(self) -> None:  # noqa: N802
        self._forward()


class OpenCodeProxy:
    def __init__(self) -> None:
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        host, port = self.server.server_address[:2]
        return f"http://{host}:{port}/v1"

    def start(self) -> None:
        self.thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()
