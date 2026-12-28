"""A stub runtime: the protocol fixture the conformance suite drives.

This is **not** the runtime. ``R2.2`` owns the interpreter, the venv, the
snapshot and the interrupt mechanism. This file exists because ``R2.1`` needs a
peer that speaks the wire from a real child process, so the supervisor's
spawn, its pipes, its frame loop and its shutdown drain are exercised end to
end rather than only against an in-process script.

The cell's ``code`` is a **directive**, not Python:

===========================  ===================================================
directive                    what the stub answers
===========================  ===================================================
``ok``                       ``done`` with ``status: ok`` and ``result: "3"``
``raise``                    ``done`` with ``status: error``, kind ``cell_error``
``stderr``                   two ``stderr`` events, then ``done``
``display``                  one ``display`` fact, then ``done``
``big``                      ``result.txt`` written beside the cell, ``done``
                             carrying ``result_artifact``
``interrupt``                waits for an ``interrupt`` frame, then ``done`` with
                             ``status: interrupted``
``protocol-error``           a ``protocol_error`` event, then ``done``
``exit``                     an ``exit`` frame, then the process ends
anything else                ``done`` with ``status: ok`` and no result
===========================  ===================================================

Every frame it writes is one the host's decoder accepts, which is the point:
a stub that could not be read would prove nothing about the wire.

Exit codes: 0 when the stream ended or a ``shutdown`` was served, 2 when its
own standard input disappeared mid-frame.
"""

from __future__ import annotations

import json
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING

from automata_runtime import protocol, wire

if TYPE_CHECKING:
    from collections.abc import Callable

RUNTIME_VERSION = "0.1.0-stub"
PYTHON_VERSION = ".".join(str(part) for part in sys.version_info[:3])


class _InterruptPending:
    """Whether an interrupt arrived while no cell was running.

    A holder rather than a module-level ``bool``: both the frame loop and the
    cell's answer write it, and a rebinding is what `PLW0603` refuses. The type
    is the state's own, so no two names for it can drift.
    """

    value: bool = False


#: `PROTOCOL.md` says an interrupt that arrives with no cell in flight applies
#: to the next cell, because a caller that cancels a cell it just asked for
#: means to cancel that cell rather than to lose the request. The stub holds the
#: flag; the real runtime (R2.2) owns the mechanism.
INTERRUPT_PENDING = _InterruptPending()


def write_frame(frame: dict[str, object]) -> None:
    """Write one frame as a line, refusing anything that would break framing."""
    wire.write_frame(1, frame)


def read_frame() -> dict[str, object] | None:
    """Read one request frame, or ``None`` at end of stream."""
    return wire.read_frame()


def file_report(path: str) -> dict[str, object]:
    """Report the `{path, bytes}` object a `done` frame carries for a file."""
    try:
        size = Path(path).stat().st_size
    except OSError:
        size = 0
    return {"path": path, "bytes": size}


def done(request: dict[str, object], **extra: object) -> dict[str, object]:
    """Build a `done` frame for `request`, with the required fields filled in."""
    frame: dict[str, object] = {
        "event": "done",
        "id": request["id"],
        "status": "ok",
        "stdout": file_report(str(request["stdout"])),
        "stderr": file_report(str(request["stderr"])),
        "duration_ms": 1,
    }
    frame.update(extra)
    return frame


class _Cell:
    """One `execute` request, unpacked once for the directive that answers it.

    The directive is a word, not Python, and one answer per word is a table
    rather than eleven `if` statements: `serve_execute` is the pending check and
    a lookup, and a request that names no word falls to :meth:`other`. Each
    answer is the frame the old chain wrote, unchanged.
    """

    def __init__(self, request: dict[str, object]) -> None:
        """Unpack the request's directive and the two paths its answer writes."""
        self.request = request
        self.directive = str(request.get("code", "")).strip()
        self.stdout_path = str(request["stdout"])
        self.stderr_path = str(request["stderr"])

    def interrupted(self) -> dict[str, object]:
        """Answer with the cancellation frame the host asked for."""
        return done(
            self.request,
            status="interrupted",
            error={
                "kind": "interrupted",
                "message": "interrupted by the host",
            },
        )

    def ok(self) -> dict[str, object]:
        """Write `3` to the cell's stdout and report it as the result."""
        with Path(self.stdout_path).open("w", encoding="utf-8") as handle:
            handle.write("3\n")
        return done(self.request, result="3")

    def raise_cell(self) -> dict[str, object]:
        """Answer with the error frame a `ZeroDivisionError` produces."""
        return done(
            self.request,
            status="error",
            error={
                "kind": "cell_error",
                "message": "ZeroDivisionError: division by zero",
                "traceback": "Traceback (most recent call last):\n  1/0\n"
                "ZeroDivisionError: division by zero",
            },
        )

    def stderr(self) -> dict[str, object]:
        """Emit two `stderr` events' worth of text, then the `done` frame."""
        text, truncated = protocol.truncate("a warning from the cell\n")
        write_frame(
            {
                "event": "stderr",
                "id": self.request["id"],
                "text": text,
                "truncated": truncated,
            }
        )
        with Path(self.stderr_path).open("w", encoding="utf-8") as handle:
            handle.write(text)
        return done(self.request)

    def display(self) -> dict[str, object]:
        """Emit one typed display fact, the shape a cell's `ui.diff` writes."""
        # A fact, never a drawing: the host collects it and a client would draw
        # it.
        write_frame(
            {
                "event": "display",
                "id": self.request["id"],
                "kind": "diff",
                "data": {
                    "path": "stub.txt",
                    "hunks": [{"line": 1, "removed": ["before"], "added": ["after"]}],
                },
            }
        )
        return done(self.request)

    def big(self) -> dict[str, object]:
        """Write a value too large to travel inline beside the cell, and name it."""
        text = "x" * (protocol.RESULT_INLINE_CAP_CHARS + 1)
        result_path = str(Path(self.stdout_path).parent / "result.txt")
        with Path(result_path).open("w", encoding="utf-8") as handle:
            handle.write(text)
        return done(
            self.request,
            result_artifact={"path": result_path, "bytes": len(text)},
        )

    def interrupt(self) -> dict[str, object] | None:
        """Wait for the `interrupt` frame a cancelled cell is owed."""
        # The cell runs until the host interrupts it. The interrupt is a frame
        # on the same stream, which is why the stub reads while "running".
        while True:
            frame = read_frame()
            if frame is None:
                return None
            if frame.get("type") == "interrupt":
                return self.interrupted()

    def protocol_error(self) -> dict[str, object]:
        """Emit a `protocol_error` event for a request that named no directive."""
        write_frame(
            {
                "event": "protocol_error",
                "message": "the request named no directive",
            }
        )
        return done(self.request)

    def exit(self) -> None:
        """Write the `exit` frame; the frame loop then ends the process."""
        write_frame({"event": "exit", "status": "ok"})

    def other(self) -> dict[str, object]:
        """Answer a directive the stub does not know with an empty `done`."""
        return done(self.request)


#: The directive table: one answer per word the stub documents. `raise` is a
#: keyword, so its answer is spelled :meth:`_Cell.raise_cell`.
_ANSWERS: dict[str, Callable[[_Cell], dict[str, object] | None]] = {
    "ok": _Cell.ok,
    "raise": _Cell.raise_cell,
    "stderr": _Cell.stderr,
    "display": _Cell.display,
    "big": _Cell.big,
    "interrupt": _Cell.interrupt,
    "protocol-error": _Cell.protocol_error,
    "exit": _Cell.exit,
}


def serve_execute(request: dict[str, object]) -> dict[str, object] | None:
    """Answer one `execute`, or ``None`` when the stub is leaving."""
    cell = _Cell(request)
    if INTERRUPT_PENDING.value:
        # The cancel arrived before the cell started, which is the ordering a
        # caller cannot control. It applies to this cell rather than being lost.
        INTERRUPT_PENDING.value = False
        return cell.interrupted()
    answer = _ANSWERS.get(cell.directive, _Cell.other)
    return answer(cell)


def main() -> int:
    """Speak the protocol until the stream ends."""
    write_frame(
        {
            "event": "ready",
            "protocol": protocol.KERNEL_PROTOCOL,
            "runtime": RUNTIME_VERSION,
            "python": PYTHON_VERSION,
        }
    )
    while True:
        try:
            request = read_frame()
        except json.JSONDecodeError as error:
            write_frame(
                {
                    "event": "protocol_error",
                    "message": f"unreadable request: {error.msg}",
                }
            )
            continue
        if request is None:
            return 0
        kind = request.get("type")
        if kind == "execute":
            started = time.monotonic()
            frame = serve_execute(request)
            if frame is None:
                return 0
            frame["duration_ms"] = max(1, int((time.monotonic() - started) * 1000))
            write_frame(frame)
        elif kind == "interrupt":
            # Nothing is running, so the request applies to the next cell rather
            # than being dropped: a caller that cancels a cell it has just asked
            # for means to cancel that cell.
            INTERRUPT_PENDING.value = True
        elif kind == "shutdown":
            write_frame({"event": "exit", "status": "ok"})
            return 0
        else:
            write_frame(
                {
                    "event": "protocol_error",
                    "id": request.get("id"),
                    "message": f"unknown request type {kind!r}",
                }
            )


if __name__ == "__main__":
    raise SystemExit(main())
