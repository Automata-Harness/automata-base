# SPDX-License-Identifier: MIT OR Apache-2.0
"""One Python terminal process: persistent namespace and a pipe back to the host.

The host owns terminal identity, lifecycle, journal and capabilities. This
process owns only the terminal's namespace and executes one run at a time. Every
canonical `automata.*` call, legacy `ai.*` capability call and display fact
travels over the same pipe, so the child never touches workspace state directly.
"""

# ruff: noqa: C901, PLR0915
from __future__ import annotations

import contextlib
import json
import os
import sys
import threading
from pathlib import Path
from typing import TYPE_CHECKING, TextIO, cast

from automata_runtime import delta, skill_paths, snapshot, ui
from automata_runtime import namespace as cell_namespace
from automata_runtime.ai._bridge import begin_cell, end_cell
from automata_runtime.ai._errors import CapabilityError
from automata_runtime.automata_api import (
    AutomataContext,
    AutomataToolError,
    bind_context,
)
from automata_runtime.bash import CellWindow
from automata_runtime.policy import audit as policy_audit
from automata_runtime.policy import audit_blocking
from automata_runtime.runtime import AUDIT_LOG_ENV, open_audit_sink

if TYPE_CHECKING:
    from automata_runtime.automata_api_spec import ToolSpec

# Load the canonical stub modules before the cell policy installs its import
# guard: the pre-bound root imports them lazily on first attribute access, and
# that lazy import must not be refused as a cell import.
for _module in ("fs", "git", "knowledge", "todo", "workspace", "terminal"):
    with contextlib.suppress(Exception):
        __import__(f"automata.{_module}")

# The sibling-terminal spawn imports these stdlib modules lazily. A cell runs
# after the import guard is armed, and the guard refuses the .pyc open, so load
# them here where the worker still owns its environment.
for _module in ("subprocess", "tempfile"):
    with contextlib.suppress(Exception):
        __import__(_module)


class _PipeTransport:
    """Canonical call transport that writes one JSON line to the host."""

    def __init__(
        self,
        out: TextIO,
        inp: TextIO,
        lock: threading.Lock,
    ) -> None:
        """Bind the protocol streams and the write lock."""
        self._out = out
        self._inp = inp
        self._lock = lock

    def request_raw(self, message: dict[str, object]) -> dict[str, object]:
        """Send one request line and return the full host reply."""
        with self._lock:
            self._out.write(json.dumps(message, separators=(",", ":")) + "\n")
            self._out.flush()
            line = self._inp.readline()
        if not line:
            msg = "tool.unavailable"
            raise AutomataToolError(msg, "terminal host closed the pipe")
        reply = cast("dict[str, object]", json.loads(line))
        if not reply.get("ok"):
            code = str(reply.get("code", "tool.failed"))
            text = str(reply.get("message", "capability failed"))
            raise AutomataToolError(code, text)
        return reply

    def request(self, message: dict[str, object]) -> object:
        """Send one request line and return the host's reply payload."""
        return self.request_raw(message).get("value")

    def __call__(self, canonical: str, arguments: dict[str, object]) -> object:
        """Send one canonical call and return the host's answer."""
        return self.request(
            {"op": "call", "canonical": canonical, "arguments": arguments}
        )

    def capability(self, capability: str, arguments: dict[str, object]) -> object:
        """Send one legacy `ai.*` capability call through the host bridge."""
        reply = self.request_raw(
            {"op": "capability", "capability": capability, "arguments": arguments}
        )
        job = reply.get("job")
        if isinstance(job, str):
            return _RemoteJob(self, job)
        return reply.get("value")


class _RemoteJob:
    """A host job handle that waits over the terminal pipe."""

    def __init__(self, transport: _PipeTransport, job_id: str) -> None:
        """Remember the job id and its transport."""
        self._transport = transport
        self.id = job_id

    def wait(self) -> object:
        """Ask the host to wait for the job and return its value."""
        return self._transport.request({"op": "wait", "job": self.id})

    def tail(self, cap: int = 4096, stream: str = "stdout") -> str:
        """Return the job's collected output tail through the host."""
        return str(
            self._transport.request(
                {"op": "tail", "job": self.id, "cap": cap, "stream": stream}
            )
        )


class _RemoteCapability:
    """One legacy capability name that calls the host bridge on invocation."""

    def __init__(self, transport: _PipeTransport, namespace: str, name: str) -> None:
        """Remember the capability and its transport."""
        self._transport = transport
        self._capability = f"{namespace}.{name}"

    def __call__(self, **arguments: object) -> object:
        """Forward the keyword arguments to the host bridge."""
        try:
            return self._transport.capability(self._capability, arguments)
        except AutomataToolError as error:
            raise CapabilityError(error.code, error.message) from None


class _RemoteNamespace:
    """Attribute namespace whose members are remote capabilities."""

    def __init__(self, transport: _PipeTransport, name: str) -> None:
        """Bind one namespace name."""
        self._transport = transport
        self._name = name

    def __getattr__(self, member: str) -> object:
        """Resolve one capability member."""
        if member.startswith("__"):
            raise AttributeError(member)
        return _RemoteCapability(self._transport, self._name, member)


class _RemoteAi:
    """Legacy `ai` binding routed over the terminal pipe to the host bridge."""

    def __init__(self, transport: _PipeTransport) -> None:
        """Bind the transport used for every capability call."""
        self._transport = transport

    def __getattr__(self, name: str) -> object:
        """Resolve a capability namespace or the shared error type."""
        if name == "CapabilityError":
            return CapabilityError
        if name.startswith("__"):
            raise AttributeError(name)
        return _RemoteNamespace(self._transport, name)


class _Stream:
    """Text stream that forwards each write to the host as an output event."""

    def __init__(
        self,
        original: TextIO,
        lock: threading.Lock,
        parts: list[str],
        run_id: str,
        stream: str,
    ) -> None:
        """Bind the protocol stream, the lock, the run and the stream name."""
        self._original = original
        self._lock = lock
        self._parts = parts
        self._run_id = run_id
        self._stream = stream

    def write(self, text: str) -> int:
        """Forward one write and collect it for the run result."""
        if not text:
            return 0
        self._parts.append(text)
        with self._lock:
            self._original.write(
                json.dumps(
                    {
                        "op": "output",
                        "id": self._run_id,
                        "stream": self._stream,
                        "text": text,
                    },
                    separators=(",", ":"),
                )
                + "\n"
            )
            self._original.flush()
        return len(text)

    def flush(self) -> None:
        """Keep the stream unbuffered; writes already reached the host."""
        return

    def getvalue(self) -> str:
        """Return the text collected for this run."""
        return "".join(self._parts)


def _install_process_lock() -> None:
    """Install the seccomp process lock before serving any cell."""
    from automata_runtime.terminal_sandbox import install_process_lock  # noqa: PLC0415

    install_process_lock()


def main() -> int:
    """Serve run, snapshot and restore requests until the pipe closes."""
    protocol_out = sys.stdout
    protocol_in = sys.stdin
    lock = threading.Lock()
    transport = _PipeTransport(protocol_out, protocol_in, lock)
    tool_root: object | None = None
    tool_specs: dict[str, ToolSpec] | None = None

    def repl_tools_provider() -> tuple[dict[str, ToolSpec], dict[str, str]]:
        nonlocal tool_root, tool_specs
        if tool_specs is None:
            from automata_runtime import repl_tools  # noqa: PLC0415
            from automata_runtime.legacy_automata import (  # noqa: PLC0415
                dynamic_tool_specs,
            )

            if tool_root is None:
                tool_root = repl_tools.install()
            tool_specs = dict(dynamic_tool_specs(tool_root))
        return tool_specs, {}

    context = AutomataContext(
        chat_session_id="terminal",
        terminal_id="main",
        transport=transport,
        repl_tools_provider=repl_tools_provider,
    )
    environment = dict(os.environ)
    environment.pop("AUTOMATA_GROUPS_ID", None)
    os.environ.pop("AUTOMATA_GROUPS_ID", None)
    guardrails_default = environment.get("AUTOMATA_GUARDRAILS", "on") != "off"
    skills = skill_paths.install(environment)
    globals_ns = cell_namespace.new_namespace(guardrails=guardrails_default)
    globals_ns["ai"] = _RemoteAi(transport)
    if environment.get("AUTOMATA_KERNEL_TEST_BASH") == "1":
        from automata_runtime.bash import bash as _test_bash  # noqa: PLC0415

        globals_ns["bash"] = _test_bash
    # Display facts emitted by show/ui travel to the host on the same pipe as
    # protocol lines; the parent forwards them to the kernel wire stream.
    ui.attach(os.dup(1))
    audit_sink = open_audit_sink(
        environment.get(AUDIT_LOG_ENV), workspace=str(Path.cwd().resolve())
    )
    policy_audit.install(block=audit_blocking(environment), sink=audit_sink)
    if environment.get("AUTOMATA_KERNEL_TEST_BASH") != "1":
        _install_process_lock()
    scratch = environment.get("AUTOMATA_TERMINAL_SCRATCH", "")
    while True:
        line = protocol_in.readline()
        if not line:
            return 0
        request = json.loads(line)
        op = request.get("op")
        if op == "shutdown":
            return 0
        if op == "restore":
            path = str(request.get("path", ""))
            identity = str(request.get("identity", ""))
            try:
                report = snapshot.read(
                    globals_ns, path, skills.names, identity=identity
                )
            except Exception as error:  # noqa: BLE001 - reported to the host
                report = {
                    "status": "error",
                    "error": {"kind": "internal", "message": str(error)},
                }
            with lock:
                protocol_out.write(
                    json.dumps(
                        {"op": "restored", "id": request.get("id"), "report": report},
                        separators=(",", ":"),
                    )
                    + "\n"
                )
                protocol_out.flush()
            continue
        if op != "run":
            continue
        run_id = str(request.get("id", ""))
        context.chat_session_id = str(request.get("chat_session_id", "terminal"))
        context.terminal_id = str(request.get("terminal_id", "main"))
        code = str(request.get("code", ""))
        guardrails = bool(request.get("guardrails", True))
        mirror = bool(request.get("mirror", False))
        parts: list[str] = []
        out_stream = _Stream(protocol_out, lock, parts, run_id, "stdout")
        err_stream = _Stream(protocol_out, lock, parts, run_id, "stderr")
        value: object = None
        error: str | None = None
        reads: list[str] = []
        before = delta.bound_names(globals_ns)
        begin_cell(run_id)
        window_path = str(Path(scratch) / f"cell-{run_id}.out") if scratch else ""
        window = (
            CellWindow(window_path)
            if window_path and environment.get("AUTOMATA_KERNEL_TEST_BASH") == "1"
            else contextlib.nullcontext()
        )
        with (
            contextlib.redirect_stdout(out_stream),  # type: ignore[arg-type]
            contextlib.redirect_stderr(err_stream),  # type: ignore[arg-type]
            bind_context(context),
            window,
        ):
            try:
                value = cell_namespace.execute(
                    globals_ns, code, guardrails=guardrails, reads=reads
                )
            except BaseException as raised:  # noqa: BLE001 - reported to the host
                error = f"{type(raised).__name__}: {raised}"
        end_cell()
        namespace_report = delta.report(before, globals_ns, reads)
        snapshot_report: dict[str, object] | None = None
        if mirror and scratch:
            path = str(Path(scratch) / f"mirror-{run_id}.snap")
            with contextlib.suppress(Exception):
                snapshot_report = snapshot.write(globals_ns, path, skills.names)
        done = {
            "op": "done",
            "id": run_id,
            "value": None if error is not None or value is None else repr(value),
            "error": error,
            "stdout": "".join(parts),
            "reads": reads,
            "namespace": namespace_report,
            "snapshot": snapshot_report,
        }
        with lock:
            protocol_out.write(json.dumps(done, separators=(",", ":")) + "\n")
            protocol_out.flush()


if __name__ == "__main__":
    sys.exit(main())
