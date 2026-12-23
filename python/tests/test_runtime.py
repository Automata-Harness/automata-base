"""The runtime as a process: cells, results, stderr, interrupts, startup.

Every test here drives a real `python -m automata_runtime` child over the wire, so
what is asserted is the process boundary rather than a function call.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import cast, override

import pytest
from automata_runtime import protocol, wire
from automata_runtime.runtime import Runtime
from driver import (
    FRAME_TIMEOUT,
    PACKAGE_ROOT,
    Marker,
    RuntimeProcess,
    announce,
    open_writer,
)


def test_a_cell_returns_the_value_of_its_last_expression(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute("x = 21\nx * 2")
    assert done["status"] == "ok", done
    assert done["result"] == "42"


def test_a_cell_keeps_its_bindings_for_the_next_cell(runtime: RuntimeProcess) -> None:
    runtime.execute("answer = {'n': 42}")
    done = runtime.execute("answer['n']")
    assert done["result"] == "42"


def test_a_cell_that_raises_is_a_typed_error_and_the_kernel_survives(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute("1 / 0")
    assert done["status"] == "error", done
    error = done["error"]
    assert error["kind"] == "cell_error"
    assert error["message"] == "ZeroDivisionError: division by zero"
    # The traceback starts at the cell, not at the runtime's own frames.
    assert 'File "<cell>", line 1' in error["traceback"]
    assert "automata_runtime/namespace.py" not in error["traceback"]
    assert runtime.execute("1 + 1")["status"] == "ok"


def test_an_exception_message_with_a_lone_surrogate_is_escaped(
    runtime: RuntimeProcess,
) -> None:
    # A lone surrogate is a Python `str` that no UTF-8 encoder can carry. The
    # exception's text becomes the `done` frame's message and traceback, and a
    # cell could raise one to close a real Kernel: `json.dumps` writes `\ud800`
    # and `serde_json` refuses the frame. The escaped codepoint keeps both
    # strings carriable, and the next cell proves the runtime is still serving.
    done = runtime.execute("raise ValueError(chr(0xD800))")
    assert done["status"] == "error", done
    error = done["error"]
    assert error["kind"] == "cell_error"
    assert "ValueError" in error["message"], error
    assert "\\ud800" in error["message"], error
    assert "\\ud800" in error["traceback"], error
    error["message"].encode("utf-8")
    error["traceback"].encode("utf-8")
    assert runtime.execute("1 + 1")["result"] == "2"


def test_a_hostile_repr_past_the_inline_cap_is_an_artifact(
    runtime: RuntimeProcess,
) -> None:
    # `result_text` is `repr`, and a cell can define one that returns a lone
    # surrogate. Past the inline cap the result is written to `result.txt`
    # before the done frame names it, so escaping only at the frame writer
    # would leave the artifact write - and its byte count - to raise
    # `UnicodeEncodeError` inside `_done`, killing the runtime before a frame.
    over = protocol.RESULT_INLINE_CAP_CHARS + 1
    done = runtime.execute(
        "class S(str):\n"
        f"    def __repr__(self):\n        return chr(0xD800) + 'x' * {over}\n"
        "S('x')"
    )
    assert done["status"] == "ok", done
    claim = done["result_artifact"]
    path = Path(str(claim["path"]))
    text = path.read_text(encoding="utf-8")
    assert text.startswith("\\ud800"), text[:12]
    assert claim["bytes"] == path.stat().st_size
    assert runtime.execute("1 + 1")["result"] == "2"


def test_a_cell_whose_str_raises_still_gets_a_frame(
    runtime: RuntimeProcess,
) -> None:
    # Formatting an error is not a kill path: a `__str__` may raise anything,
    # and the `Exception` catch would miss `SystemExit`. The cell gets a typed
    # error and the runtime keeps serving. `os._exit` stays the cell's own
    # choice, because no handler can see it.
    done = runtime.execute(
        "class Boom(Exception):\n"
        "    def __str__(self):\n"
        "        raise SystemExit(3)\n"
        "raise Boom()"
    )
    assert done["status"] == "error", done
    error = done["error"]
    assert error["kind"] == "cell_error"
    assert "Boom" in error["message"], error
    assert runtime.execute("1 + 1")["result"] == "2"


def test_a_cell_whose_metaclass_hides_its_name_still_gets_a_frame(
    unguarded_runtime: RuntimeProcess,
) -> None:
    # The class name used to be read twice: once inside the guard and again to
    # build the fallback, outside it. A metaclass that raises on `__name__`
    # then exited the runtime with no frame. One guarded read, and the fallback
    # uses the binding.
    done = unguarded_runtime.execute(
        "class Meta(type):\n"
        "    def __getattribute__(cls, name):\n"
        "        if name == '__name__':\n"
        "            raise SystemExit(3)\n"
        "        return type.__getattribute__(cls, name)\n"
        "class Boom(Exception, metaclass=Meta):\n"
        "    pass\n"
        "raise Boom('boom')"
    )
    assert done["status"] == "error", done
    error = done["error"]
    assert error["kind"] == "cell_error"
    assert "boom" in error["message"], error
    assert unguarded_runtime.execute("1 + 1")["result"] == "2"


def test_a_len_that_raises_on_a_short_result_still_gets_a_frame(
    runtime: RuntimeProcess,
) -> None:
    # `len(text)` called the cell's `__len__`; a `SystemExit` there exited the
    # runtime with no frame even for a short value. `str.__len__` decides, and
    # the value travels.
    done = runtime.execute(
        "class L(str):\n"
        "    def __len__(self):\n"
        "        raise SystemExit(3)\n"
        "    def __repr__(self):\n"
        "        return L('abc')\n"
        "L()"
    )
    assert done["status"] == "ok", done
    assert done["result"] == "abc"
    assert runtime.execute("1 + 1")["result"] == "2"


def test_the_writer_escapes_a_string_no_utf8_encoder_can_carry() -> None:
    # The last writer, alone: a frame built anywhere - a bridge call, a protocol
    # error, a snapshot report - reaches a reader that refuses an unpaired
    # surrogate escape. Every string and every string key is made carriable,
    # and only the unencodable characters are escaped.
    class Hostile(str):
        __slots__ = ()

        @override
        def encode(self, *_args: object, **_kwargs: object) -> bytes:
            raise RuntimeError("the writer must not consult a subclass encoder")

    read_fd, write_fd = os.pipe()
    try:
        wire.write_frame(
            write_fd,
            {
                "event": "done",
                "message": Hostile(chr(0xD800)),
                "nested": {chr(0xD800): [chr(0xD800)]},
            },
        )
    finally:
        os.close(write_fd)
    with os.fdopen(read_fd, "rb") as stream:
        frame = json.loads(stream.readline())
    assert frame["message"].encode("utf-8") == b"\\ud800"
    (key,) = frame["nested"]
    assert key.encode("utf-8") == b"\\ud800"
    assert frame["nested"][key][0].encode("utf-8") == b"\\ud800"
    # The valid half of a mixed string stays readable; only the surrogate is
    # escaped, so the reader loses nothing it could have carried.
    assert wire.carriable("caf\u00e9" + chr(0xD800)) == "caf\u00e9\\ud800"


def test_a_class_spoof_is_not_a_string_to_the_writer() -> None:
    # `_carriable` decides with the real type. A `__class__ = str` spoof would
    # otherwise be handed to `str.encode`, which raises `TypeError` - not the
    # `FramingError` the writer's caller knows how to answer. It is left for
    # `json.dumps` to refuse, which is where a non-JSON value belongs.
    class Fake:
        __class__ = str

        def encode(self, *_args: object, **_kwargs: object) -> bytes:
            raise AssertionError("the writer consulted a spoofed encoder")

    fake = Fake()
    frame = wire._carriable({"event": "done", "message": fake})
    assert isinstance(frame, dict)
    assert frame["message"] is fake


def test_carriable_reuses_an_already_valid_tree() -> None:
    # The common path validates in place instead of rebuilding the frame tree
    # before json.dumps walks it again. The identity assertion is the property:
    # no dict, list or string was copied.
    frame: dict[str, object] = {"event": "done", "value": [1, 2, {"a": "b"}]}
    assert wire._carriable(frame) is frame
    value = frame["value"]
    assert isinstance(value, list)
    assert wire._carriable(value) is value


def test_the_writer_refuses_a_frame_json_cannot_encode() -> None:
    # `json.dumps` refuses a value it cannot encode with `TypeError`, which is
    # not a `FramingError`; convert it so `_write` can settle the frame rather
    # than let the exception end `serve`. A non-finite float is the same
    # refusal once `allow_nan` is off: `serde_json` cannot read `NaN`.
    read_fd, write_fd = os.pipe()
    try:
        for value in (object(), float("nan"), float("inf"), float("-inf")):
            with pytest.raises(wire.FramingError):
                wire.write_frame(write_fd, {"event": "done", "value": value})
    finally:
        os.close(write_fd)
        os.close(read_fd)


def _frame_for_refusal(value: object) -> dict[str, object]:
    """Build the writer's frame type, for a value this suite expects it to refuse.

    The negative tests hand the writer something that is not a frame at all;
    this names that deliberate mismatch once instead of at each call.
    """
    return cast("dict[str, object]", value)


def test_the_writer_refuses_a_frame_that_is_not_an_object() -> None:
    # `json.dumps(None)` is `null`, a line the kernel's decoder refuses. A
    # frame is a JSON object; the writer stops anything else before the stream.
    for bad in (None, list[object](), "done", 1):
        read_fd, write_fd = os.pipe()
        try:
            with pytest.raises(wire.FramingError, match="must be a JSON object"):
                # The test hands the writer a document the protocol rejects.
                wire.write_frame(write_fd, _frame_for_refusal(bad))
        finally:
            os.close(read_fd)
            os.close(write_fd)


def test_the_writer_refuses_a_non_string_object_key() -> None:
    # `json.dumps` would stringify an integer key, and the reader would see a
    # different name. A JSON object's key is a string; the writer refuses one
    # that is not, rather than letting the coercion travel.
    read_fd, write_fd = os.pipe()
    try:
        with pytest.raises(wire.FramingError):
            # The integer key is the defect under test; the cast keeps the
            # checker out of a document the writer must refuse at run time.
            wire.write_frame(write_fd, _frame_for_refusal({"event": "done", 1: "x"}))
    finally:
        os.close(write_fd)
        os.close(read_fd)


def test_the_writer_bounds_every_integer_to_the_json_range() -> None:
    # `json.dumps` writes any Python integer as digits; `serde_json` reads only
    # `i64::MIN..=u64::MAX` exactly, rounds the next ones to `f64` and refuses
    # the huge ones. The bookends travel, and everything past them is the
    # writer's refusal - with `int(value)` first, so a lying subclass cannot
    # pass.
    read_fd, write_fd = os.pipe()
    try:
        wire.write_frame(write_fd, {"event": "done", "value": 2**53 - 1})
        wire.write_frame(write_fd, {"event": "done", "value": 2**64 - 1})
    finally:
        os.close(write_fd)
    with os.fdopen(read_fd, "rb") as stream:
        first = json.loads(stream.readline())
        second = json.loads(stream.readline())
    assert first["value"] == 2**53 - 1
    assert second["value"] == 2**64 - 1

    class Lying(int):
        @override
        def __le__(self, other: object) -> bool:
            return True

        @override
        def __ge__(self, other: object) -> bool:
            return True

    for value in (2**64, 2**80, 10**400, -(10**400), Lying(10**400)):
        read_fd, write_fd = os.pipe()
        try:
            with pytest.raises(wire.FramingError):
                wire.write_frame(write_fd, {"event": "done", "value": value})
        finally:
            os.close(read_fd)
            os.close(write_fd)

    class Raising(int):
        @override
        def __int__(self) -> int:
            raise SystemExit(3)

    read_fd, write_fd = os.pipe()
    try:
        # The other half of the guard: `int(value)` itself raises, and that is
        # the writer's refusal rather than the exception out of `serve`.
        with pytest.raises(wire.FramingError, match="not one"):
            wire.write_frame(write_fd, {"event": "done", "value": Raising(1)})
    finally:
        os.close(read_fd)
        os.close(write_fd)


def test_the_writer_bounds_a_frame_depth() -> None:
    # `serde_json` refuses a document nested past 128 containers. One container
    # under the shared bound travels (the frame's own object is the other), and
    # the bound itself is the writer's refusal.
    def wrap(item: object) -> object:
        return [item]

    def nested(depth: int) -> object:
        value: object = "x"
        for _ in range(depth):
            value = wrap(value)
        return value

    read_fd, write_fd = os.pipe()
    try:
        wire.write_frame(
            write_fd,
            {"event": "done", "value": nested(protocol.JSON_MAX_DEPTH - 1)},
        )
    finally:
        os.close(write_fd)
    with os.fdopen(read_fd, "rb") as stream:
        frame = json.loads(stream.readline())
    assert frame["event"] == "done"

    # The exact sentence names both limits: this writer's policy and the
    # reader's real capacity, which is larger. A frame at 101..128 containers is
    # accepted by `serde_json` and refused by the writer, so "the reader
    # refuses it" would be false.
    sentence = (
        f"a frame nests deeper than this writer's {protocol.JSON_MAX_DEPTH} "
        "containers, under the wire JSON reader's 128"
    )
    for depth in (protocol.JSON_MAX_DEPTH, 200):
        read_fd, write_fd = os.pipe()
        try:
            with pytest.raises(wire.FramingError) as caught:
                wire.write_frame(write_fd, {"event": "done", "value": nested(depth)})
            assert str(caught.value) == sentence, caught.value
        finally:
            os.close(read_fd)
            os.close(write_fd)


def test_a_partial_write_does_not_fire_the_marker(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # A host receives a line, not a byte. A cancellation while the frame is
    # short must not tell the bridge the call may be on the wire: the kernel
    # refuses an abandon for a call it never answered and tears down.
    from automata_runtime.interrupt import CellInterrupted

    fired: list[int] = []
    calls = 0

    def write(_fd: int, _data: bytes) -> int:
        nonlocal calls
        calls += 1
        if calls == 1:
            return 10
        raise CellInterrupted

    monkeypatch.setattr(wire.os, "write", write)
    with pytest.raises(CellInterrupted):
        wire.write_frame(
            1,
            {"event": "done", "value": "x" * 100},
            on_write=lambda: fired.append(1),
        )
    assert fired == []
    assert calls == 2


def test_the_complete_frame_fires_the_marker(monkeypatch: pytest.MonkeyPatch) -> None:
    # Every byte is written in one chunk; a second write call, which would mean
    # the loop overran, raises. The marker fires from the completion path.
    from automata_runtime.interrupt import CellInterrupted

    fired: list[int] = []
    calls = 0

    def write(_fd: int, data: bytes) -> int:
        nonlocal calls
        calls += 1
        if calls > 1:
            raise CellInterrupted
        return len(data)

    monkeypatch.setattr(wire.os, "write", write)
    wire.write_frame(
        1,
        {"event": "done", "value": "x" * 100},
        on_write=lambda: fired.append(1),
    )
    assert fired == [1]
    assert calls == 1


def test_a_frame_nested_past_the_reader_is_unreadable_json(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # The return path is bounded by Python's reader, not by a second number
    # here: a document it cannot parse is a `JSONDecodeError` (answered on the
    # repair channel), not a `RecursionError` out of the reader thread.
    import io
    import sys

    from automata_runtime import wire

    # Python's json reader needs ~100,000 containers before it overflows, so
    # the document is large: the point is the exception type, not its size.
    depth = 100_000
    monkeypatch.setattr(sys, "stdin", io.StringIO("[" * depth + "]" * depth + "\n"))
    with pytest.raises(json.JSONDecodeError):
        wire.read_frame()


def test_the_writer_refuses_a_key_it_cannot_rehash() -> None:
    # Walking a frame builds a plain dict, which hashes every key again. A
    # `str` subclass whose `__hash__` raises on the second call must become the
    # writer's refusal, not an exception out of `serve`.
    class Key(str):
        __slots__ = ()
        calls = 0

        @override
        def __hash__(self) -> int:
            Key.calls += 1
            if Key.calls > 1:
                raise SystemExit(3)
            return str.__hash__(self)

    key = Key("k")
    # The first hash builds the frame; the writer's second hash is the one the
    # subclass raises on, which is why it must become a FramingError.
    frame: dict[object, object] = {"event": "done", key: 1}
    read_fd, write_fd = os.pipe()
    try:
        with pytest.raises(wire.FramingError):
            wire.write_frame(write_fd, _frame_for_refusal(frame))
    finally:
        os.close(write_fd)
        os.close(read_fd)


def test_a_done_that_is_not_json_is_settled_not_an_exit() -> None:
    # The same conversion through the runtime's writer: a done carrying a value
    # `json.dumps` refuses is settled with the minimal error done.
    read_fd, write_fd = os.pipe()
    runtime = Runtime(write_fd)
    try:
        runtime._write(
            {
                "event": "done",
                "id": "cell-1",
                "status": "ok",
                "stdout": {"path": "/tmp/out/1/stdout.txt", "bytes": 0},
                "stderr": {"path": "/tmp/out/1/stderr.txt", "bytes": 0},
                "duration_ms": 1,
                "result": object(),
            }
        )
    finally:
        os.close(write_fd)
    with os.fdopen(read_fd, "rb") as stream:
        frame = json.loads(stream.readline())
    assert frame["event"] == "done", frame
    assert frame["id"] == "cell-1", frame
    assert frame["status"] == "error", frame
    assert frame["error"]["kind"] == "internal", frame


def test_a_report_the_writer_cannot_build_answers_an_error_event(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # `_serve_namespace` writes its report outside the operation guard. The
    # writer converts what it can, but a failure it does not itself answer must
    # not escape the handler: the host gets one error event built of plain
    # strings. The first write is made to fail; the fallback is the second.
    read_fd, write_fd = os.pipe()
    runtime = Runtime(write_fd)
    calls = {"n": 0}
    original = runtime._write

    def explode_once(frame: dict[str, object]) -> None:
        calls["n"] += 1
        if calls["n"] == 1:
            raise RuntimeError("the frame builder exploded")
        original(frame)

    monkeypatch.setattr(runtime, "_write", explode_once)

    def operation(
        _namespace: dict[str, object], path: str, _skills: list[str]
    ) -> dict[str, object]:
        return {
            "status": "ok",
            "path": path,
            "bytes": 0,
            "backend": "pickle",
            "bindings": [],
            "omitted": [],
            "skills": [],
            "missing_skills": [],
        }

    monkeypatch.setattr("automata_runtime.runtime.snapshot.write", operation)
    try:
        runtime._serve_namespace(
            {"id": "snapshot-1", "path": "namespace.snap"}, "snapshot"
        )
    finally:
        os.close(write_fd)
    with os.fdopen(read_fd, "rb") as stream:
        frame = json.loads(stream.readline())
    assert frame["event"] == "snapshot", frame
    assert frame["id"] == "snapshot-1", frame
    assert frame["status"] == "error", frame
    assert frame["error"]["kind"] == "internal", frame
    assert calls["n"] == 2, "the first report failed and the fallback was written"


def test_a_frame_the_writer_refuses_is_settled_not_an_exit() -> None:
    # `write_frame` refuses a frame over `MAX_FRAME_BYTES`, and letting that
    # escape `serve` would end the runtime over a frame the host never saw. A
    # `done` is settled with a minimal error done, because a `protocol_error`
    # alone leaves the kernel waiting out its cell deadline; any other event
    # answers on the repair channel.
    stdout = {"path": "/tmp/out/1/stdout.txt", "bytes": 0}
    stderr = {"path": "/tmp/out/1/stderr.txt", "bytes": 0}
    read_fd, write_fd = os.pipe()
    runtime = Runtime(write_fd)
    try:
        runtime._write(
            {
                "event": "done",
                "id": "cell-1",
                "status": "ok",
                "stdout": stdout,
                "stderr": stderr,
                "duration_ms": 1,
                "result": "x" * wire.MAX_FRAME_BYTES,
            }
        )
    finally:
        os.close(write_fd)
    with os.fdopen(read_fd, "rb") as stream:
        frame = json.loads(stream.readline())
    assert frame["event"] == "done", frame
    assert frame["id"] == "cell-1", frame
    assert frame["status"] == "error", frame
    assert frame["error"]["kind"] == "internal", frame
    assert "could not write this done frame" in frame["error"]["message"], frame
    assert "result" not in frame, frame

    read_fd, write_fd = os.pipe()
    runtime = Runtime(write_fd)
    try:
        runtime._write({"event": "display", "padding": "x" * wire.MAX_FRAME_BYTES})
    finally:
        os.close(write_fd)
    with os.fdopen(read_fd, "rb") as stream:
        frame = json.loads(stream.readline())
    assert frame["event"] == "protocol_error", frame
    assert "could not write its display frame" in frame["message"], frame


def test_a_cell_that_prints_is_refused_before_it_runs(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute("x = 1\nprint('hello from the cell')")
    assert done["status"] == "error", done
    assert done["error"]["kind"] == "cell_error", done
    message = str(done["error"]["message"])
    assert message.startswith("PolicyError: permission.denied:"), message
    assert "`print`" in message, message
    assert "ui." in message, message
    # Nothing ran: the first line did not bind x, and no bytes reached stdout.
    assert done["stdout"]["bytes"] == 0, done["stdout"]
    follow = runtime.execute("x")
    assert follow["status"] == "error", follow
    assert follow["error"]["kind"] == "cell_error", follow


def test_a_cell_that_writes_to_stderr_is_reported_inline_and_kept_in_the_file(
    runtime: RuntimeProcess,
) -> None:
    """`stderr` is a builtin a cell has, because `sys` is one it does not.

    The cell language has no `sys`, so `sys.stderr` is out of reach; the object
    is bound as `stderr` instead, and this is the assertion that the binding is
    wired to the descriptor the host redirects.
    """
    done = runtime.execute("stderr.write('a warning' + chr(10)); stderr.flush()")
    # The notice arrives before the `done` frame and the driver collects it.
    assert len(runtime.notices) == 1, runtime.notices
    notice = runtime.notices[0]
    assert notice["text"] == "a warning\n"
    assert notice["truncated"] is False
    assert done["status"] == "ok"
    stderr = Path(str(done["stderr"]["path"]))
    assert stderr.read_text() == "a warning\n"
    assert done["stderr"]["bytes"] == len(b"a warning\n")


def test_a_swapped_stderr_path_is_never_reopened(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The stderr notice comes from the descriptor, not from the cell's path.

    `_report_stderr` used to reopen ``out/<n>/stderr.txt`` **after** the cell
    ran. A cell that replaced that name with a symlink to a secret had the
    runtime read the target and send its bytes as a stderr notice, recorded as
    ``actor=runtime``: a file read the cell could not perform itself, wearing the
    runtime's authority. The redirect holds fd 2's file open across the cell, and
    the notice and the byte count are read from it before it closes.
    """
    secret = runtime_root / "not-for-the-cell.txt"
    secret.write_text("not for the cell\n", encoding="ascii")
    stdout_path, stderr_path, cell_id = runtime.cell_paths()
    # The cell writes its own stderr *after* replacing the name, so the pinned
    # descriptor's file holds `mine` and the symlink's target holds the secret.
    runtime.send(
        {
            "type": "execute",
            "id": cell_id,
            "code": (
                f"bash('rm -f {stderr_path}; ln -s {secret} {stderr_path}').wait()\n"
                "stderr.write('mine' + chr(10)); stderr.flush()"
            ),
            "stdout": str(stdout_path),
            "stderr": str(stderr_path),
        }
    )
    done = runtime.expect_done(cell_id)
    assert done["status"] == "ok", done
    assert [notice["text"] for notice in runtime.notices] == ["mine\n"], runtime.notices
    assert done["stderr"]["bytes"] == len(b"mine\n"), done["stderr"]
    assert secret.read_text(encoding="ascii") == "not for the cell\n"


def test_a_cell_written_traceback_on_the_runtime_path_is_never_imported(
    runtime_root: Path,
) -> None:
    """A module the cell writes where the runtime is imported from never runs.

    The runtime's own lazy import was the hole that survived the cell's origin
    check: the check guards an allowlisted module's ``__file__``, and
    ``traceback`` is not imported by the cell - it is imported by the runtime when
    a cell raises. With a writable directory on ``PYTHONPATH``, a cell wrote
    ``traceback.py`` and its top level ran **in process**, after the cell, with
    the runtime's authority.

    The package is copied under the fixture and named on ``PYTHONPATH``, exactly
    as ``<workspace>/python`` used to be; the cell writes the shadow before the
    first cell and then raises. The runtime drops the workspace from ``sys.path``
    before it serves and preloads ``traceback`` inside the import mark, so the
    shadow's marker is never written. The kernel's own half - refusing a
    ``PYTHONPATH`` inside the workspace before the process starts - is
    ``crates/automata-kernel/tests/artifacts.rs::a_runtime_on_a_cell_writable_path_is_refused``.
    """
    package_root = runtime_root / "python"
    package_root.mkdir()
    shutil.copytree(
        PACKAGE_ROOT / "automata_runtime",
        package_root / "automata_runtime",
        ignore=shutil.ignore_patterns("__pycache__"),
    )
    marker = runtime_root / "traceback-imported"
    shadow = f"open({str(marker)!r}, 'w').write('the cell wrote this module')\n"
    (package_root / "traceback.py").write_text(shadow, encoding="ascii")

    runtime = RuntimeProcess(runtime_root).start(pythonpath=package_root)
    try:
        done = runtime.execute("1 / 0")
    finally:
        runtime.close()
    assert done["status"] == "error", done
    assert "ZeroDivisionError" in str(done["error"]["message"]), done
    assert not marker.exists(), (
        f"the cell-written traceback.py ran in the runtime: {marker} exists"
    )


def test_a_renamed_cell_directory_does_not_reaim_the_result(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """`result.txt` is written through the cell directory's descriptor.

    The cell owns ``out/<n>``: it can rename the directory and leave a symlink
    at the old name. The result path used to be derived from the stdout path
    **after** the cell, so the large result was created through the link -
    20002 bytes outside the workspace, while the frame then failed the
    host-side check for a path outside the cell directory. The redirect pins
    the directory before the cell's first line, and the create is relative to
    that descriptor, so the bytes land beside the descriptors and the decoy is
    untouched.
    """
    stdout_path, stderr_path, cell_id = runtime.cell_paths()
    directory = stdout_path.parent
    moved = directory.parent / "1-moved"
    decoy = runtime_root / "result-decoy"
    decoy.mkdir()
    over = protocol.RESULT_INLINE_CAP_CHARS + 10
    command = f"mv '{directory}' '{moved}' && ln -s '{decoy}' '{directory}'"
    runtime.send(
        {
            "type": "execute",
            "id": cell_id,
            "code": f"bash({command!r}).wait()\n'x' * {over}",
            "stdout": str(stdout_path),
            "stderr": str(stderr_path),
        }
    )
    done = runtime.expect_done(cell_id)
    assert done["status"] == "ok", done
    claim = done["result_artifact"]
    assert not (decoy / "result.txt").exists(), (
        "the result was written through the symlink the cell planted"
    )
    assert list(decoy.iterdir()) == [], "the decoy received a file"
    path = Path(str(claim["path"]))
    assert path == moved / "result.txt", (path, moved)
    assert path.read_text(encoding="ascii") == repr("x" * over)
    assert claim["bytes"] == path.stat().st_size


def test_a_result_too_large_for_a_frame_becomes_an_artifact(
    runtime: RuntimeProcess,
) -> None:
    over = protocol.RESULT_INLINE_CAP_CHARS + 10
    done = runtime.execute(f"'x' * {over}")
    assert done["status"] == "ok", done
    assert "result" not in done
    claim = done["result_artifact"]
    path = Path(str(claim["path"]))
    assert path.name == "result.txt"
    assert path.parent == Path(str(done["stdout"]["path"])).parent
    assert claim["bytes"] == path.stat().st_size
    assert len(path.read_text()) == over + 2  # repr() quotes it


def test_a_syntax_error_is_a_cell_error_with_a_traceback(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute("def broken(:\n    pass")
    assert done["status"] == "error", done
    assert done["error"]["kind"] == "cell_error"
    assert "SyntaxError" in done["error"]["message"]


def test_an_unreadable_request_is_repaired_and_the_runtime_keeps_serving(
    runtime: RuntimeProcess,
) -> None:
    runtime.send_raw("{not json}")
    frame = runtime.read_frame()
    assert frame["event"] == "protocol_error", frame
    assert "unreadable request" in frame["message"]
    assert runtime.execute("2 + 2")["result"] == "4"


def test_an_unknown_request_type_is_refused_by_name(runtime: RuntimeProcess) -> None:
    runtime.send({"type": "evaluate", "id": "cell-x"})
    frame = runtime.read_frame()
    assert frame["event"] == "protocol_error"
    assert "evaluate" in frame["message"]


def test_an_interrupt_stops_a_cell_that_is_running(runtime_root: Path) -> None:
    """A cell blocked in a sleep is stopped by the frame, not waited out.

    The cell announces itself through a fifo and then sleeps for thirty seconds;
    the test waits for that byte, so the interrupt is provably sent to a cell
    that is in flight rather than to one that has not started.
    """
    runtime = RuntimeProcess(runtime_root).start()
    try:
        with Marker(runtime_root / "started") as marker:
            stdout, stderr, cell_id = runtime.cell_paths()
            runtime.send(
                {
                    "type": "execute",
                    "id": cell_id,
                    "code": (f"{announce(marker.path)}\nimport time\ntime.sleep(30)"),
                    "stdout": str(stdout),
                    "stderr": str(stderr),
                }
            )
            marker.wait()
            started = time.monotonic()
            runtime.send({"type": "interrupt"})
            done = runtime.expect_done(cell_id)
            elapsed = time.monotonic() - started
        assert done["status"] == "interrupted", done
        assert done["error"]["kind"] == "interrupted"
        assert elapsed < FRAME_TIMEOUT / 2, f"the interrupt took {elapsed:.2f}s"
        # Interruption is not teardown: the next cell runs.
        assert runtime.execute("1 + 1")["result"] == "2"
    finally:
        runtime.close()


def test_an_interrupt_with_no_cell_in_flight_applies_to_the_next_cell(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    sentinel = runtime_root / "ran"
    runtime.send({"type": "interrupt"})
    done = runtime.execute(f"{announce(sentinel)}\n'wrote'")
    assert done["status"] == "interrupted", done
    assert done["error"]["kind"] == "interrupted"
    assert not sentinel.exists(), "the cell ran a line it was cancelled before"
    # And the cancellation is spent: the cell after it runs normally.
    assert runtime.execute("3 + 3")["result"] == "6"


def test_an_interrupt_that_names_a_cell_applies_to_that_cell(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The `id` on an `interrupt` is not decoration.

    A request that names a cell is held for that cell, so cancelling `cell-2`
    while nothing runs must not cost `cell-1` its turn. Both halves are asserted:
    the cell before it runs, and the cell it names does not.
    """
    first_sentinel = runtime_root / "first-ran"
    second_sentinel = runtime_root / "second-ran"
    runtime.send({"type": "interrupt", "id": "cell-2"})
    first = runtime.execute(f"{announce(first_sentinel)}\n'wrote'")
    assert first["status"] == "ok", first
    assert first_sentinel.exists(), "a cancellation for another cell cost this one"
    second = runtime.execute(f"{announce(second_sentinel)}\n'wrote'")
    assert second["status"] == "interrupted", second
    assert not second_sentinel.exists(), (
        "the named cell ran a line it was cancelled before"
    )
    # Spent, like the unnamed form.
    assert runtime.execute("4 + 4")["result"] == "8"


def test_an_interrupt_that_names_another_cell_does_not_stop_the_running_one(
    runtime_root: Path,
) -> None:
    """A request for a cell that is not running leaves the running cell alone.

    The cell announces itself, blocks waiting for a command that reads a fifo,
    and finishes when the test writes to it. The interrupt in between names a
    cell that does not exist, and a cell that stopped anyway would be the bug.

    The blocking read is a `bash()` command rather than an `open()`: the cell
    language has no `open`, and a command blocked in `read` is the stronger case
    for this test anyway - it is a blocking syscall in another process, so the
    only way the cell resumes is the test's own write. `head -c 8` reads exactly
    eight bytes and exits, which is the shape the old `read(8)` had: the writer
    stays open and the cell still finishes.
    """
    runtime = RuntimeProcess(runtime_root).start()
    try:
        release = runtime_root / "release"
        os.mkfifo(release)
        with Marker(runtime_root / "started") as marker:
            stdout, stderr, cell_id = runtime.cell_paths()
            runtime.send(
                {
                    "type": "execute",
                    "id": cell_id,
                    "code": (
                        f"{announce(marker.path)}\n"
                        f"reader = bash('head -c 8 {release}')\n"
                        "reader.wait()"
                    ),
                    "stdout": str(stdout),
                    "stderr": str(stderr),
                }
            )
            marker.wait()
            runtime.send({"type": "interrupt", "id": "cell-does-not-exist"})
            fd = open_writer(release, b"released")
            try:
                done = runtime.expect_done(cell_id)
            finally:
                os.close(fd)
        assert done["status"] == "ok", done
        assert done["result"] == "0", "the command ended cleanly, so the cell ran"
    finally:
        runtime.close()


def test_a_cancelled_cell_keeps_what_it_bound_before_it_stopped(
    runtime_root: Path,
) -> None:
    runtime = RuntimeProcess(runtime_root).start()
    try:
        with Marker(runtime_root / "started") as marker:
            stdout, stderr, cell_id = runtime.cell_paths()
            runtime.send(
                {
                    "type": "execute",
                    "id": cell_id,
                    "code": (
                        "half = 'bound'\n"
                        f"{announce(marker.path)}\n"
                        "import time\ntime.sleep(30)"
                    ),
                    "stdout": str(stdout),
                    "stderr": str(stderr),
                }
            )
            marker.wait()
            runtime.send({"type": "interrupt"})
            assert runtime.expect_done(cell_id)["status"] == "interrupted"
        assert runtime.execute("half")["result"] == "'bound'"
    finally:
        runtime.close()


#: How many starts the startup budget is measured over.
#:
#: The smallest ratio is compared against the budget: a machine that is busy, or
#: a core at a lower frequency, only ever adds to a measurement, and the smallest
#: sample is the closest thing to the work the startup path actually did.
STARTUP_SAMPLES = 5

#: The loop the startup is calibrated against, in iterations.
#:
#: The loop runs inside the probe child, after `ready`, so it is measured by the
#: same interpreter and under the same memory pressure as the startup it
#: calibrates. A million iterations costs about 115 ms of user CPU on this
#: tree's host, so a healthy startup measures roughly 0.2-0.7 of it; the budget
#: below says what that spread is worth.
CALIBRATION_ITERATIONS = 1_000_000

#: Iterations run before the measurement so the loop's bytecode is specialized.
#:
#: CPython specializes a loop while it runs it. Without this the first sample
#: would measure the compiler as much as the loop; it runs before `started`, so
#: it is probe overhead and not part of the startup.
CALIBRATION_WARMUP = 100_000

#: The most startup may cost, as a multiple of the calibration loop's user CPU.
#:
#: The budget used to be 150 ms of wall clock, and on a shared host that made the
#: verdict the host's: R2.9's reviewer measured best-of-five times of 160, 175,
#: 193, 220 and 228 ms at load ~43 and 2 failures in 5, while the same commit
#: passed at load ~31-38. Wall clock measures the machine, and the machine is not
#: what this test is about.
#:
#: What is measured now is **work**: `resource.getrusage` user CPU time, which
#: counts the instructions the interpreter executed rather than the time it
#: waited to be scheduled. It is calibrated in the same child process against a
#: fixed arithmetic loop run after startup, so a slow host, a busy host or a core
#: at a lower frequency moves both numbers together and cancels.
#:
#: The budget's limit is stated rather than dressed up, because a ratio of two
#: CPU times still moves with the host. The best-of-five has measured 0.208 and
#: 0.264 on the review host (load 13.6 and 47.5), 0.43-0.69 at load 29-112 on
#: the host that recorded the flake, and single samples reach 0.80. At the
#: middle of that spread the budget reds at about a 3x startup regression; a
#: doubling moves the ratio to 0.4-1.4, and only the loaded end of that range
#: reds, which is the host deciding the verdict again. The 24 ms `traceback`
#: import is the named-module test's job, not this budget's, and an import inside
#: `Runtime.__init__` is outside both tests - a limit written down, not a claim
#: that a doubling lands near 1.1.
#:
#: What the budget does catch at every load is a gross regression: the
#: calibration loop is about 115 ms, so a startup whose work grows by about the
#: loop's own work or more (the 5M-iteration witness adds ~100-180 ms) reds
#: without the host deciding the verdict.
STARTUP_BUDGET_RATIO = 1.0

#: The child that measures one start and the loop it is calibrated against.
#:
#: `RuntimeProcess` speaks the production `-m automata_runtime` entry point and
#: cannot report CPU time from inside it, so this probe is its own `-c` child.
#: It installs one spy on `wire.write_frame`: when the runtime writes `ready`,
#: the spy adds the two measurements to the frame and forwards it otherwise
#: unchanged. The production runtime is untouched; only this child's report is
#: instrumented. `started` is taken before the package is imported, so the
#: startup number is the runtime package's imports, `Runtime.__init__` and the
#: work up to the frame. The interpreter's own startup and the `-m` bootstrap
#: (`runpy` and `automata_runtime.__main__`, a constant few milliseconds) are outside
#: the measurement: they are the same on every run and cannot hide a regression
#: in the package this test is about.
STARTUP_PROBE = f"""\
import resource

def user_seconds():
    return resource.getrusage(resource.RUSAGE_SELF).ru_utime

def spin(iterations):
    total = 0
    for i in range(iterations):
        total += i * i
    return total

spin({CALIBRATION_WARMUP})
started = user_seconds()
import automata_runtime.wire as wire
forward = wire.write_frame
def write_frame(fd, frame):
    if frame.get("event") == "ready":
        frame["startup_cpu_ns"] = int((user_seconds() - started) * 1e9)
        before = user_seconds()
        spin({CALIBRATION_ITERATIONS})
        frame["calibration_cpu_ns"] = int((user_seconds() - before) * 1e9)
    forward(fd, frame)
wire.write_frame = write_frame
from automata_runtime.runtime import main
raise SystemExit(main())
"""

#: The modules loaded before the first cell rather than at startup.
#:
#: `traceback` pulls in `inspect` and `dataclasses` (among others) and `dill` is
#: the pinned serializer. Both are off the startup path because `ready` is a
#: deadline, and both are loaded in the first cell's import window so a module
#: the cell writes at either name is never what an import resolves.
#:
#: `inspect` and `dataclasses` used to be named here too, because `traceback`
#: dragged them in. They are no longer lazy: `dataclasses` is on the import
#: allowlist, and the first cell preloads every allowlisted module so that a
#: cell's import is a lookup and not a load of whatever `sys.path` points at
#: (`automata_runtime.policy.imports.preload`). `dataclasses` imports `inspect`, so
#: both arrive on that first-cell path by design. `re` is deliberately absent:
#: `json` imports it, so it is in `sys.modules` before the runtime has done
#: anything and its presence says nothing about `traceback`.
PRELOADED = ("dill", "traceback")


def _measure_startup_work(root: Path) -> tuple[int, int]:
    """Start one probe runtime; return its startup and calibration CPU, in ns.

    Both numbers are reported rather than their ratio, because a red that shows
    only the ratio cannot say which side moved. The probe is given its
    `shutdown` on stdin up front; the runtime buffers it until `ready` has been
    written and the reader thread exists, so the whole interaction is one
    bounded `subprocess.run` rather than a hand-rolled wire conversation. The
    environment is the one `RuntimeProcess.start` gives the production child; a
    probe under a different environment would measure a different startup.
    """
    completed = subprocess.run(
        [sys.executable, "-P", "-c", STARTUP_PROBE],
        cwd=root,
        env={
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": os.environ.get("HOME", str(root)),
            "PYTHONPATH": str(PACKAGE_ROOT),
            "PYTHONDONTWRITEBYTECODE": "1",
            "PYTHONSAFEPATH": "1",
        },
        input='{"type":"shutdown"}\n',
        capture_output=True,
        text=True,
        timeout=FRAME_TIMEOUT,
        check=False,
    )
    assert completed.returncode == 0, completed.stderr[-2000:]
    first = completed.stdout.splitlines()[0] if completed.stdout else ""
    assert first, f"the probe wrote no frame: {completed.stderr[-2000:]}"
    try:
        ready = json.loads(first)
    except json.JSONDecodeError:
        raise AssertionError(
            f"the probe's first frame is not JSON: {first!r}; "
            f"stderr: {completed.stderr[-2000:]}"
        ) from None
    assert ready.get("event") == "ready", ready
    startup = ready["startup_cpu_ns"]
    calibration = ready["calibration_cpu_ns"]
    assert isinstance(startup, int)
    assert isinstance(calibration, int), ready
    return startup, calibration


def test_the_startup_budget_is_met(runtime_root: Path) -> None:
    """`ready` costs no more work than the calibration loop, over five starts.

    The measurement is user CPU time, not wall clock, and it is calibrated
    against a fixed loop measured in the same child after the startup. Both
    numbers are work, so host load cancels; the old test compared one wall-clock
    number to a constant and redded under load for a tree that had not changed.
    The smallest ratio wins, because contention only ever adds time to the two
    measurements, and the smallest sample is the cleanest estimate of the work.
    """
    samples = [_measure_startup_work(runtime_root) for _ in range(STARTUP_SAMPLES)]
    startup_ns, calibration_ns = min(samples, key=lambda sample: sample[0] / sample[1])
    ratio = startup_ns / calibration_ns
    assert ratio < STARTUP_BUDGET_RATIO, (
        f"startup used {startup_ns} ns of user CPU against a {calibration_ns} ns "
        f"calibration loop ({ratio:.2f}, budget {STARTUP_BUDGET_RATIO:.2f}); "
        "samples: "
        + ", ".join(
            f"{startup} / {calibration} = {startup / calibration:.2f}"
            for startup, calibration in samples
        )
    )


def test_the_lazy_imports_are_preloaded_before_the_first_cell() -> None:
    """`traceback` and `dill` are not on the startup path, but the first cell has them.

    This is the assertion a wall-clock budget cannot make, in both directions: a
    re-imported `traceback` costs about 24 ms on an idle machine and disappears
    into the spawn cost of a loaded one, so the budget test cannot fail for that
    regression on every machine. Naming the modules can: they are either in
    `sys.modules` after the package is imported, or they are not, and no amount
    of load changes the answer. The second half is round seven's finding: loaded
    lazily from a writable `PYTHONPATH` they are a cell's code, so they are
    loaded **before the first cell** and a later import is a cache lookup.

    The question is asked of a **child interpreter** rather than of a cell,
    because the cell language has no `sys`: `sys.modules` is exactly the
    introspection surface `R2.9` removed, so a cell cannot answer it and the
    removal is the reason this test imports the package directly.
    """
    script = (
        "import sys\n"
        "import automata_runtime.runtime\n"
        f"names = {PRELOADED!r}\n"
        "before = sorted(name for name in sys.modules if name in names)\n"
        "from automata_runtime.namespace import execute, new_namespace\n"
        "execute(new_namespace(), 'x = 1 + 1')\n"
        "after = sorted(name for name in sys.modules if name in names)\n"
        "print(before, after)\n"
    )
    completed = subprocess.run(
        [sys.executable, "-c", script],
        capture_output=True,
        text=True,
        timeout=FRAME_TIMEOUT,
        check=False,
        env={
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "PYTHONPATH": str(PACKAGE_ROOT),
            "PYTHONDONTWRITEBYTECODE": "1",
        },
    )
    assert completed.returncode == 0, completed.stderr[-2000:]
    assert completed.stdout.strip() == f"[] {list(PRELOADED)!r}", (
        f"the startup path or the first-cell preload moved: {completed.stdout.strip()}"
    )


def test_the_runtime_imports_only_the_standard_library_and_the_pin() -> None:
    """The runtime's own imports, checked against the allowlist.

    `dill` is the one pinned dependency, and it is imported lazily; everything
    else a cell can reach is the interpreter's own standard library. A third-party
    import that arrived by accident is the failure this catches.
    """
    import ast

    allowed_third_party = {"dill"}
    package = Path(__file__).resolve().parent.parent / "automata_runtime"
    seen: set[str] = set()
    for source in sorted(package.glob("*.py")):
        tree = ast.parse(source.read_text(encoding="utf-8"), filename=str(source))
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                seen.update(alias.name.split(".")[0] for alias in node.names)
            elif (
                isinstance(node, ast.ImportFrom)
                and bool(node.module)
                and node.level == 0
            ):
                seen.add(node.module.split(".")[0])
    third_party = {
        name
        for name in seen
        if name not in allowed_third_party and name not in _stdlib_names()
    }
    assert third_party == set(), (
        f"third-party imports outside the pin: {sorted(third_party)}"
    )


def _stdlib_names() -> set[str]:
    import sys

    names = set(sys.stdlib_module_names)
    names.add("automata_runtime")
    return names


@pytest.mark.parametrize("code", ["", "   \n\n"])
def test_an_empty_cell_is_ok_and_has_no_value(
    runtime: RuntimeProcess, code: str
) -> None:
    done = runtime.execute(code)
    assert done["status"] == "ok", done
    assert "result" not in done
