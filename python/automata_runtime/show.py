"""`show`: one inert display/context call for a cell, replacing `print`.

`show(value, *, kind=None, to=Target.USER, context=None)` emits exactly one
`show` display fact carrying the presentation kind, its canonical value, a
plain-text fallback, the targets it was sent to and (when CONTEXT is targeted)
the context options. The client renders the fact; the daemon feeds the fallback
to the next compiled request when CONTEXT is set. Nothing is clipped here: an
oversized fact is refused by the display channel's cap, naming the artifact route.
"""

from __future__ import annotations

import json
from enum import IntFlag
from typing import cast, override

from automata_runtime import ui, wire
from automata_runtime.ai import CapabilityError, current_cell
from automata_runtime.ui import (
    _argument,
    _cell,
    _count,
    _hunk,
    _json_object,
    _lines,
    _sequence,
    _string,
    _text,
    _tree_node,
)

__all__ = [
    "BlockHandle",
    "ContextOptions",
    "Diff",
    "Table",
    "Target",
    "Tree",
    "show",
]

#: Inert presentation kinds a cell may show. Active kinds (WGSL, HTML, live
#: streams/canvas) are deliberately absent until a consent-gated view protocol.
_KINDS = ("plain", "markdown", "latex", "code", "log", "json", "diff", "table", "tree")


class Target(IntFlag):
    """Who receives one `show` call: the user, the model context, or both."""

    USER = 1
    CONTEXT = 2
    BOTH = USER | CONTEXT


class ContextOptions:
    """How a `show(..., to=Target.CONTEXT)` entry enters the model context.

    `label` names the injected data block (default `"show"`). `keep=True` pins
    the part against budget eviction; `keep=False` makes it evictable
    oldest-first when the context section overflows. Pinned parts are dropped
    last, only when they alone cannot fit, and an omission marker makes any
    loss visible.
    """

    __slots__ = ("keep", "label")

    def __init__(self, label: str = "show", *, keep: bool = False) -> None:
        """Label the injected part and say whether eviction keeps it."""
        label = _text(name="label", value=label)
        if not wire.is_instance(keep, bool):
            raise _argument(name="keep", problem="it must be true or false")
        self.label = label
        self.keep = bool(keep)

    @override
    def __repr__(self) -> str:
        """Show the options as their constructor would read them."""
        return f"ContextOptions(label={self.label!r}, keep={self.keep!r})"


class Diff:
    """A file change for `show`: path, hunks, and created/deleted flags."""

    __slots__ = ("created", "deleted", "hunks", "path")

    def __init__(
        self,
        path: str,
        hunks: object = (),
        *,
        created: bool = False,
        deleted: bool = False,
    ) -> None:
        """Keep the path, hunks and flags until `show` validates them."""
        self.path = path
        self.hunks = hunks
        self.created = created
        self.deleted = deleted


class Table:
    """A table for `show`: rows of scalar cells and optional headers."""

    __slots__ = ("code", "headers", "language", "rows")

    def __init__(
        self,
        rows: object,
        *,
        headers: object = (),
        code: int | None = None,
        language: str | None = None,
    ) -> None:
        """Keep rows, headers and highlighting hints until `show` validates them."""
        self.rows = rows
        self.headers = headers
        self.code = code
        self.language = language


class Tree:
    """A directory change or layout for `show`: a root and flat nodes."""

    __slots__ = ("nodes", "root")

    def __init__(self, root: str, nodes: object) -> None:
        """Keep the root and nodes until `show` validates them."""
        self.root = root
        self.nodes = nodes


class BlockHandle:
    """Opaque reference to the one display fact a `show` call emitted."""

    __slots__ = ("cell", "kind", "to")

    def __init__(self, cell: str, kind: str, to: Target) -> None:
        """Record the emitting cell, presentation kind and targets."""
        self.cell = cell
        self.kind = kind
        self.to = to

    @override
    def __repr__(self) -> str:
        """Name the handle's cell and kind without exposing its payload."""
        return f"BlockHandle(cell={self.cell!r}, kind={self.kind!r})"


def _inferred_kind(value: object) -> str:
    """Return the kind a structured value names without an explicit `kind`."""
    for kind, cls in (
        ("markdown", str),
        ("json", dict),
        ("diff", Diff),
        ("table", Table),
        ("tree", Tree),
    ):
        if wire.is_instance(value, cls):
            return kind
    if wire.is_instance(value, list):
        entries = cast("list[object]", value)
        if all(wire.is_instance(entry, str) for entry in entries):
            return "log"
    return ""


def _kind_of(value: object, kind: str | None) -> str:
    if kind is None:
        inferred = _inferred_kind(value)
        if inferred:
            return inferred
        raise _argument(
            name="value",
            problem=(
                "pass a string, dict (json), list of strings (log), or a Diff, "
                "Table or Tree"
            ),
        )
    kind = _text(name="kind", value=kind)
    if kind not in _KINDS:
        raise _argument(
            name="kind",
            problem=(
                f"`{kind}` is not an inert show kind; use one of {', '.join(_KINDS)}"
            ),
        )
    return kind


def _value_for(kind: str, value: object) -> tuple[object, str]:
    if kind in ("plain", "markdown", "latex", "code"):
        text = _text(name="value", value=value)
        return text, text
    if kind == "log":
        lines = _lines(name="value", value=value)
        return {"lines": lines}, "\n".join(lines)
    if kind == "json":
        obj = _json_object(name="value", value=value)
        return obj, json.dumps(obj, ensure_ascii=False, sort_keys=True)
    if kind == "diff":
        return _diff_value(value)
    if kind == "table":
        return _table_value(value)
    return _tree_value(value)


def _diff_value(value: object) -> tuple[dict[str, object], str]:
    if not wire.is_instance(value, Diff):
        raise _argument(name="value", problem="kind diff takes a Diff(path, hunks)")
    diff = cast("Diff", value)
    if not wire.is_instance(diff.created, bool) or not wire.is_instance(
        diff.deleted, bool
    ):
        raise _argument(
            name="value", problem="Diff created/deleted must be true or false"
        )
    if diff.created and diff.deleted:
        raise _argument(
            name="value", problem="a change is a creation or a deletion, not both"
        )
    path = _text(name="value.path", value=diff.path)
    hunks = [
        _hunk(index, hunk)
        for index, hunk in enumerate(_sequence(name="value.hunks", value=diff.hunks))
    ]
    data: dict[str, object] = {"path": path, "hunks": hunks}
    if diff.created:
        data["created"] = True
    if diff.deleted:
        data["deleted"] = True
    lines = [path]
    for hunk in hunks:
        lines.append(f"@@ {hunk['line']} @@")
        lines.extend(f"- {line}" for line in cast("list[str]", hunk["removed"]))
        lines.extend(f"+ {line}" for line in cast("list[str]", hunk["added"]))
    return data, "\n".join(lines)


def _table_value(value: object) -> tuple[dict[str, object], str]:
    if not wire.is_instance(value, Table):
        raise _argument(
            name="value", problem="kind table takes a Table(rows, headers=...)"
        )
    table = cast("Table", value)
    headers = [
        _string(f"value.headers[{index}]", header)
        for index, header in enumerate(
            _sequence(name="value.headers", value=table.headers)
        )
    ]
    rows: list[list[object]] = [
        [
            _cell(f"value.rows[{row}][{column}]", cell_value)
            for column, cell_value in enumerate(_sequence(f"value.rows[{row}]", cells))
        ]
        for row, cells in enumerate(_sequence(name="value.rows", value=table.rows))
    ]
    data: dict[str, object] = {"headers": headers, "rows": rows}
    if table.code is not None:
        data["code"] = _count(name="value.code", value=table.code)
    if table.language is not None:
        data["language"] = _text(name="value.language", value=table.language)
    fallback = ["\t".join(headers)] if headers else []
    fallback.extend("\t".join(str(cell_value) for cell_value in row) for row in rows)
    return data, "\n".join(fallback)


def _tree_value(value: object) -> tuple[dict[str, object], str]:
    if not wire.is_instance(value, Tree):
        raise _argument(name="value", problem="kind tree takes a Tree(root, nodes)")
    tree = cast("Tree", value)
    root = _text(name="value.root", value=tree.root)
    nodes = [
        _tree_node(index, node)
        for index, node in enumerate(_sequence(name="value.nodes", value=tree.nodes))
    ]
    lines = [root]
    lines.extend(
        f"{node['path']} {node['status']}" if "status" in node else str(node["path"])
        for node in nodes
    )
    return {"root": root, "nodes": nodes}, "\n".join(lines)


def show(
    value: object,
    *,
    kind: str | None = None,
    to: Target = Target.USER,
    context: ContextOptions | None = None,
) -> BlockHandle:
    """Show one inert value to the user and/or add it to the model context.

    Signature: `show(value, *, kind=None, to=Target.USER, context=None)`.

    `value` must be a `str` for the text kinds (`plain`, `markdown`, `latex`,
    `code`), a `dict` for `json`, a `list[str]` for `log`, or a `Diff`, `Table`
    or `Tree` for its own kind. Other Python values (int, float, bool, None) are
    refused; wrap mappings in a dict and lines in a list of strings.

    `kind` selects the renderer; without it a `str` defaults to markdown and a
    structure uses its own kind. `to` is `Target.USER`, `Target.CONTEXT` or
    `Target.BOTH`. `Target.USER` sends the value to the user display only;
    pass `Target.CONTEXT` or `Target.BOTH` when the model must read it back.
    Passing `context=ContextOptions(label=..., keep=...)` adds the
    plain-text fallback to the model context; it is refused unless `to` includes
    `Target.CONTEXT`.

    The display cap is 16,384 characters: an oversized fact is refused and names
    the artifact route rather than being clipped.
    """
    if not wire.is_instance(to, Target):
        raise _argument(
            name="to", problem="it must be Target.USER, Target.CONTEXT or Target.BOTH"
        )
    bits = int(to)
    if bits == 0 or bits & ~int(Target.BOTH) != 0:
        raise _argument(
            name="to", problem="it must be Target.USER, Target.CONTEXT or Target.BOTH"
        )
    context_target = bool(bits & int(Target.CONTEXT))
    if context is not None and not context_target:
        raise _argument(
            name="context",
            problem=(
                "ContextOptions requires Target.CONTEXT in `to`; it is not "
                "silently ignored"
            ),
        )
    if context is not None and not wire.is_instance(context, ContextOptions):
        raise _argument(name="context", problem="it must be a ContextOptions")
    resolved = _kind_of(value, kind)
    canonical, fallback = _value_for(resolved, value)
    targets = []
    if bits & int(Target.USER):
        targets.append("user")
    if context_target:
        targets.append("context")
    data: dict[str, object] = {
        "kind": resolved,
        "value": canonical,
        "fallback": fallback,
        "targets": targets,
    }
    if context_target:
        options = context or ContextOptions()
        data["context"] = {"label": options.label, "keep": options.keep}
    cell = current_cell()
    if cell is None:
        raise CapabilityError(
            code="internal.unexpected",
            message="show() was called outside a cell",
            details={"kind": "show"},
        )
    ui.emit("show", data)
    return BlockHandle(cell, resolved, to)
