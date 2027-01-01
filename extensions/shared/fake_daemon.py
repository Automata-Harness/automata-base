# SPDX-License-Identifier: MIT OR Apache-2.0
"""Shared fake Replen daemon for IDE client conformance tests.

Speaks the documented local JSON-RPC 1.1 protocol over a Unix socket. It is a
deterministic fixture: one fixture session, one prompt flow with a display diff,
tool messages, streaming deltas and a permission ask, plus an ask.asked variant
when the prompt contains ASK. It never holds or logs credentials.
"""

from __future__ import annotations

import argparse
import json
import os
import socket
import sys
from pathlib import Path
from typing import Any

SESSION = "sess_0000000000000000000000000a"
RUN = "run_01hzy00000000000000000000"
MAX_FRAME = 1024 * 1024


class Connection:
    def __init__(self, conn: socket.socket, log_path: Path | None) -> None:
        self.conn = conn
        self.file = conn.makefile("rwb", buffering=0)
        self.log_path = log_path
        self.seq = 0
        self.handshake = False
        self.run = RUN
        self.awaiting_permission: str | None = None
        self.awaiting_ask: str | None = None
        self.permission_action = "fs.write"
        self.permission_resource = "src/demo.py"

    def log(self, method: str, params: Any) -> None:
        if self.log_path is None:
            return
        with self.log_path.open("a", encoding="utf-8") as handle:
            handle.write(
                json.dumps({"method": method, "params": params}, sort_keys=True) + "\n"
            )

    def send(self, payload: dict[str, Any]) -> None:
        data = json.dumps(payload, separators=(",", ":")).encode("utf-8") + b"\n"
        self.file.write(data)
        self.file.flush()

    def reply(self, request_id: Any, result: Any) -> None:
        self.send({"jsonrpc": "2.0", "id": request_id, "result": result})

    def error(self, request_id: Any, code: str, message: str) -> None:
        self.send(
            {
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {
                    "code": -32600,
                    "message": message,
                    "data": {"code": code, "message": message},
                },
            }
        )

    def event(
        self, kind: str, data: dict[str, Any], *, session: str | None = SESSION
    ) -> None:
        self.seq += 1
        params: dict[str, Any] = {"seq": self.seq, "kind": kind, "data": data}
        if session is not None:
            params["session"] = session
        self.send({"jsonrpc": "2.0", "method": "event", "params": params})

    def emit_prompt_flow(self, text: str) -> None:
        self.run = RUN
        self.event(
            "prompt.submitted", {"run": self.run, "text": text, "origin": "user"}
        )
        self.event("run.started", {"run": self.run})
        if "ASK" in text:
            self.event(
                "ask.asked",
                {
                    "question": "ask_1",
                    "prompt": "Which option?",
                    "options": ["yes", "no"],
                    "run": self.run,
                },
            )
            self.awaiting_ask = "ask_1"
            return
        self.event(
            "display",
            {
                "run": self.run,
                "kind": "diff",
                "data": {
                    "path": "src/demo.py",
                    "created": False,
                    "hunks": [
                        {
                            "line": 3,
                            "removed": ["old = 1"],
                            "added": ["new = 2"],
                        }
                    ],
                },
                "origin": "daemon",
            },
        )
        self.event(
            "tool_call.started",
            {
                "run": self.run,
                "call": "call_1",
                "tool": "repl",
                "arguments": "print('hi')",
            },
        )
        self.event(
            "tool_call.finished",
            {
                "run": self.run,
                "call": "call_1",
                "tool": "repl",
                "ok": True,
                "summary": "cell-1 ok stdout=hi",
            },
        )
        self.event(
            "turn.delta",
            {"run": self.run, "call": 1, "attempt": 1, "text": "Working "},
        )
        self.event(
            "permission.asked",
            {
                "ask": "perm_1",
                "run": self.run,
                "action": self.permission_action,
                "resource": self.permission_resource,
                "timeout_ms": 120000,
                "options": ["once", "session", "workspace", "global", "deny"],
            },
        )
        self.awaiting_permission = "perm_1"

    def handle_permission_answer(self, request_id: Any, params: dict[str, Any]) -> None:
        ask = params.get("ask")
        answer = params.get("answer")
        if ask != self.awaiting_permission:
            self.error(request_id, "permission.unknown_ask", "ask is not pending")
            return
        if answer not in (
            "allow_once",
            "allow_session",
            "allow_workspace",
            "allow_global",
            "deny",
        ):
            self.error(
                request_id, "protocol.invalid_params", "invalid permission answer"
            )
            return
        self.reply(request_id, {"accepted": True})
        self.event(
            "permission.answered",
            {
                "ask": ask,
                "run": self.run,
                "action": self.permission_action,
                "resource": self.permission_resource,
                "allowed": answer != "deny",
                "answer": answer,
            },
        )
        self.event(
            "turn.delta", {"run": self.run, "call": 1, "attempt": 1, "text": "done"}
        )
        self.event(
            "run.finished",
            {
                "run": self.run,
                "stop": "stop.cancelled" if answer == "deny" else "stop.answer",
                "turns": 1,
                "tool_calls": 1,
                "weighted": 100,
            },
        )
        self.awaiting_permission = None

    def handle_ask_answer(self, request_id: Any, params: dict[str, Any]) -> None:
        question = params.get("question")
        answer = params.get("answer")
        if question != self.awaiting_ask:
            self.error(request_id, "ask.unknown", "question is not pending")
            return
        if not isinstance(answer, dict) or len(answer) != 1:
            self.error(
                request_id, "protocol.invalid_params", "answer must have one member"
            )
            return
        self.reply(request_id, {"accepted": True, "state": "answered", "answer": "yes"})
        self.event(
            "ask.answered",
            {
                "question": question,
                "state": "answered",
                "answer": "yes",
                "source": "owner",
            },
        )
        self.event(
            "run.finished",
            {
                "run": self.run,
                "stop": "stop.answer",
                "turns": 1,
                "tool_calls": 0,
                "weighted": 50,
            },
        )
        self.awaiting_ask = None

    def trust_view(self) -> dict[str, Any]:
        return {
            "workspace": "/fixture/workspace",
            "delta": [
                {
                    "artifact": "workflow:board",
                    "kind": "workflow",
                    "id": "board",
                    "path": ".replen/workflows/board.toml",
                    "hash": "abc123",
                    "risk": "carries 2 commands",
                    "state": "pending",
                }
            ],
            "refused": [],
            "restricted": {
                "workflows": True,
                "skills": False,
                "prompts": False,
                "servers": False,
                "plugins": False,
                "providers": False,
                "routes": False,
            },
            "pending": True,
            "expired": False,
            "timeout_ms": 120000,
            "expires_in_ms": 120000,
        }

    def handle(self, message: dict[str, Any]) -> bool:
        if message.get("jsonrpc") != "2.0":
            self.error(
                message.get("id"), "protocol.invalid_request", "jsonrpc must be 2.0"
            )
            return True
        method = message.get("method")
        request_id = message.get("id")
        if not isinstance(method, str):
            return True
        params = message.get("params", {})
        if not isinstance(params, dict):
            self.error(
                request_id, "protocol.invalid_params", "params must be an object"
            )
            return True
        if method != "hello" and not self.handshake:
            self.error(
                request_id,
                "protocol.handshake_required",
                "hello must be the first request",
            )
            return True
        self.log(method, params)
        if method == "hello":
            if params.get("protocol") != "1.1":
                self.error(
                    request_id, "protocol.version_mismatch", "client protocol mismatch"
                )
                return False
            self.handshake = True
            self.reply(
                request_id,
                {
                    "protocol": "1.1",
                    "server": {"name": "replend", "version": "0.1.0"},
                    "features": ["event.cursor", "event.filter", "session.multiplex"],
                },
            )
        elif method == "session.ensure":
            self.reply(
                request_id,
                {"session": SESSION, "title": "Fixture session", "last_seq": 0},
            )
        elif method == "session.list":
            self.reply(
                request_id,
                {
                    "sessions": [
                        {"session": SESSION, "title": "Fixture session", "last_seq": 0}
                    ]
                },
            )
        elif method == "session.create":
            self.reply(request_id, {"session": SESSION})
        elif method == "session.resume":
            if params.get("session") != SESSION:
                self.error(request_id, "protocol.unknown_session", "unknown session")
            else:
                self.reply(
                    request_id,
                    {"session": SESSION, "title": "Fixture session", "last_seq": 0},
                )
        elif method == "subscribe":
            if "from" in params and not isinstance(params["from"], int):
                self.error(
                    request_id, "protocol.invalid_params", "from must be an integer"
                )
            elif "sessions" in params and (
                not isinstance(params["sessions"], list) or not params["sessions"]
            ):
                self.error(
                    request_id,
                    "protocol.invalid_params",
                    "sessions must be a non-empty list",
                )
            else:
                self.reply(request_id, {"cursor": self.seq, "more": False})
        elif method == "session.prompt":
            if params.get("session") != SESSION:
                self.error(request_id, "protocol.unknown_session", "unknown session")
            elif not isinstance(params.get("text"), str):
                self.error(
                    request_id,
                    "protocol.invalid_params",
                    "prompt text must be a string",
                )
            else:
                self.reply(request_id, {"session": SESSION, "run": RUN})
                self.emit_prompt_flow(params["text"])
        elif method == "permissions.answer":
            self.handle_permission_answer(request_id, params)
        elif method == "ask.answer":
            self.handle_ask_answer(request_id, params)
        elif method == "session.cancel":
            self.reply(request_id, {"cancelled": True})
        elif method == "workspace.trust.request":
            answers = params.get("answers")
            if answers is None or answers == []:
                self.reply(request_id, self.trust_view())
            elif not isinstance(answers, list):
                self.error(
                    request_id, "protocol.invalid_params", "answers must be a list"
                )
            else:
                valid = True
                for item in answers:
                    if (
                        not isinstance(item, dict)
                        or item.get("artifact") != "workflow:board"
                        or item.get("hash") != "abc123"
                        or not isinstance(item.get("accept"), bool)
                    ):
                        valid = False
                if not valid:
                    self.error(
                        request_id,
                        "trust.not_accepted",
                        "stale or malformed trust answer",
                    )
                else:
                    accepted = any(item.get("accept") for item in answers)
                    view = self.trust_view()
                    view["delta"] = [] if accepted else view["delta"]
                    view["pending"] = not accepted
                    view["restricted"]["workflows"] = not accepted
                    self.reply(request_id, view)
        else:
            self.error(
                request_id,
                "protocol.unsupported_method",
                "unsupported method " + method,
            )
        return True


def serve(socket_path: Path, log_path: Path | None) -> int:
    if socket_path.exists():
        socket_path.unlink()
    socket_path.parent.mkdir(parents=True, exist_ok=True)
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(str(socket_path))
    os.chmod(socket_path, 0o600)
    server.listen(4)
    print("READY", flush=True)
    try:
        while True:
            conn, _address = server.accept()
            with conn:
                bridge = Connection(conn, log_path)
                try:
                    while True:
                        raw = bridge.file.readline(MAX_FRAME + 1)
                        if not raw:
                            break
                        if len(raw) > MAX_FRAME:
                            break
                        if not raw.strip():
                            continue
                        try:
                            message = json.loads(raw.decode("utf-8"))
                        except (UnicodeDecodeError, json.JSONDecodeError):
                            bridge.error(
                                None, "protocol.invalid_request", "malformed JSON frame"
                            )
                            continue
                        if not isinstance(message, dict):
                            bridge.error(
                                None,
                                "protocol.invalid_request",
                                "frame must be an object",
                            )
                            continue
                        if not bridge.handle(message):
                            break
                except (BrokenPipeError, ConnectionResetError):
                    pass
    except KeyboardInterrupt:
        pass
    finally:
        server.close()
        try:
            socket_path.unlink()
        except FileNotFoundError:
            pass
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--socket", required=True)
    parser.add_argument("--log", default="")
    args = parser.parse_args()
    return serve(Path(args.socket), Path(args.log) if args.log else None)


if __name__ == "__main__":
    sys.exit(main())
