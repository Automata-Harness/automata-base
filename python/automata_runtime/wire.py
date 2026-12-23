r"""The frame stream, from the runtime's side: fd 0 in, a saved fd 1 out.

The protocol is one JSON object per line on the process's standard streams
(``crates/automata-kernel/PROTOCOL.md``). One detail of that is easy to get wrong and
expensive when it is: a cell redirects **its own** fd 1 onto the cell's
``stdout.txt``, so the runtime cannot write frames to fd 1. It writes them to a
duplicate taken at startup, and every frame in this package goes through
:func:`write_frame`.

Two consequences, both relied on elsewhere:

* a cell's bytes can never land on the wire, because the wire is a different
  file descriptor, not a different buffer;
* a frame can never land in a cell's file, for the same reason.

The writer refuses a frame that would break the one-object-per-line rule rather
than trusting ``json`` to keep escaping newlines, which is the same refusal the
Rust encoder makes.

It also escapes a string no UTF-8 encoder can carry, at any depth, before
framing. A lone surrogate is a ``str`` Python accepts and ``json.dumps`` writes
as ``\ud800``, an escape the Rust reader refuses; a frame carrying one closes
the stream. The writer is the one rule for a *frame*: a value, a member name and
an exception message all reach the wire as strings, and a producer that escapes
in its own path would be a second place to keep correct. The one other sink is
the result artifact ``runtime._done`` writes before the frame that names it; it
calls :func:`carriable` because that file is not a frame.
"""

from __future__ import annotations

import json
import os
import sys
from typing import TYPE_CHECKING, SupportsInt, cast

from automata_runtime import protocol

if TYPE_CHECKING:
    from collections.abc import Callable, Iterable

#: The most bytes one frame may be, mirrored from ``MAX_FRAME_BYTES``.
MAX_FRAME_BYTES = 2 * 1_048_576 * 12 + (1 << 20) + (1 << 20)


class FramingError(Exception):
    """A frame the runtime will not write."""


class WireClosedError(Exception):
    """The host closed its end of the stream."""


def carriable(text: str) -> str:
    r"""``text`` as the frame stream can carry it.

    A lone surrogate - half of a UTF-16 pair, which no well-formed UTF-8
    sequence encodes - makes ``json.dumps`` emit ``\ud800``. That is not a
    string ``serde_json`` will read, and a frame it refuses is a closed stream,
    so the character is escaped rather than sent. The escape names the
    codepoint, which is what a reader of the refusal needs to know.

    Only the unencodable characters are escaped. A valid ``é`` beside a
    surrogate stays an ``é``; the tradeoff is confined to the string that was
    already invalid, and the result still encodes as UTF-8.

    The encoder is the builtin ``str.encode``, called unbound, because a
    ``str`` subclass may replace a bound ``encode`` with anything and this is
    the one rule the writer must not lose.
    """
    try:
        str.encode(text, "utf-8")
    except UnicodeEncodeError:
        # `backslashreplace` writes ASCII escapes for the unencodable
        # characters and leaves the valid ones as their UTF-8 bytes, so the
        # byte string is well-formed UTF-8 and decodes to what travels.
        return str.encode(text, "utf-8", "backslashreplace").decode("utf-8")
    return text


def type_name(value: object) -> str:
    """Return the real type's name, as exact text.

    ``type(value)`` ignores a ``__class__`` spoof, and the base ``str.__str__``
    ignores a subclass override, so no dunder the cell controls decides what a
    frame says about a value. The metaclass can still make ``__name__`` raise;
    that read is inside the guard, and the fallback is built from this binding
    rather than reading it again.
    """
    try:
        return str.__str__(type(value).__name__)
    except BaseException:  # noqa: BLE001 - a metaclass may raise anything
        return "<unknown type>"


def describe(error: BaseException) -> str:
    """Render a raise as one string a frame can carry.

    ``type_name`` reads the type once and this builds the fallback from that
    binding; a ``__str__`` that raises is guarded too, so no formatting step in
    an error path can end the runtime. ``wire.write_frame`` still escapes the
    result, because it is a string like any other.
    """
    name = type_name(error)
    try:
        return f"{name}: {error}"
    except BaseException:  # noqa: BLE001 - a cell's __str__ may raise anything
        return name + ": <its text could not be formatted>"


def is_instance(value: object, kinds: type | tuple[type, ...]) -> bool:
    """``isinstance`` by the real type: ``type()`` ignores a ``__class__`` spoof."""
    return issubclass(type(value), kinds)


#: The one refusal a frame past :data:`protocol.JSON_MAX_DEPTH` gets.
#:
#: Spelled once because the object walk and the array walk reach the same bound
#: from different branches, and the sentence names both limits: this writer's
#: policy and the reader's real capacity, which is larger.
_TOO_DEEP = (
    f"a frame nests deeper than this writer's {protocol.JSON_MAX_DEPTH} "
    "containers, under the wire JSON reader's 128"
)


def _carriable(value: object, depth: int = 0) -> object:
    """``value`` with every string, every string key and every integer bounded.

    A JSON object's key is a string. An integer key would be stringified by
    ``json.dumps`` and arrive as a different name, so it is refused here
    instead. A tuple is a JSON array, which is the one coercion the writer
    keeps: the reader gets the same values in the same order.

    The walk is bounded in depth as well. The reader refuses a document nested
    past 128 containers, and a frame that reaches it is a closed stream; the
    bound stops at :data:`protocol.JSON_MAX_DEPTH`, with the frame's own objects
    counted in. Each branch lives in its own helper so that the order of the
    type tests, which decides what the frame says, stays one readable list.
    """
    if value is None or is_instance(value, bool):
        return value
    if is_instance(value, int):
        return _carriable_int(value)
    if is_instance(value, str):
        return carriable(cast("str", value))
    if is_instance(value, dict):
        return _carriable_object(cast("dict[object, object]", value), depth)
    if is_instance(value, (list, tuple)):
        return _carriable_array(cast("Iterable[object]", value), depth)
    return value


def _carriable_int(value: object) -> int:
    """``value`` as an integer JSON carries exactly.

    ``int(value)`` is taken first so a subclass's comparisons cannot say it is
    in range. Without this, ``json.dumps`` writes an unbounded integer as digits
    and the reader refuses or rounds it. An exact ``int`` already has the type
    and range the wire carries, so the common path returns it untouched.
    """
    if type(value) is int:
        if protocol.JSON_INT_MIN <= value <= protocol.JSON_INT_MAX:
            return value
        message = "a frame integer is outside the range JSON carries exactly"
        raise FramingError(message)
    try:
        number = int(cast("SupportsInt", value))
    except (Exception, SystemExit) as error:
        message = f"a frame integer is not one: {describe(error)}"
        raise FramingError(message) from error
    if not protocol.JSON_INT_MIN <= number <= protocol.JSON_INT_MAX:
        message = "a frame integer is outside the range JSON carries exactly"
        raise FramingError(message)
    return number


def _carriable_object(
    members: dict[object, object], depth: int
) -> dict[object, object]:
    """``members`` as a JSON object, refusing a non-string key and a deep frame.

    A plain dict whose keys are all exact strings and whose values need no
    conversion is returned as-is: the frame only needs a validated tree, not a
    second allocation of the same tree. Subclassed dicts and keys keep the
    strict walk because their methods can raise or rehash.
    """
    if depth >= protocol.JSON_MAX_DEPTH:
        raise FramingError(_TOO_DEEP)
    if type(members) is dict and all(type(key) is str for key in members):
        changed = False
        for key, item in members.items():
            if (
                carriable(cast("str", key)) is not key
                or _carriable(item, depth + 1) is not item
            ):
                changed = True
                break
        if not changed:
            return members
        converted: dict[object, object] = {}
        for key, item in members.items():
            converted[carriable(cast("str", key))] = _carriable(item, depth + 1)
        return converted
    converted: dict[object, object] = {}
    for key, item in members.items():
        if not is_instance(key, str):
            message = f"a frame object key must be a string, not {type_name(key)}"
            raise FramingError(message)
        converted[carriable(cast("str", key))] = _carriable(item, depth + 1)
    return converted


def _carriable_array(values: Iterable[object], depth: int) -> list[object]:
    """``values`` as a JSON array, refusing a depth past the bound."""
    if depth >= protocol.JSON_MAX_DEPTH:
        raise FramingError(_TOO_DEEP)
    if type(values) is list:
        converted: list[object] | None = None
        for index, item in enumerate(values):
            carried = _carriable(item, depth + 1)
            if carried is item:
                continue
            if converted is None:
                converted = list(values)
            converted[index] = carried
        if converted is None:
            return cast("list[object]", values)
        return converted
    return [_carriable(item, depth + 1) for item in values]


def _encode_frame(frame: object) -> bytes:
    """One frame as the bytes of one line, refusing what the stream cannot carry.

    Every refusal happens here, before the first byte reaches ``write_fd``, so
    the caller's stream is untouched by a frame that will not be sent.
    """
    if not is_instance(frame, dict):
        message = f"a frame must be a JSON object, not {type_name(frame)}"
        raise FramingError(message)
    try:
        carriable_frame = _carriable(frame)
    except FramingError:
        raise
    except (Exception, SystemExit) as error:
        # A container's own methods can raise while the writer walks it (a
        # `str` subclass key whose `__hash__` raises is the smallest one).
        # `Exception` and `SystemExit` are the cell's; `CellInterrupted` and
        # `KeyboardInterrupt` stay interrupts and are not caught here.
        message = f"a frame the writer cannot walk: {describe(error)}"
        raise FramingError(message) from error
    line: str
    try:
        line = json.dumps(
            carriable_frame,
            ensure_ascii=True,
            separators=(",", ":"),
            allow_nan=False,
        )
    except (TypeError, ValueError) as error:
        # `json.dumps` refuses a value it cannot encode (and a cycle, and a
        # non-finite float once `allow_nan` is off) with `TypeError`/
        # `ValueError`, which are not what `_write` answers. Make it the
        # writer's own refusal so the caller can settle the frame instead of
        # letting an exception end `serve`.
        message = f"a frame that is not JSON: {describe(error)}"
        raise FramingError(message) from error
    if "\n" in line or "\r" in line:
        message = "a frame must not contain a literal newline"
        raise FramingError(message)
    data = (line + "\n").encode("ascii")
    if len(data) > MAX_FRAME_BYTES:
        message = f"a frame of {len(data)} bytes is past the cap"
        raise FramingError(message)
    return data


def write_frame(
    write_fd: int,
    frame: dict[str, object],
    *,
    on_write: Callable[[], None] | None = None,
) -> None:
    """Write one frame as a line on ``write_fd``.

    ``os.write`` may write fewer bytes than it was given, so the write is a loop
    rather than one call. A frame over ``MAX_FRAME_BYTES`` is refused by
    :func:`_encode_frame`, before any byte is written, instead of being handed
    to a host that would refuse it anyway. A string no UTF-8 encoder can carry
    is escaped first; see :func:`carriable`.

    ``on_write`` is called once, when the complete frame has been written. A
    host receives a *line*, not a byte, so a partial frame is not a call: a
    cancellation during a short write does not call it, while one delivered
    after the final byte does - from the loop's unwinding path as well as the
    normal one - apart from the two safe-miss windows named below. A caller that
    must tell "the frame never reached the host" from "the complete frame may be
    on the wire" - the bridge, so it knows whether an `abandon` can name a call
    the host may parse - draws the line there. Every refusal before the first
    byte, including a `BaseException` raised while the frame is walked or
    encoded, leaves the stream untouched.

    Two safe-miss windows remain. One is the writer's pre-call gap: a
    cancellation after `fired` is set but before the callback is entered skips
    the call even though every byte is out. The other is the callback's own
    prologue, after it is entered and before it sets the caller's flag. In both
    the caller's flag stays down while the frame is complete - the same safe
    miss as a lost `written` count: the host may wait out its deadline, but it
    is never told about a call it cannot parse; a false abandon is the dangerous
    direction.
    """
    data = _encode_frame(frame)
    written = 0
    length = len(data)
    fired = False
    try:
        while written < length:
            # The result is held before it is added. A signal delivered between
            # the syscall returning and this store leaves `written` short, which
            # can only miss the marker - never claim a frame the host cannot
            # parse. A false abandon is the dangerous direction.
            chunk = os.write(write_fd, data[written:])
            written += chunk
        if on_write is not None:
            # Inside the guard: a cancellation between the final store and this
            # line must still fire, because every byte is out.
            fired = True
            on_write()
    except BaseException as error:
        if not fired and written == length and on_write is not None:
            # Every byte is out, so the complete frame may be on the wire even
            # though this call is unwinding: tell the caller before the
            # exception continues.
            fired = True
            on_write()
        if isinstance(error, BrokenPipeError):
            message = "the host closed the frame stream"
            raise WireClosedError(message) from error
        raise


def read_frame() -> dict[str, object] | None:
    """Read one request frame, or ``None`` at end of stream.

    A blank line is skipped rather than treated as a frame: a writer that adds a
    stray newline costs a repair, not a session. Unreadable JSON raises
    ``json.JSONDecodeError`` so the caller can answer with ``protocol_error``,
    which is the runtime's documented repair channel.

    A document nested past what this reader can parse is the same repair, not a
    dead reader thread: Python's ``json`` raises ``RecursionError`` there, which
    is turned into ``JSONDecodeError``. The return path is bounded by that
    reader, not by a number of this module's own; the control frames the kernel
    writes are shallow, and the writer's own frames stop at
    :data:`protocol.JSON_MAX_DEPTH`.
    """
    while True:
        line = sys.stdin.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            continue
        try:
            frame = json.loads(line)
        except RecursionError:
            message = "a frame nested past what this reader can carry"
            raise json.JSONDecodeError(message, line, 0) from None
        if not isinstance(frame, dict):
            message = "a frame must be a JSON object"
            raise json.JSONDecodeError(message, line, 0)
        return {str(key): cast("object", value) for key, value in frame.items()}
