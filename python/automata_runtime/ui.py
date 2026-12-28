r"""`ui`: the display facts a cell emits, and the one route to the wire.

`ADR-0009` decides that a cell emits **typed display facts** and the client draws
them: a diff says ``{path, hunks}``, never ``"--- a/x\n+++ b/x\n@@ ..."``.
Rendering - colours, box drawing, width fitting, collapsing - belongs to the
client, because only the client knows the terminal, the theme and the density
setting.

``ui`` is bound in every cell's namespace beside ``ai`` and ``bash``, so a cell
calls ``ui.diff(...)`` without an import. It is a runtime name rather than a
capability for a reason: a capability is a round trip that blocks the cell and is
proved deterministic, and a display fact is neither. It is a notification, and
the cell does not wait for it.

# Two rules, and both are the point

* **A malformed fact raises, it never travels.** ``ui.diff`` validates its
  arguments before it writes anything, and raises
  :class:`automata_runtime.ai.CapabilityError` - the same envelope a capability
  refuses with, so a cell has one error type and one code vocabulary. A bad frame
  is worse than a failed call, because the bad frame reaches the renderer.
* **A fact past the cap is refused, never clipped.** A diff of forty thousand
  lines is refused with a typed error naming the cap, not sent as forty thousand
  lines of frame: a truncated diff draws a line that was never in the file. The
  refusal tells the cell to write the text to an artifact and send
  ``ui.note`` with its path.

Nothing here renders. The module builds a fact, checks it, and writes one
``display`` frame.
"""

from __future__ import annotations

import json
import math
from typing import TYPE_CHECKING, SupportsInt, cast

from automata_runtime import protocol, wire
from automata_runtime.ai import CapabilityError, current_cell

if TYPE_CHECKING:
    from collections.abc import Iterable

#: The display kinds this channel carries.
#:
#: One per shape family, and the list mirrors ``DISPLAY_KINDS`` in
#: ``crates/automata-kernel/src/display.rs``. The *wire* keeps the kind open - a newer
#: runtime must not disconnect an older client - so this tuple is what this
#: build promises, not a filter on what a client may receive. Being here is not a
#: claim that ``ui`` emits it: this module emits ``diff``, ``tree``, ``table``,
#: ``json``, ``log``, ``progress``, ``cell`` and ``note``; ``permission``,
#: ``plan`` and ``compaction`` are carried and drawn by the client with their
#: emitters still to come.
DISPLAY_KINDS = (
    "diff",
    "progress",
    "permission",
    "plan",
    "compaction",
    "cell",
    "note",
    "tree",
    "table",
    "json",
    "log",
    "show",
    "symbols",
)

#: The statuses ``ui.cell`` accepts, and the closed set the client draws.
CELL_STATUSES = ("started", "ok", "error", "interrupted")

#: The members a hunk may carry, and no others.
HUNK_MEMBERS = ("line", "removed", "added")

#: The members a tree node may carry, and no others.
TREE_NODE_MEMBERS = ("path", "parent", "status", "added", "removed", "dir")


class _Ui:
    """The `ui` binding: one process, one frame stream, and the cell in flight.

    The cell is not tracked here. :func:`automata_runtime.ai.current_cell` already
    answers which cell is running - the bridge needs it to attribute a `call` -
    and a second copy of that fact would be a second thing to forget to clear,
    in a `finally` block where a signal can land.
    """

    def __init__(self) -> None:
        self._write_fd: int | None = None

    # ------------------------------------------------------------ lifecycle

    def attach(self, write_fd: int) -> None:
        """Point the namespace at the frame stream.

        The runtime duplicates fd 1 before a cell can redirect it, so this is the
        same descriptor every other frame goes to: a cell's bytes cannot land on
        the wire and a frame cannot land in a cell's file.
        """
        self._write_fd = write_fd

    # ---------------------------------------------------------------- facts

    def diff(
        self,
        path: str,
        hunks: object = (),
        *,
        created: bool = False,
        deleted: bool = False,
    ) -> dict[str, object]:
        """Emit a file change, with the hunks that changed.

        ``hunks`` is a sequence of ``{line, removed, added}``: ``line`` is the
        1-based line in the file as it was, and the two lists are the lines
        themselves, without a ``+`` or ``-`` prefix - the client decides how to
        mark them. An empty list is a whole-file write: pass ``created`` or
        ``deleted`` to say which, rather than pretending to be a diff against
        content nobody read.
        """
        path = _text("path", path)
        if not wire.is_instance(created, bool) or not wire.is_instance(deleted, bool):
            raise _argument(
                name="created",
                problem="it must be true or false",
            )
        if created and deleted:
            raise _argument(
                name="deleted",
                problem="a change is a creation or a deletion, not both",
            )
        if wire.is_instance(hunks, (str, bytes)) or not wire.is_instance(
            hunks, (list, tuple)
        ):
            raise _argument(
                name="hunks",
                problem="it must be a list of {line, removed, added} objects",
            )
        data: dict[str, object] = {
            "path": path,
            "hunks": [
                _hunk(index, hunk)
                for index, hunk in enumerate(cast("Iterable[object]", hunks))
            ],
        }
        if created:
            data["created"] = True
        if deleted:
            data["deleted"] = True
        return self._emit("diff", data)

    def tree(self, root: str, nodes: object) -> dict[str, object]:
        """Emit a directory change, an index pass, a layout.

        ``nodes`` is a flat list of ``{path, parent, status, added, removed,
        dir}`` objects. ``parent`` is a node's index in this list, and ``dir``
        marks a directory that has no children. Nothing here draws a tree: the
        client sorts the children, counts a cycle it cannot reach, and fits the
        box glyphs to the terminal.
        """
        return self._emit(
            "tree",
            {
                "root": _text("root", root),
                "nodes": [
                    _tree_node(index, node)
                    for index, node in enumerate(_sequence("nodes", nodes))
                ],
            },
        )

    def table(
        self,
        rows: object,
        *,
        headers: object = (),
        code: int | None = None,
        language: str | None = None,
    ) -> dict[str, object]:
        """Columns and rows of scalar cells, with an optional header.

        A cell is a string, a number, a boolean or null - the distinction the
        client's alignment reads. ``code`` names the column whose cells are code
        and ``language`` is the language it highlights as; neither renders
        anything here.
        """
        data: dict[str, object] = {
            "headers": [
                _string(f"headers[{index}]", header)
                for index, header in enumerate(_sequence("headers", headers))
            ],
            "rows": [
                [
                    _cell(f"rows[{row}][{column}]", cell)
                    for column, cell in enumerate(_sequence(f"rows[{row}]", cells))
                ]
                for row, cells in enumerate(_sequence("rows", rows))
            ],
        }
        if code is not None:
            data["code"] = _count("code", code)
        if language is not None:
            data["language"] = _text("language", language)
        return self._emit("table", data)

    def json(self, value: object) -> dict[str, object]:
        """Emit a value a cell computed, as the value and not as its text.

        The wire's ``data`` is one JSON object, so ``value`` must be an object.
        The tree is walked here rather than trusted to ``json.dumps``: a set, a
        non-string key or a number JSON cannot carry is refused with the
        argument that named it, before a frame the host would reject exists.
        """
        return self._emit("json", _json_object("value", value))

    def log(self, lines: object, *, artifact: str | None = None) -> dict[str, object]:
        """Emit a build, a test run, a gate: the lines themselves.

        A line is text; its level is the prefix the producer wrote, and the
        client reads it there rather than guessing from content. ``artifact``
        names the file that holds the whole log when the cell wrote one.
        """
        data: dict[str, object] = {
            "lines": [
                _string(f"lines[{index}]", line)
                for index, line in enumerate(_sequence("lines", lines))
            ],
        }
        if artifact is not None:
            data["artifact"] = _text("artifact", artifact)
        return self._emit("log", data)

    def progress(self, done: int, total: int, label: str) -> dict[str, object]:
        """Emit a long operation's progress: how far, out of what, and at what."""
        done = _count("done", done)
        total = _count("total", total)
        if total < 1:
            raise _argument(
                name="total",
                problem="it must be at least 1; a bar needs a whole",
            )
        if done > total:
            raise _argument(
                name="done",
                problem=(
                    f"it is {done}, past the total of {total}; "
                    "progress cannot exceed its end"
                ),
            )
        return self._emit(
            "progress",
            {"done": done, "total": total, "label": _text("label", label)},
        )

    def note(self, text: str) -> dict[str, object]:
        """Free text a cell wanted said, as a fact rather than as stdout."""
        return self._emit("note", {"text": _text("text", text)})

    def cell(
        self,
        status: str,
        *,
        source: str | None = None,
        value: str | None = None,
        error: str | None = None,
    ) -> dict[str, object]:
        """Emit a cell's status: started, returned a value, raised, or cancelled."""
        # Exact `str` before the closed set: a `str` subclass can make `==`
        # say yes to a status it does not name, and `bogus` would then travel
        # as a display fact the client never promised to draw.
        status = _plain(_text("status", status))
        if status not in CELL_STATUSES:
            raise _argument(
                name="status",
                problem=f"`{status}` is not one of {', '.join(CELL_STATUSES)}",
            )
        if value is not None and error is not None:
            raise _argument(
                name="error",
                problem="a cell returned a value or raised, not both",
            )
        data: dict[str, object] = {"status": status}
        if source is not None:
            data["source"] = _text("source", source)
        if value is not None:
            data["value"] = _text("value", value)
        if error is not None:
            data["error"] = _text("error", error)
        return self._emit("cell", data)

    # -------------------------------------------------------------- the wire

    def _emit(self, kind: str, data: dict[str, object]) -> dict[str, object]:
        """Check the fact, then write it as one `display` frame."""
        if kind not in DISPLAY_KINDS:
            # Not a caller's mistake: every call above passes a literal from the
            # tuple, so reaching here is a bug in this module.
            raise CapabilityError(
                code="internal.unexpected",
                message=f"`{kind}` is not a display kind this runtime emits",
                details={"kind": kind},
            )
        cell = current_cell()
        if cell is None:
            raise CapabilityError(
                code="internal.unexpected",
                message=f"ui.{kind}() was called outside a cell",
                details={"kind": kind},
            )
        chars = len(_encoded(data))
        if chars > protocol.MAX_DISPLAY_CHARS:
            raise CapabilityError(
                code="tool.invalid_argument",
                message=(
                    f"this {kind} is {chars} characters, past the "
                    f"{protocol.MAX_DISPLAY_CHARS}-character display cap; write the "
                    f"full text to an artifact and send ui.note with its path"
                ),
                details={
                    "kind": kind,
                    "chars": chars,
                    "cap": protocol.MAX_DISPLAY_CHARS,
                },
            )
        if self._write_fd is None:
            raise CapabilityError(
                code="internal.unexpected",
                message="the runtime has no frame stream to write a display fact on",
                details={"kind": kind},
            )
        wire.write_frame(
            self._write_fd,
            {"event": "display", "id": cell, "kind": kind, "data": data},
        )
        return data


def _encoded(data: object) -> str:
    """Return the fact as the frame carries it, for the cap's measurement.

    ``ensure_ascii``, ``allow_nan=False`` and the compact separators are what
    :func:`automata_runtime.wire.write_frame` uses, so the number measured here is the
    number of characters that will travel rather than an estimate of it. A
    non-finite float raises here like it does there, rather than measuring a
    ``NaN`` the reader would refuse.
    """
    return json.dumps(
        data,
        ensure_ascii=True,
        allow_nan=False,
        separators=(",", ":"),
        sort_keys=True,
    )


def _items(name: str, value: object) -> list[object]:
    """Return a validated sequence as a plain list, or a typed refusal.

    ``list(value)`` calls a list subclass's ``__iter__``, which a cell can make
    raise a ``BaseException``. Reading the items is part of the guard, so a
    failure here is the typed refusal every emitter promises.
    """
    try:
        return list(cast("Iterable[object]", value))
    except BaseException:  # noqa: BLE001 - a cell's __iter__ may raise anything
        raise _argument(name, "its items could not be read") from None


def _plain(text: str) -> str:
    """``text`` as an exact ``str``, with a cell's overrides left behind."""
    return str.__str__(text)


def _known_member(key: object, members: tuple[str, ...]) -> bool:
    """Whether ``key`` is one of ``members`` by content.

    ``in`` calls the key's own ``__eq__``, and a cell's ``str`` subclass can
    make that say yes to everything. The base comparison decides instead, so a
    closed set stays closed.
    """
    if not wire.is_instance(key, str):
        return False
    plain = cast("str", key)
    return any(str.__eq__(plain, member) for member in members)


def _text(name: str, value: object) -> str:
    """One non-empty string argument, or a typed refusal."""
    value = _string(name, value)
    if not value:
        raise _argument(name, "it must not be empty")
    return value


def _string(name: str, value: object) -> str:
    """One string argument that may be empty, or a typed refusal.

    UTF-8 is checked here because ``json.dumps`` will happily emit an escaped
    lone surrogate and ``serde_json`` will then refuse the frame, which is a
    kernel teardown for a string the cell could have fixed.

    The check calls the builtin ``str.encode`` unbound. A ``str`` subclass can
    replace ``encode`` with a method that returns ``b""``, and the hole this
    guards would then be open for exactly the cell that wrote the subclass.
    """
    if not wire.is_instance(value, str):
        raise _argument(name, f"it must be a string, not {wire.type_name(value)}")
    text = cast("str", value)
    try:
        str.encode(text, "utf-8")
    except UnicodeEncodeError:
        raise _argument(
            name, "it is not valid UTF-8; a frame cannot carry it"
        ) from None
    # Exact `str`, so a later `if not value`, `in` or f-string never reaches a
    # subclass override the cell wrote.
    return _plain(text)


def _member_name(key: object) -> str:
    """Return a member key as refusal text may carry it.

    A string key is its own name; the wire writer escapes it if no UTF-8
    encoder can carry it, because that is the one place a frame's strings are
    escaped. Any other key is named by its type rather than by ``repr``, which
    is a caller's code running inside the refusal path.
    """
    if wire.is_instance(key, str):
        return _plain(cast("str", key))
    return f"<{wire.type_name(key)}>"


def _sequence(name: str, value: object) -> list[object]:
    """One list argument, or a typed refusal. A string is not a list of cells."""
    if wire.is_instance(value, (str, bytes)) or not wire.is_instance(
        value, (list, tuple)
    ):
        raise _argument(name, f"it must be a list, not {wire.type_name(value)}")
    return _items(name, value)


def _count(name: str, value: object) -> int:
    """One non-negative integer argument, or a typed refusal.

    ``bool`` is excluded explicitly: it is an ``int`` in Python, and ``True`` as
    a line number is a fact nobody meant to send. The JSON bound is the one
    :func:`_json_value` applies to every other number: a Python ``int`` is
    unbounded, and one past these would arrive as an ``f64`` the renderer's
    ``as_u64`` ignores, or as a frame ``serde_json`` refuses - a kernel teardown
    for a value the cell could have fixed.
    """
    if wire.is_instance(value, bool) or not wire.is_instance(value, int):
        raise _argument(name, f"it must be an integer, not {wire.type_name(value)}")
    number = _json_int(name, value)
    if number < 0:
        raise _argument(name, f"it is {number}; a count cannot be negative")
    return number


def _json_int(name: str, value: object) -> int:
    """Return one integer JSON carries exactly, or a typed refusal.

    The plain ``int`` is taken before the bound is compared. An ``int`` subclass
    can override ``__le__`` and ``__ge__``, and then the bound asks the cell
    whether it holds; ``int(value)`` asks the value's number instead. A
    ``__int__`` that raises is a refusal, not a cell error that could take a
    different path through the runtime.
    """
    try:
        number = int(cast("SupportsInt", value))
    except BaseException:  # noqa: BLE001 - a cell's __int__ may raise anything
        raise _argument(
            name, f"it is not an integer ({wire.type_name(value)})"
        ) from None
    if not protocol.JSON_INT_MIN <= number <= protocol.JSON_INT_MAX:
        raise _argument(name, "it is outside the integers JSON carries exactly")
    return number


def _tree_node(index: int, node: object) -> dict[str, object]:
    """One tree node, checked member by member."""
    where = f"nodes[{index}]"
    if not wire.is_instance(node, dict):
        raise _argument(where, f"it must be an object, not {wire.type_name(node)}")
    try:
        # Both halves inside the guard: building the plain dict hashes every
        # key again, and a `str` subclass can raise on that second call.
        entries = list(cast("dict[object, object]", node).items())
        node = dict(entries)
    except BaseException:  # noqa: BLE001 - a key's __hash__ may raise anything
        raise _argument(where, "its members could not be read") from None
    unknown = sorted(
        _member_name(key) for key in node if not _known_member(key, TREE_NODE_MEMBERS)
    )
    if unknown:
        raise _argument(
            where,
            f"it carries {', '.join(unknown)}, which a tree node does not have; "
            f"a node is {', '.join(TREE_NODE_MEMBERS)}",
        )
    data: dict[str, object] = {"path": _text(f"{where}.path", node.get("path"))}
    if "parent" in node:
        data["parent"] = _count(f"{where}.parent", node["parent"])
    if "status" in node:
        data["status"] = _text(f"{where}.status", node["status"])
    if "added" in node:
        data["added"] = _count(f"{where}.added", node["added"])
    if "removed" in node:
        data["removed"] = _count(f"{where}.removed", node["removed"])
    if "dir" in node:
        if not wire.is_instance(node["dir"], bool):
            raise _argument(
                name=f"{where}.dir",
                problem="it must be true or false",
            )
        data["dir"] = node["dir"]
    return data


def _cell(name: str, value: object) -> object:
    """One scalar table cell, or a typed refusal."""
    if wire.is_instance(value, (dict, list, tuple)):
        raise _argument(name, f"it must be a scalar, not {wire.type_name(value)}")
    return _json_value(name, value)


def _json_object(name: str, value: object) -> dict[str, object]:
    """One JSON object argument, checked and normalised."""
    if not wire.is_instance(value, dict):
        raise _argument(
            name,
            "it must be an object: a display fact's data is one JSON object",
        )
    return _json_members(name, cast("dict[object, object]", value), 0, set())


def _json_members(
    name: str, value: dict[object, object], depth: int, seen: set[int]
) -> dict[str, object]:
    """Return the members of one JSON object, with string keys and JSON values."""
    _check_container(name, value, depth, seen)
    seen.add(id(value))
    try:
        members: dict[str, object] = {}
        try:
            entries = list(value.items())
        except BaseException:  # noqa: BLE001 - a cell's items() may raise anything
            raise _argument(name, "its members could not be read") from None
        for index, (key, item) in enumerate(entries):
            if not wire.is_instance(key, str):
                # Named by position and type, never by ``repr``: a caller's
                # object may print a lone surrogate, and this name is about to
                # become refusal text the frame carries.
                raise _argument(
                    name=f"{name}[member {index}]",
                    problem=(
                        f"a JSON object's keys are strings, not {wire.type_name(key)}"
                    ),
                )
            where = f"{name}.{_member_name(key)}"
            members[_string(where, key)] = _json_value(where, item, depth + 1, seen)
        return members
    finally:
        seen.discard(id(value))


def _json_value(
    name: str, value: object, depth: int = 0, seen: set[int] | None = None
) -> object:
    """One JSON value, or a typed refusal naming the argument that carried it."""
    if value is None or wire.is_instance(value, bool):
        return value
    if wire.is_instance(value, str):
        return _string(name, value)
    if wire.is_instance(value, int):
        return _json_int(name, value)
    if wire.is_instance(value, float):
        number = cast("float", value)
        if not math.isfinite(number):
            raise _argument(name, "a JSON number is finite")
        return number
    if wire.is_instance(value, (list, tuple)):
        if seen is None:
            seen = set()
        _check_container(name, value, depth, seen)
        seen.add(id(value))
        try:
            return [
                _json_value(f"{name}[{index}]", item, depth + 1, seen)
                for index, item in enumerate(_items(name, value))
            ]
        finally:
            seen.discard(id(value))
    if wire.is_instance(value, dict):
        members = cast("dict[object, object]", value)
        return _json_members(name, members, depth, seen if seen is not None else set())
    raise _argument(name, f"it is not a JSON value ({wire.type_name(value)})")


def _check_container(name: str, value: object, depth: int, seen: set[int]) -> None:
    """Refuse a container that is a cycle or nests past the JSON reader."""
    if id(value) in seen:
        raise _argument(name, "it contains a cycle; JSON has no way to carry one")
    if depth >= protocol.JSON_MAX_DEPTH:
        raise _argument(
            name,
            f"it nests {depth} levels deep; this emitter stops at "
            f"{protocol.JSON_MAX_DEPTH}, under the wire JSON reader's 128",
        )


def _hunk(index: int, hunk: object) -> dict[str, object]:
    """One hunk, checked member by member."""
    where = f"hunks[{index}]"
    if not wire.is_instance(hunk, dict):
        raise _argument(where, f"it must be an object, not {wire.type_name(hunk)}")
    try:
        entries = list(cast("dict[object, object]", hunk).items())
        hunk = dict(entries)
    except BaseException:  # noqa: BLE001 - a key's __hash__ may raise anything
        raise _argument(where, "its members could not be read") from None
    unknown = sorted(
        _member_name(key) for key in hunk if not _known_member(key, HUNK_MEMBERS)
    )
    if unknown:
        raise _argument(
            where,
            f"it carries {', '.join(unknown)}, which a hunk does not have; "
            f"a hunk is {', '.join(HUNK_MEMBERS)}",
        )
    line = _count(f"{where}.line", hunk.get("line"))
    if line < 1:
        raise _argument(
            name=f"{where}.line",
            problem="it is 1-based, so it starts at 1",
        )
    return {
        "line": line,
        "removed": _lines(f"{where}.removed", hunk.get("removed")),
        "added": _lines(f"{where}.added", hunk.get("added")),
    }


def _lines(name: str, value: object) -> list[str]:
    """One list of lines, each a string.

    Each line goes through :func:`_string` rather than an inline ``isinstance``:
    a diff line is a string the frame carries, so it needs the same UTF-8 check
    a table cell and a note do. A lone surrogate escaped here is a frame
    ``serde_json`` refuses, which is a kernel teardown for a line the cell could
    have fixed.
    """
    if not wire.is_instance(value, (list, tuple)):
        raise _argument(
            name, f"it must be a list of lines, not {wire.type_name(value)}"
        )
    return [
        _string(f"{name}[{index}]", line)
        for index, line in enumerate(_items(name, value))
    ]


def _argument(name: str, problem: str) -> CapabilityError:
    """One refusal, in the envelope `docs/errors.md` defines.

    A name built from a caller's key may carry a character no UTF-8 encoder can
    write, and this text becomes the done frame's message. It is not escaped
    here: ``wire.write_frame`` is the one place a frame's strings are escaped,
    and a refusal that escaped its own half would be a second copy to keep
    correct.
    """
    return CapabilityError(
        "tool.invalid_argument",
        f"`{name}` is refused: {problem}",
        {"argument": name},
    )


#: The one `ui` per interpreter. A snapshot neither carries nor clears it: the
#: next interpreter installs its own, and a handle on this process's frame
#: stream would be a dead descriptor in that one.
_UI = _Ui()


def install() -> _Ui:
    """Return the `ui` binding, built once and reused by every cell in this process."""
    return _UI


def attach(write_fd: int) -> None:
    """Point the binding at the frame stream."""
    _UI.attach(write_fd)


def emit(kind: str, data: dict[str, object]) -> dict[str, object]:
    """Emit one checked display fact through the process's frame stream."""
    return _UI._emit(kind, data)  # noqa: SLF001 - the one display writer
