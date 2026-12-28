# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: ANN401, EM101
"""Scoped Unix-socket JSON-lines RPC for the pre-bound `automata` package.

The terminal process never owns domain state: each canonical call travels over
the per-terminal daemon socket, where the host binds caller identity implicitly,
checks the closed method allowlist, dispatches through the terminal host and
returns one JSON answer. The wire is one request/response object per line.
"""

from __future__ import annotations

import contextlib
import json
import socket
import threading
from pathlib import Path
from typing import TYPE_CHECKING, Any, Self

from automata_runtime.automata_api import AutomataToolError
from automata_runtime.automata_api_spec import TOOLS_BY_CANONICAL
from automata_runtime.terminal_sandbox import TerminalRpcGate

if TYPE_CHECKING:
    from collections.abc import Mapping

MAX_LINE_BYTES = 4 * 1024 * 1024


class TerminalRpcError(RuntimeError):
    """A transport or protocol failure on the terminal RPC socket."""

    def __init__(self, code: str, message: str) -> None:
        """Store the typed code and message."""
        self.code = code
        self.message = message
        super().__init__(f"{code}: {message}")


def error_envelope(error: BaseException) -> dict[str, object]:
    """Render one exception as the closed wire error object."""
    code = getattr(error, "code", None)
    message = getattr(error, "message", None)
    if not isinstance(code, str) or not code:
        code = "tool.failed"
    if not isinstance(message, str) or not message:
        message = str(error)
    hint = getattr(error, "hint", "")
    payload: dict[str, object] = {"code": code, "message": message}
    if isinstance(hint, str) and hint:
        payload["hint"] = hint
    return payload


def _read_line(stream: Any, limit: int = MAX_LINE_BYTES) -> bytes:
    """Read one newline-terminated frame with a hard byte bound."""
    data = bytearray()
    while True:
        chunk = stream.readline(limit + 1 - len(data))
        if not chunk:
            break
        data.extend(chunk)
        if chunk.endswith(b"\n"):
            break
        if len(data) > limit:
            raise TerminalRpcError("rpc.frame_too_large", "RPC frame exceeds bound")
    return bytes(data)


def _write_frame(stream: Any, payload: Mapping[str, object]) -> None:
    """Write one JSON object line and flush it."""
    line = json.dumps(payload, separators=(",", ":"), sort_keys=True) + "\n"
    stream.write(line.encode("utf-8"))
    stream.flush()


class SocketTransport:
    """Callable transport that sends one canonical call over the terminal socket."""

    def __init__(self, socket_path: str | Path, timeout: float = 30.0) -> None:
        """Remember the scoped socket path and request timeout."""
        self.socket_path = Path(socket_path)
        self.timeout = timeout
        self._lock = threading.Lock()
        self._socket: socket.socket | None = None
        self._stream: Any = None
        self._counter = 0

    def _connect(self) -> None:
        if self._socket is not None:
            return
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        sock.connect(str(self.socket_path))
        self._socket = sock
        self._stream = sock.makefile("rwb", buffering=0)

    def close(self) -> None:
        """Close the cached socket and stream."""
        with self._lock:
            stream, sock = self._stream, self._socket
            self._stream = None
            self._socket = None
        if stream is not None:
            with contextlib.suppress(OSError):
                stream.close()
        if sock is not None:
            with contextlib.suppress(OSError):
                sock.close()

    def __call__(self, canonical: str, arguments: dict[str, object]) -> object:
        """Send one call and return its result or raise a typed refusal."""
        with self._lock:
            self._connect()
            self._counter += 1
            request_id = f"rpc-{self._counter}"
            stream = self._stream
            assert stream is not None  # noqa: S101
            request = {
                "id": request_id,
                "method": canonical,
                "arguments": arguments,
            }
            try:
                _write_frame(stream, request)
                line = _read_line(stream)
            except (OSError, TerminalRpcError) as error:
                self.close()
                raise AutomataToolError(
                    "terminal.unavailable", f"terminal RPC transport: {error}"
                ) from error
            if not line:
                self.close()
                raise AutomataToolError(
                    "terminal.unavailable", "terminal RPC closed without an answer"
                )
            try:
                answer = json.loads(line.decode("utf-8"))
            except (UnicodeDecodeError, json.JSONDecodeError) as error:
                self.close()
                raise AutomataToolError(
                    "terminal.unavailable", f"terminal RPC malformed answer: {error}"
                ) from error
            if not isinstance(answer, dict) or answer.get("id") != request_id:
                raise AutomataToolError(
                    "terminal.unavailable", "terminal RPC answer id mismatch"
                )
            if answer.get("ok") is True:
                return answer.get("result")
            error_payload = answer.get("error")
            if not isinstance(error_payload, dict):
                raise AutomataToolError(
                    "terminal.unavailable", "terminal RPC answer had no error object"
                )
            code = str(error_payload.get("code") or "tool.failed")
            message = str(error_payload.get("message") or "terminal RPC refused")
            hint = error_payload.get("hint")
            if isinstance(hint, str) and hint:
                message = f"{message}; {hint}"
            raise AutomataToolError(code, message)


class TerminalRpcServer:
    """Serve one terminal's closed RPC socket against a terminal host."""

    def __init__(
        self,
        host: Any,
        chat_session_id: str,
        terminal_id: str,
        socket_path: str | Path,
        *,
        allowed: frozenset[str] = frozenset(TOOLS_BY_CANONICAL),
    ) -> None:
        """Bind the host caller identity and closed method allowlist."""
        self.host = host
        self.chat_session_id = chat_session_id
        self.terminal_id = terminal_id
        self.socket_path = Path(socket_path)
        self.gate = TerminalRpcGate(allowed)
        self._listener: socket.socket | None = None
        self._thread: threading.Thread | None = None
        self._stop = threading.Event()

    def start(self) -> None:
        """Bind the Unix socket and start the serving thread."""
        if self._listener is not None:
            return
        self.socket_path.parent.mkdir(parents=True, exist_ok=True)
        with contextlib.suppress(FileNotFoundError):
            self.socket_path.unlink()
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(str(self.socket_path))
        self.socket_path.chmod(0o600)
        listener.listen(8)
        listener.settimeout(0.2)
        self._listener = listener
        self._stop.clear()
        thread = threading.Thread(
            target=self._serve, name=f"terminal-rpc-{self.terminal_id}", daemon=True
        )
        self._thread = thread
        thread.start()

    def stop(self) -> None:
        """Stop accepting, join the thread and unlink the socket."""
        self._stop.set()
        listener, self._listener = self._listener, None
        if listener is not None:
            with contextlib.suppress(OSError):
                listener.close()
        thread, self._thread = self._thread, None
        if thread is not None and thread is not threading.current_thread():
            thread.join(timeout=2.0)
        with contextlib.suppress(FileNotFoundError):
            self.socket_path.unlink()

    def __enter__(self) -> Self:
        """Start the server for a context block."""
        self.start()
        return self

    def __exit__(self, *_exc: object) -> None:
        """Stop the server on context exit."""
        self.stop()

    def _serve(self) -> None:
        listener = self._listener
        if listener is None:
            return
        while not self._stop.is_set():
            try:
                conn, _ = listener.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            with conn:
                self._handle_connection(conn)

    def _handle_connection(self, conn: socket.socket) -> None:
        conn.settimeout(5.0)
        stream = conn.makefile("rwb", buffering=0)
        try:
            while not self._stop.is_set():
                try:
                    line = _read_line(stream)
                except OSError, TerminalRpcError:
                    return
                if not line:
                    return
                self._handle_line(stream, line)
        finally:
            with contextlib.suppress(OSError):
                stream.close()

    def _handle_line(self, stream: Any, line: bytes) -> None:
        request_id = "unknown"
        try:
            request = json.loads(line.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            _write_frame(
                stream,
                {
                    "id": request_id,
                    "ok": False,
                    "error": {
                        "code": "tool.invalid_argument",
                        "message": f"malformed RPC request: {error}",
                    },
                },
            )
            return
        if not isinstance(request, dict):
            _write_frame(
                stream,
                {
                    "id": request_id,
                    "ok": False,
                    "error": {
                        "code": "tool.invalid_argument",
                        "message": "RPC request must be a JSON object",
                    },
                },
            )
            return
        raw_id = request.get("id")
        if isinstance(raw_id, str) and raw_id:
            request_id = raw_id
        method = request.get("method")
        arguments = request.get("arguments")
        if not isinstance(method, str) or not isinstance(arguments, dict):
            _write_frame(
                stream,
                {
                    "id": request_id,
                    "ok": False,
                    "error": {
                        "code": "tool.invalid_argument",
                        "message": "RPC request needs string method and object arguments",
                    },
                },
            )
            return
        try:
            self.gate.authorize(method)
            result = self.host.dispatch(
                self.chat_session_id,
                self.terminal_id,
                method,
                arguments,
                origin="rpc",
            )
        except BaseException as error:  # noqa: BLE001 - the wire reports every refusal
            _write_frame(
                stream,
                {"id": request_id, "ok": False, "error": error_envelope(error)},
            )
            return
        try:
            _write_frame(stream, {"id": request_id, "ok": True, "result": result})
        except (TypeError, ValueError) as error:
            _write_frame(
                stream,
                {
                    "id": request_id,
                    "ok": False,
                    "error": {
                        "code": "tool.failed",
                        "message": f"RPC result is not JSON serializable: {error}",
                    },
                },
            )
