"""One REPL-Tool call in its own process.

The kernel spawns this worker for each tool call, with the package directory
on its private import path, performs the declared call under the runtime audit
hook's tool scope, and writes one JSON answer line. Stdout from the tool is
redirected to stderr so a print cannot be mistaken for the answer, matching the
existing skill worker contract.
"""

from __future__ import annotations

import contextlib
import importlib
import inspect
import json
import os
import sys
from typing import TYPE_CHECKING

from automata_runtime.policy import audit

if TYPE_CHECKING:
    from collections.abc import Callable


def _with_documentation(
    function: object,
    args: list[object],
    kwargs: dict[str, object],
    detail: str,
) -> str:
    """Append the tool's usage and docstring when argument binding failed."""
    if not callable(function):
        return detail
    try:
        inspect.signature(function).bind(*args, **kwargs)
    except TypeError:
        try:
            signature = str(inspect.signature(function))
        except TypeError, ValueError:
            signature = "(*args, **kwargs)"
        doc = inspect.getdoc(function) or ""
        name = getattr(function, "__name__", "tool")
        documented = f"usage: {name}{signature}"
        if doc:
            documented = f"{documented}\n{doc}"
        return f"{detail}\n\n{documented}"
    except ValueError:
        return detail
    return detail


def _error_payload(
    error: BaseException,
    function: object | None,
    args: list[object],
    kwargs: dict[str, object],
) -> dict[str, object]:
    """Format one tool failure into the worker's JSON error shape."""
    detail = str(error)
    code = getattr(error, "code", None)
    if code:
        detail = f"{type(error).__name__} [{code}]: {detail}"
    else:
        detail = f"{type(error).__name__}: {detail}"
    if isinstance(error, TypeError):
        detail = _with_documentation(function, args, kwargs, detail)
    return {"ok": False, "error": detail}


def _run_call(
    function: Callable[..., object],
    args: list[object],
    kwargs: dict[str, object],
    scope: dict[str, object],
) -> dict[str, object]:
    """Run one loaded tool under its audit scope and return the answer."""
    try:
        audit.install(block=True)
        with audit.expected("repl-tool:" + json.dumps(scope, sort_keys=True)):
            value = function(*args, **kwargs)
        json.dumps(value)
    except Exception as error:  # noqa: BLE001
        return _error_payload(error, function, args, kwargs)
    return {"ok": True, "value": value}


def main() -> int:
    """Run one worker request and return the process exit code."""
    wire = os.dup(1)
    os.dup2(2, 1)
    line = sys.stdin.readline()
    if not line:
        return _emit(wire, {"ok": False, "error": "worker received no request"})
    try:
        directory, module_name, attribute, args, kwargs, scope = _parse_request(line)
    except Exception as error:  # noqa: BLE001
        return _emit(
            wire,
            {"ok": False, "error": f"bad request: {type(error).__name__}: {error}"},
        )
    sys.path.insert(0, directory)
    try:
        try:
            module = importlib.import_module(module_name)
            function: Callable[..., object] = getattr(module, attribute)
        except Exception as error:  # noqa: BLE001
            return _emit(wire, _error_payload(error, None, args, kwargs))
        return _emit(wire, _run_call(function, args, kwargs, scope))
    finally:
        with contextlib.suppress(ValueError):
            sys.path.remove(directory)


def _write_all(fd: int, data: bytes) -> None:
    """Write all bytes to a descriptor, handling short writes."""
    written = 0
    while written < len(data):
        written += os.write(fd, data[written:])


def _write_line(fd: int, payload: dict[str, object]) -> None:
    """Write one JSON answer line without closing the persistent stream."""
    _write_all(fd, (json.dumps(payload) + "\n").encode("utf-8"))


def _parse_request(
    line: str,
) -> tuple[str, str, str, list[object], dict[str, object], dict[str, object]]:
    """Decode one request line into the fields the worker executes."""
    request = json.loads(line)
    return (
        str(request["directory"]),
        str(request["module"]),
        str(request["attribute"]),
        list(request.get("args", [])),
        dict(request.get("kwargs", {})),
        dict(request["scope"]),
    )


def _child_main(
    read_fd: int,
    write_fd: int,
    wire: int,
    job: tuple[
        Callable[..., object], list[object], dict[str, object], dict[str, object]
    ],
) -> None:
    """Run one forked call and exit without touching the parent."""
    function, args, kwargs, scope = job
    os.close(read_fd)
    os.close(wire)
    devnull = os.open(os.devnull, os.O_RDONLY)
    if devnull != 0:
        os.dup2(devnull, 0)
        os.close(devnull)
    status = 0
    try:
        payload = _run_call(function, args, kwargs, scope)
        _write_all(write_fd, (json.dumps(payload) + "\n").encode("utf-8"))
    except BaseException:  # noqa: BLE001 - the parent reports the exit
        status = 1
    finally:
        with contextlib.suppress(OSError):
            os.close(write_fd)
        with contextlib.suppress(Exception):
            sys.stdout.flush()
            sys.stderr.flush()
        os._exit(status)


def _fork_call(
    wire: int,
    function: Callable[..., object],
    args: list[object],
    kwargs: dict[str, object],
    scope: dict[str, object],
) -> bytes:
    """Fork a clean child for one call and return its response line."""
    read_fd, write_fd = os.pipe()
    pid = os.fork()
    if pid == 0:
        _child_main(read_fd, write_fd, wire, (function, args, kwargs, scope))
    os.close(write_fd)
    chunks: list[bytes] = []
    while True:
        chunk = os.read(read_fd, 65536)
        if not chunk:
            break
        chunks.append(chunk)
    os.close(read_fd)
    _, status = os.waitpid(pid, 0)
    data = b"".join(chunks)
    if data:
        return data if data.endswith(b"\n") else data + b"\n"
    code = os.waitstatus_to_exitcode(status)
    return (json.dumps({"ok": False, "error": f"worker exited {code}"}) + "\n").encode(
        "utf-8"
    )


def _serve_once(line: str, wire: int) -> None:
    """Answer one request line on the preloaded parent."""
    try:
        directory, module_name, attribute, args, kwargs, scope = _parse_request(line)
    except Exception as error:  # noqa: BLE001
        _write_line(
            wire,
            {"ok": False, "error": f"bad request: {type(error).__name__}: {error}"},
        )
        return
    inserted = directory not in sys.path
    if inserted:
        sys.path.insert(0, directory)
    try:
        try:
            module = importlib.import_module(module_name)
            function: Callable[..., object] = getattr(module, attribute)
        except Exception as error:  # noqa: BLE001
            _write_line(wire, _error_payload(error, None, args, kwargs))
            return
        data = _fork_call(wire, function, args, kwargs, scope)
        _write_all(wire, data)
    finally:
        if inserted:
            with contextlib.suppress(ValueError):
                sys.path.remove(directory)


def _serve() -> int:
    """Serve calls from one preloaded parent, forking a clean child per call.

    The parent imports the package once (imports happen before the audit hook
    in the one-shot worker too). Each call forks a child that installs the
    audit hook, runs in its scope, and exits, so module-level state cannot leak
    between calls while the interpreter startup and import cost is paid once.
    """
    wire = os.dup(1)
    os.dup2(2, 1)
    while True:
        line = sys.stdin.readline()
        if not line:
            with contextlib.suppress(OSError):
                os.close(wire)
            return 0
        _serve_once(line, wire)


def _emit(fd: int, payload: dict[str, object]) -> int:
    try:
        _write_all(fd, (json.dumps(payload) + "\n").encode("utf-8"))
    except OSError:
        return 1
    finally:
        os.close(fd)
    return 0


if __name__ == "__main__":
    raise SystemExit(_serve() if "--serve" in sys.argv[1:] else main())
