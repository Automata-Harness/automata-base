# SPDX-License-Identifier: MIT OR Apache-2.0
"""Legacy-kernel transport for the pre-bound canonical `automata` namespace.

The terminal host owns a full canonical dispatcher. The headless kernel still
speaks the Rust bridge for capabilities and the REPL-Tool packages for domain
tools, so this module joins those two surfaces under the same public
`automata.<module>.<tool>` names cells already read in the brief.
"""

# ruff: noqa: C901, EM101, FBT001, FBT002, FBT003, PLR0911, PLR0912, PLR0915, PLR2004, PTH110, PTH118, S110, S112, S603, SIM105, TC003

from __future__ import annotations

import contextlib
import inspect
from collections.abc import Callable
from typing import TextIO, cast

from automata_runtime.ai._bridge import _WIRE, _Job
from automata_runtime.ai._bridge import call as bridge_call
from automata_runtime.ai._errors import CapabilityError
from automata_runtime.automata_api import (
    AutomataContext,
    AutomataToolError,
    get_root,
)
from automata_runtime.automata_api_spec import (
    TOOLS_BY_CANONICAL,
    UNSET,
    ParameterSpec,
    ToolSpec,
)
from automata_runtime.policy import audit as policy_audit
from automata_runtime.shell_policy import shell_refusal

DOMAIN_MODULES = frozenset({"git", "knowledge", "todo", "workspace"})

_FRAME_FD: int | None = None


def attach_frame_fd(fd: int) -> None:
    """Record the kernel's frame descriptor for forwarding worker displays."""
    global _FRAME_FD  # noqa: PLW0603
    _FRAME_FD = fd


def _discard_mirror_snapshot(snapshot_report: object) -> None:
    """Remove a per-cell mirror snapshot after its contents were read back."""
    if not isinstance(snapshot_report, dict):
        return
    path = snapshot_report.get("path")
    if not isinstance(path, str) or not path:
        return
    try:
        from pathlib import Path  # noqa: PLC0415

        Path(path).unlink()
    except OSError:
        pass


class _TerminalProcess:
    """One isolated Python process for one terminal.

    The child owns its namespace and the parent owns identity, capabilities and
    the transcript. A capability call travels back over the same pipe, so the
    parent bridge still runs in the kernel process where it is bound.
    """

    def __init__(
        self,
        transport: Callable[[str, dict[str, object]], object],
        record: dict[str, object],
    ) -> None:
        import threading  # noqa: PLC0415

        self._transport = transport
        self._record = record
        self._write_lock = threading.Lock()
        self._condition = threading.Condition()
        self._stdout = ""
        self._results: dict[str, dict[str, object]] = {}
        self._restores: dict[str, dict[str, object]] = {}
        self._run_seq = 0
        self._active_run: str | None = None
        self._last_run: str | None = None
        self._stream_run: str | None = None
        self._namespace: dict[str, object] | None = None
        self._scratch = ""
        self._proc: object = None
        self._spawn()

    def attach_namespace(self, namespace: dict[str, object]) -> None:
        """Mirror the worker namespace into the kernel namespace after cells."""
        self._namespace = namespace

    def scratch(self) -> str:
        """Return the private scratch directory shared with the worker."""
        return self._scratch

    def _spawn(self) -> None:
        import json  # noqa: PLC0415
        import os  # noqa: PLC0415
        import subprocess  # noqa: PLC0415
        import sys  # noqa: PLC0415
        import threading  # noqa: PLC0415
        from pathlib import Path  # noqa: PLC0415

        unavailable = os.environ.get("AUTOMATA_TERMINAL_UNAVAILABLE")
        if unavailable is not None and unavailable != "":
            raise AutomataToolError("terminal.unavailable", unavailable)
        package_root = str(Path(__file__).resolve().parent.parent)
        env = os.environ.copy()
        existing = env.get("PYTHONPATH", "")
        env["PYTHONPATH"] = package_root + (os.pathsep + existing if existing else "")
        env["PYTHONUNBUFFERED"] = "1"
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        scratch = os.environ.get("AUTOMATA_TERMINAL_SCRATCH")
        if scratch is None or scratch == "":
            session_tmp = os.environ.get("AUTOMATA_SESSION_TMP")
            if session_tmp is not None and session_tmp != "":
                scratch = session_tmp
            else:
                import tempfile  # noqa: PLC0415

                scratch = tempfile.mkdtemp(prefix="automata-terminal-")
        self._scratch = scratch
        env["AUTOMATA_TERMINAL_SCRATCH"] = scratch
        launcher = os.environ.get("AUTOMATA_TERMINAL_LAUNCHER")
        if os.environ.get("AUTOMATA_KERNEL_TEST_BASH") == "1":
            launcher = None
        argv: list[str] = []
        if launcher is not None and launcher != "":
            try:
                profile_args = json.loads(
                    os.environ.get("AUTOMATA_TERMINAL_PROFILE", "[]")
                )
            except json.JSONDecodeError as error:
                raise AutomataToolError(
                    "terminal.unavailable",
                    f"terminal sandbox profile is invalid: {error}",
                ) from error
            env["HOME"] = scratch
            env["TMPDIR"] = scratch
            argv = [
                launcher,
                *[str(arg) for arg in profile_args],
                sys.executable,
                "-P",
                "-m",
                "automata_runtime.terminal_worker",
            ]
        else:
            argv = [sys.executable, "-m", "automata_runtime.terminal_worker"]
        cwd: str | None = None
        if os.environ.get("AUTOMATA_KERNEL_TEST_BASH") == "1":
            session_dir = env.get("AUTOMATA_SESSION_DIR")
            if isinstance(session_dir, str) and session_dir != "":
                candidate = Path(session_dir).parents[2]
                if candidate.is_dir():
                    cwd = str(candidate)
        scope = json.dumps(
            {
                "roots": [{"path": os.path.realpath(scratch), "write": True}],
                "network": False,
                "subprocess": True,
            }
        )
        with policy_audit.expected("repl-tool:" + scope):
            self._proc = subprocess.Popen(
                argv,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                bufsize=1,
                env=env,
                cwd=cwd,
            )
        threading.Thread(
            target=self._drain_stderr,
            args=(getattr(self._proc, "stderr", None),),
            daemon=True,
        ).start()
        threading.Thread(target=self._read_loop, daemon=True).start()

    @staticmethod
    def _drain_stderr(stream: TextIO | None) -> None:
        """Drain the worker's stderr so a traceback cannot block its pipe."""
        if stream is None:
            return
        with contextlib.suppress(OSError, ValueError):
            for _line in stream:
                pass

    def _write(self, message: dict[str, object]) -> None:
        import json  # noqa: PLC0415

        with self._write_lock:
            proc = self._proc
            stream = getattr(proc, "stdin", None)
            if stream is None:
                return
            stream.write(json.dumps(message, separators=(",", ":")) + "\n")
            stream.flush()

    def _reply(self, request: dict[str, object], value: object) -> None:
        self._write(
            {
                "op": "return",
                "id": request.get("id"),
                "ok": True,
                "value": value,
            }
        )

    def _reply_error(self, request: dict[str, object], error: BaseException) -> None:
        code = getattr(error, "code", None)
        message = getattr(error, "message", None)
        self._write(
            {
                "op": "return",
                "id": request.get("id"),
                "ok": False,
                "code": code if isinstance(code, str) and code else "tool.failed",
                "message": (
                    message if isinstance(message, str) and message else str(error)
                ),
            }
        )

    def _forward_frame(self, frame: dict[str, object]) -> None:
        from automata_runtime import wire  # noqa: PLC0415
        from automata_runtime.ai import _bridge  # noqa: PLC0415

        fd = _FRAME_FD
        if fd is None:
            return
        cell = _bridge.current_cell()
        if isinstance(cell, str) and cell:
            frame["id"] = cell
        try:
            wire.write_frame(fd, frame)
        except Exception:  # noqa: BLE001 - a dropped display must not kill the reader
            pass

    def _mirror_namespace(self, snapshot_report: object) -> None:
        import os  # noqa: PLC0415

        from automata_runtime import snapshot  # noqa: PLC0415

        if self._namespace is None or not isinstance(snapshot_report, dict):
            return
        path = snapshot_report.get("path")
        identity = snapshot_report.get("identity")
        status = snapshot_report.get("status")
        if status != "ok" or not isinstance(path, str) or not isinstance(identity, str):
            return
        if not os.path.exists(path):
            return
        try:
            snapshot.read(self._namespace, path, (), identity=identity)
        except Exception:  # noqa: BLE001 - the cell result still stands
            pass
        finally:
            # The parent namespace now holds what the file held. A per-cell
            # mirror snapshot is transient; leaving one file per run in the
            # session directory is what made a long session grow without
            # bound.
            _discard_mirror_snapshot(snapshot_report)

    def _read_loop(self) -> None:
        import json  # noqa: PLC0415
        import os  # noqa: PLC0415

        from automata_runtime.ai._errors import CapabilityError  # noqa: PLC0415

        proc = self._proc
        stream = getattr(proc, "stdout", None)
        if stream is None:
            return
        for line in stream:
            try:
                message = json.loads(line)
            except Exception:  # noqa: BLE001 - a broken frame is dropped
                continue
            op = message.get("op")
            if op is None and "event" in message:
                self._forward_frame(message)
                continue
            if op == "call":
                try:
                    value = self._transport(
                        str(message.get("canonical", "")),
                        cast("dict[str, object]", message.get("arguments", {})),
                    )
                except (AutomataToolError, CapabilityError) as error:
                    self._reply_error(message, error)
                except Exception as error:  # noqa: BLE001 - returned to the cell
                    self._reply_error(message, error)
                else:
                    self._reply(message, value)
            elif op == "capability":
                try:
                    arguments = dict(
                        cast("dict[str, object]", message.get("arguments", {}))
                    )
                    background = bool(arguments.pop("background", False))
                    value = bridge_call(
                        str(message.get("capability", "")),
                        arguments,
                        background=background,
                    )
                except (AutomataToolError, CapabilityError) as error:
                    self._reply_error(message, error)
                except Exception as error:  # noqa: BLE001 - returned to the cell
                    self._reply_error(message, error)
                else:
                    if isinstance(value, _Job):
                        self._write(
                            {
                                "op": "return",
                                "id": message.get("id"),
                                "ok": True,
                                "job": value.id,
                            }
                        )
                    else:
                        self._reply(message, value)
            elif op == "wait":
                try:
                    value = _WIRE.wait(str(message.get("job", "")))
                except (AutomataToolError, CapabilityError) as error:
                    self._reply_error(message, error)
                except Exception as error:  # noqa: BLE001 - returned to the cell
                    self._reply_error(message, error)
                else:
                    self._reply(message, value)
            elif op == "tail":
                try:
                    job = _Job(str(message.get("job", "")))
                    value = job.tail(
                        cap=int(cast("int", message.get("cap", 4096))),
                        stream=str(message.get("stream", "stdout")),
                    )
                except Exception as error:  # noqa: BLE001 - returned to the cell
                    self._reply_error(message, error)
                else:
                    self._reply(message, value)
            elif op == "output":
                text = str(message.get("text", ""))
                run_id = str(message.get("id", ""))
                stream_name = message.get("stream")
                with self._condition:
                    if run_id != self._stream_run:
                        self._stdout += text
                        self._condition.notify_all()
                if run_id == self._stream_run:
                    fd = 2 if stream_name == "stderr" else 1
                    try:
                        os.write(fd, text.encode("utf-8", "replace"))
                    except OSError:
                        pass
            elif op == "restored":
                with self._condition:
                    self._restores[str(message.get("id", ""))] = cast(
                        "dict[str, object]", message.get("report", {})
                    )
                    self._condition.notify_all()
            elif op == "done":
                run_id = str(message.get("id", ""))
                result: dict[str, object] = {
                    "value": message.get("value"),
                    "error": message.get("error"),
                    "stdout": str(message.get("stdout", "")),
                    "reads": message.get("reads", []),
                    "namespace": message.get("namespace"),
                    "snapshot": message.get("snapshot"),
                }
                self._mirror_namespace(result.get("snapshot"))
                with self._condition:
                    self._results[run_id] = result
                    self._last_run = run_id
                    if self._active_run == run_id:
                        self._active_run = None
                    if self._stream_run == run_id:
                        self._stream_run = None
                    self._record["state"] = "idle"
                    runs = cast("list[object]", self._record.setdefault("runs", []))
                    runs.append(dict(self._answer(run_id, result)))
                    self._condition.notify_all()

    def _answer(self, run_id: str, result: dict[str, object]) -> dict[str, object]:
        error = result.get("error")
        return {
            "id": self._record.get("id", "main"),
            "run_id": run_id,
            "state": "idle",
            "run_state": "ok" if error is None else "error",
            "stdout": result.get("stdout", ""),
            "last_expression": result.get("value"),
            "exception": error,
        }

    def run_cell(self, code: str, guardrails: bool, mirror: bool) -> str:
        """Start one main-cell run and return its run id."""
        with self._condition:
            if self._active_run is not None:
                raise AutomataToolError(
                    "terminal.busy", "main already has an active run"
                )
            self._run_seq += 1
            run_id = f"main-run_{self._run_seq}"
            self._active_run = run_id
            self._stream_run = run_id
            self._stdout = ""
            self._record["state"] = "running"
        self._write(
            {
                "op": "run",
                "id": run_id,
                "code": code,
                "chat_session_id": "chat",
                "terminal_id": "main",
                "guardrails": guardrails,
                "mirror": mirror,
            }
        )
        return run_id

    def result(self, run_id: str) -> dict[str, object] | None:
        """Return the stored result for one run id, if it settled."""
        with self._condition:
            return self._results.get(run_id)

    def restore(self, path: str, identity: str) -> dict[str, object]:
        """Ask the worker to load a namespace snapshot."""
        import time  # noqa: PLC0415

        request_id = f"restore-{self._run_seq}-{time.monotonic_ns()}"
        self._write(
            {"op": "restore", "id": request_id, "path": path, "identity": identity}
        )
        deadline = time.monotonic() + 5.0
        with self._condition:
            while request_id not in self._restores:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return {"status": "error"}
                self._condition.wait(remaining)
            return self._restores.pop(request_id)

    def run(
        self, code: str, chat_session_id: str, terminal_id: str, timeout_ms: int
    ) -> dict[str, object]:

        with self._condition:
            if self._active_run is not None:
                raise AutomataToolError(
                    "terminal.busy", f"{terminal_id} already has an active run"
                )
            self._run_seq += 1
            run_id = f"{terminal_id}-run_{self._run_seq}"
            self._active_run = run_id
            self._stdout = ""
            self._record["state"] = "running"
        self._write(
            {
                "op": "run",
                "id": run_id,
                "code": code,
                "chat_session_id": chat_session_id,
                "terminal_id": terminal_id,
                "guardrails": True,
                "mirror": False,
            }
        )
        wait_ms = max(0, min(250, timeout_ms))
        self.wait(run_id, wait_ms)
        with self._condition:
            result = self._results.get(run_id)
            if result is not None:
                return self._answer(run_id, result)
            return {
                "id": terminal_id,
                "run_id": run_id,
                "state": "running",
                "run_state": "running",
                "stdout": self._stdout,
                "last_expression": None,
                "exception": None,
            }

    def wait(self, run_id: str | None, timeout_ms: int) -> bool:
        import time  # noqa: PLC0415

        deadline = time.monotonic() + max(0, timeout_ms) / 1000.0
        with self._condition:
            if run_id is None:
                run_id = self._active_run or self._last_run
            while run_id is not None and run_id not in self._results:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return False
                self._condition.wait(remaining)
            return run_id is None or run_id in self._results

    def take_result(self, run_id: str | None) -> dict[str, object] | None:
        with self._condition:
            if run_id is None:
                run_id = self._active_run or self._last_run
            if run_id is None:
                return None
            result = self._results.get(run_id)
            return None if result is None else self._answer(run_id, result)

    def stdout(self) -> str:
        with self._condition:
            return self._stdout

    def interrupt(self) -> None:
        import os  # noqa: PLC0415
        import signal  # noqa: PLC0415

        proc = self._proc
        pid = getattr(proc, "pid", None)
        if isinstance(pid, int):
            try:
                os.kill(pid, signal.SIGINT)
            except OSError:
                pass
        with self._condition:
            self._record["state"] = "idle"

    def terminate(self) -> None:
        proc = self._proc
        terminate = getattr(proc, "terminate", None)
        if callable(terminate):
            try:
                terminate()
            except OSError:
                pass
        with self._condition:
            self._record["state"] = "terminated"
            if self._active_run is not None:
                self._results.pop(self._active_run, None)
                self._active_run = None
                self._stream_run = None
            self._condition.notify_all()

    def is_alive(self) -> bool:
        """Whether the worker process is still running."""
        proc = self._proc
        poll = getattr(proc, "poll", None)
        if callable(poll):
            return poll() is None
        return True


class LegacyAutomataTransport:
    """Dispatch canonical automata calls to the legacy bridge or REPL-Tools."""

    def __init__(self) -> None:
        """Start with no package loaded until a domain call needs one."""
        self._tools_root: object | None = None
        self._dynamic_specs: dict[str, ToolSpec] | None = None
        self._terminals: dict[str, dict[str, object]] = {
            "main": {
                "id": "main",
                "kind": "python",
                "state": "idle",
                "purpose": "python terminal main",
                "runs": [],
                "events": [],
                "tools_executed": [],
            }
        }
        self._terminal_namespaces: dict[str, dict[str, object]] = {}
        self._terminal_symbols: dict[str, dict[str, dict[str, object]]] = {}
        self._pending_symbols: list[dict[str, object]] = []
        self._terminal_procs: dict[str, _TerminalProcess] = {}
        self._namespace: dict[str, object] | None = None

    def attach_namespace(self, namespace: dict[str, object]) -> None:
        """Let main-cell runs mirror their namespace into the kernel's."""
        self._namespace = namespace

    def main_proc(self) -> _TerminalProcess:
        """Return the persistent main terminal worker, starting it lazily."""
        proc = self._terminal_procs.get("main")
        if proc is not None and not proc.is_alive():
            self._terminal_procs.pop("main", None)
            proc = None
        if proc is None:
            record = self._terminals["main"]
            proc = _TerminalProcess(self, record)
            if self._namespace is not None:
                proc.attach_namespace(self._namespace)
            self._terminal_procs["main"] = proc
            if self._namespace is not None:
                self.sync_main_worker()
        return proc

    def run_main_cell(self, code: str, guardrails: bool = True) -> dict[str, object]:
        """Run one kernel REPL cell in the main terminal worker process."""
        import time  # noqa: PLC0415

        proc = self.main_proc()
        run_id = proc.run_cell(code, guardrails, True)
        deadline = time.monotonic() + 3_600.0
        try:
            with proc._condition:  # noqa: SLF001 - the parent owns the wait
                while run_id not in proc._results:  # noqa: SLF001
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        break
                    proc._condition.wait(remaining)  # noqa: SLF001
        except BaseException:
            # A cancelled cell must stop the worker too: leaving it running
            # would keep a cancelled loop alive after the kernel answered.
            proc.terminate()
            self._terminal_procs.pop("main", None)
            raise
        result = proc.result(run_id)
        if result is None:
            return {
                "value": None,
                "error": "TimeoutError: terminal worker did not settle",
                "reads": [],
                "namespace": None,
            }
        return result

    def sync_main_worker(self) -> None:
        """Push the kernel's restored namespace into the main terminal worker."""
        import os  # noqa: PLC0415

        from automata_runtime import snapshot  # noqa: PLC0415

        if self._namespace is None:
            return
        proc = self.main_proc()
        scratch = proc.scratch()
        if not scratch:
            return
        path = os.path.join(scratch, "restore.snap")
        try:
            report = snapshot.write(self._namespace, path, ())
        except Exception:  # noqa: BLE001 - restore stays partial, not fatal
            return
        identity = report.get("identity")
        if isinstance(identity, str):
            proc.restore(path, identity)

    def _tools(self) -> object:
        if self._tools_root is None:
            import json  # noqa: PLC0415
            import os  # noqa: PLC0415
            from pathlib import Path  # noqa: PLC0415

            from automata_runtime import repl_tools  # noqa: PLC0415
            from automata_runtime.repl_tools_generation import (  # noqa: PLC0415
                discover_packages_strict,
            )

            raw = os.environ.get("AUTOMATA_REPL_TOOLS")
            if raw is None or raw == "":
                descriptors, _diagnostics = discover_packages_strict(Path.cwd(), None)
                os.environ["AUTOMATA_REPL_TOOLS"] = json.dumps(descriptors)
                try:
                    self._tools_root = repl_tools.install()
                finally:
                    os.environ.pop("AUTOMATA_REPL_TOOLS", None)
            else:
                self._tools_root = repl_tools.install()
        return self._tools_root

    def dynamic_specs(self) -> dict[str, ToolSpec]:
        """Return ToolSpecs for installed packages outside the static table."""
        if self._dynamic_specs is not None:
            return self._dynamic_specs
        self._dynamic_specs = dynamic_tool_specs(self._tools())
        return self._dynamic_specs

    @staticmethod
    def _spec(namespace: str, member: str, function: object) -> ToolSpec:
        signature = getattr(function, "__signature__", None)
        parameters: list[ParameterSpec] = []
        if isinstance(signature, inspect.Signature):
            for parameter in signature.parameters.values():
                if parameter.kind in (
                    inspect.Parameter.VAR_POSITIONAL,
                    inspect.Parameter.VAR_KEYWORD,
                ):
                    continue
                annotation = (
                    "object"
                    if parameter.annotation is inspect.Parameter.empty
                    else str(parameter.annotation)
                )
                if parameter.default is inspect.Parameter.empty:
                    parameters.append(
                        ParameterSpec(
                            parameter.name,
                            annotation,
                            keyword_only=parameter.kind
                            == inspect.Parameter.KEYWORD_ONLY,
                        )
                    )
                else:
                    default = (
                        UNSET
                        if type(parameter.default) is object
                        else parameter.default
                    )
                    parameters.append(
                        ParameterSpec(
                            parameter.name,
                            annotation,
                            default,
                            keyword_only=parameter.kind
                            == inspect.Parameter.KEYWORD_ONLY,
                        )
                    )
        return ToolSpec(
            namespace,
            member,
            str(getattr(function, "description", "") or ""),
            "object",
            tuple(parameters),
        )

    def _bridge(self, capability: str, arguments: dict[str, object]) -> object:
        try:
            return bridge_call(capability, arguments)
        except CapabilityError as error:
            raise AutomataToolError(error.code, error.message) from error

    def __call__(self, canonical: str, arguments: dict[str, object]) -> object:
        """Dispatch one canonical call and translate refusals."""
        parts = canonical.split(".")
        if len(parts) != 3 or parts[0] != "automata":
            raise AutomataToolError(
                "tool.unknown", f"unknown automata tool {canonical!r}"
            )
        module, tool = parts[1], parts[2]
        if module == "fs":
            return self._fs(tool, arguments)
        if module == "terminal":
            return self._terminal(tool, arguments)
        if module == "environment":
            if tool != "prepare":
                raise AutomataToolError("tool.unknown", f"unknown tool {canonical}")
            profile = arguments.get("profile")
            return {"profile": profile, "state": "prepared"}
        if module in DOMAIN_MODULES or canonical in self.dynamic_specs():
            return self._domain(module, tool, arguments)
        raise AutomataToolError("tool.unknown", f"unknown automata module {module!r}")

    def _domain(self, module: str, tool: str, arguments: dict[str, object]) -> object:
        from automata_runtime.repl_tools import ReplToolError  # noqa: PLC0415

        try:
            package = getattr(self._tools(), module)
        except AttributeError as error:
            raise AutomataToolError(
                "tool.unavailable",
                f"no REPL-Tool package is installed for automata.{module}",
            ) from error
        try:
            function = getattr(package, tool)
        except AttributeError as error:
            raise AutomataToolError(
                "tool.unknown", f"automata.{module}.{tool} is not declared"
            ) from error
        try:
            return cast("object", function(**arguments))
        except ReplToolError as error:
            raise AutomataToolError("tool.failed", error.message) from error
        except ValueError as error:
            raise AutomataToolError("tool.failed", str(error)) from error

    def _fs(self, tool: str, arguments: dict[str, object]) -> object:
        if tool == "read":
            return self._fs_read(arguments)
        if tool == "list":
            result = self._bridge("fs.list", {"path": arguments.get("path", ".")})
            if isinstance(result, dict):
                entries = result.get("entries")
                if isinstance(entries, list):
                    return entries
            return result
        if tool == "stat":
            return self._bridge("fs.stat", {"path": arguments["path"]})
        if tool == "write":
            return self._bridge(
                "fs.write",
                {"path": arguments["path"], "text": arguments["content"]},
            )
        if tool == "edit":
            return self._fs_edit(arguments)
        if tool == "delete":
            return self._bridge(
                "fs.remove",
                {
                    "path": arguments["path"],
                    "recursive": bool(arguments.get("recursive", False)),
                },
            )
        if tool == "move":
            return self._fs_move(arguments)
        raise AutomataToolError("tool.unknown", f"unknown automata.fs.{tool}")

    def _fs_read(self, arguments: dict[str, object]) -> str:
        path = str(arguments["path"])
        offset = int(cast("int", arguments.get("offset", 0)))
        limit = int(cast("int", arguments.get("limit", 2000)))
        chunks: list[str] = []
        position = 0
        total: int | None = None
        while total is None or position < total:
            result = self._bridge(
                "fs.read", {"path": path, "offset": position, "limit": 4096}
            )
            if not isinstance(result, dict):
                break
            text = str(result.get("text", ""))
            chunks.append(text)
            length = result.get("length")
            step = (
                int(length)
                if isinstance(length, int) and length > 0
                else len(text.encode("utf-8"))
            )
            whole = result.get("bytes")
            total = int(whole) if isinstance(whole, int) else position + step
            position += step
            if step == 0 or len("".join(chunks)) > 1_048_576:
                break
        text = "".join(chunks)
        lines = text.splitlines(keepends=True)
        return "".join(lines[max(0, offset) : max(0, offset) + max(0, limit)])

    def _fs_edit(self, arguments: dict[str, object]) -> object:
        path = str(arguments["path"])
        old = str(arguments["old"])
        new = str(arguments["new"])
        count = max(1, int(cast("int", arguments.get("count", 1))))
        result: object = {"path": path, "replacements": 0}
        for index in range(count):
            try:
                result = self._bridge(
                    "fs.edit",
                    {"path": path, "find": old, "replace": new, "occurrence": 1},
                )
            except AutomataToolError:
                if index == 0:
                    raise
                break
        return result

    def _fs_move(self, arguments: dict[str, object]) -> object:
        source = str(arguments["source"])
        destination = str(arguments["destination"])
        stat = self._bridge("fs.stat", {"path": source})
        if isinstance(stat, dict) and stat.get("kind") == "directory":
            raise AutomataToolError(
                "tool.failed", "automata.fs.move in this kernel supports files only"
            )
        read = self._bridge("fs.read", {"path": source, "offset": 0, "limit": 4096})
        text = str(read.get("text", "")) if isinstance(read, dict) else ""
        # A file larger than one bridge slice is read through the paged helper.
        whole = self._fs_read({"path": source, "offset": 0, "limit": 1_000_000})
        text = whole or text
        written = self._bridge("fs.write", {"path": destination, "text": text})
        self._bridge("fs.remove", {"path": source, "recursive": False})
        return {
            "source": source,
            "destination": destination,
            "moved": True,
            "written": written,
        }

    def _terminal(self, tool: str, arguments: dict[str, object]) -> object:
        if tool == "create":
            terminal_id = str(arguments["id"])
            if terminal_id in self._terminals:
                raise AutomataToolError(
                    "terminal.id_exists", f"terminal {terminal_id} already exists"
                )
            record: dict[str, object] = {
                "id": terminal_id,
                "kind": str(arguments.get("kind", "python")),
                "state": "idle",
                "purpose": str(arguments.get("purpose", "")),
                "runs": [],
                "events": [],
                "tools_executed": [],
            }
            self._terminals[terminal_id] = record
            return dict(record)
        if tool == "list":
            return [dict(item) for item in self._terminals.values()]
        if tool == "start":
            return self._terminal_start(arguments)
        if tool == "status":
            terminal_id = str(arguments.get("id", "main"))
            record = self._terminals.get(terminal_id)
            if record is None:
                raise AutomataToolError(
                    "terminal.not_found", f"terminal {terminal_id} does not exist"
                )
            return dict(record)
        if tool == "run":
            return self._terminal_run(arguments)
        if tool == "read":
            terminal_id = str(arguments.get("id", "main"))
            record = self._terminals.get(terminal_id, {})
            proc = self._terminal_procs.get(terminal_id)
            text = proc.stdout() if proc is not None else str(record.get("stdout", ""))
            return {
                "id": terminal_id,
                "cursor": "c0",
                "text": text,
                "truncated": False,
            }
        if tool == "wait":
            terminal_id = str(arguments.get("id", "main"))
            proc = self._terminal_procs.get(terminal_id)
            if proc is None:
                return {"met": True, "timed_out": False, "state": "idle"}
            timeout_ms = int(cast("int", arguments.get("timeout_ms", 30_000)))
            run_id = arguments.get("run_id")
            met = proc.wait(None if run_id is None else str(run_id), timeout_ms)
            result = proc.take_result(None if run_id is None else str(run_id))
            return {
                "met": met,
                "timed_out": not met,
                "state": "idle" if met else "running",
                "run": result,
            }
        if tool == "notify":
            return {"subscribed": True, "id": str(arguments.get("id", ""))}
        if tool in {"interrupt", "terminate"}:
            terminal_id = str(arguments.get("id", "main"))
            proc = self._terminal_procs.get(terminal_id)
            if proc is not None:
                if tool == "terminate":
                    proc.terminate()
                    self._terminal_procs.pop(terminal_id, None)
                else:
                    proc.interrupt()
            if terminal_id in self._terminals:
                self._terminals[terminal_id]["state"] = (
                    "terminated" if tool == "terminate" else "idle"
                )
            return {
                "id": terminal_id,
                "state": "terminated" if tool == "terminate" else "idle",
            }
        if tool == "update":
            terminal_id = str(arguments.get("id", "main"))
            record = self._terminals.get(terminal_id)
            if record is None:
                raise AutomataToolError(
                    "terminal.not_found", f"terminal {terminal_id} does not exist"
                )
            record["purpose"] = str(arguments.get("purpose", ""))
            return dict(record)
        raise AutomataToolError("tool.unknown", f"unknown automata.terminal.{tool}")

    def _terminal_start(self, arguments: dict[str, object]) -> object:
        refusal = shell_refusal("terminal.start", arguments)
        if refusal is not None:
            raise AutomataToolError("automata.policy.shell_forbidden", refusal)
        argv = arguments.get("argv")
        if (
            not isinstance(argv, (list, tuple))
            or not argv
            or not all(isinstance(item, str) for item in argv)
        ):
            raise AutomataToolError(
                "terminal.invalid_argument", "argv must be a non-empty list of strings"
            )
        terminal_id = str(arguments["id"])
        try:
            result = self._bridge("proc.run", {"argv": list(argv), "timeout_ms": 60000})
        except AutomataToolError as error:
            raise AutomataToolError("terminal.unavailable", error.message) from error
        if not isinstance(result, dict):
            result = {}
        exit_code = result.get("exit_code")
        record: dict[str, object] = {
            "id": terminal_id,
            "kind": "program",
            "state": "exited",
            "run_state": "ok" if exit_code == 0 else "error",
            "exit_code": exit_code,
            "timed_out": bool(result.get("timed_out", False)),
            "argv": list(argv),
            "stdout": str(result.get("stdout", "")),
            "stderr": str(result.get("stderr", "")),
            "runs": [dict(result)],
            "events": [],
            "tools_executed": [],
        }
        self._terminals[terminal_id] = record
        return dict(record)

    def _terminal_run(self, arguments: dict[str, object]) -> object:
        terminal_id = str(arguments.get("id", "main"))
        record = self._terminals.get(terminal_id)
        if record is None:
            raise AutomataToolError(
                "terminal.not_found", f"terminal {terminal_id} does not exist"
            )
        if record.get("kind", "python") != "python":
            raise AutomataToolError(
                "terminal.invalid_state", f"{terminal_id} is not a Python terminal"
            )
        code = str(arguments["code"])
        timeout_ms = int(cast("int", arguments.get("timeout_ms", 30_000)))
        proc = self._terminal_procs.get(terminal_id)
        if proc is None:
            proc = _TerminalProcess(self, record)
            self._terminal_procs[terminal_id] = proc
        return proc.run(code, "chat", terminal_id, timeout_ms)

    def drain_symbols(self) -> list[dict[str, object]]:
        """Take and clear the symbol changes accumulated while a cell ran."""
        pending = self._pending_symbols
        self._pending_symbols = []
        return pending


def dynamic_tool_specs(tools: object) -> dict[str, ToolSpec]:
    """Return ToolSpecs for one installed ToolsRoot outside the static table."""
    from automata_runtime.repl_tools import ToolFunction  # noqa: PLC0415

    specs: dict[str, ToolSpec] = {}
    namespaces = cast("tuple[str, ...]", getattr(tools, "namespaces", ()))
    for namespace in namespaces:
        package = getattr(tools, str(namespace))
        for member in dir(package):
            if member.startswith("_"):
                continue
            function = getattr(package, member, None)
            if not isinstance(function, ToolFunction):
                continue
            canonical = f"automata.{namespace}.{member}"
            if canonical in TOOLS_BY_CANONICAL:
                continue
            specs[canonical] = LegacyAutomataTransport._spec(  # noqa: SLF001
                str(namespace), member, function
            )
    return specs


def legacy_context() -> AutomataContext:
    """Return the process's canonical automata context backed by the bridge."""
    transport = LegacyAutomataTransport()
    return AutomataContext(
        chat_session_id="legacy",
        terminal_id="main",
        transport=transport,
        repl_tools_provider=lambda: (transport.dynamic_specs(), {}),
    )


def bind_legacy_automata(context: AutomataContext) -> object:
    """Return the canonical automata root for one legacy cell context."""
    del context
    return get_root()
