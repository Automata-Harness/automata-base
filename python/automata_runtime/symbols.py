# SPDX-License-Identifier: MIT OR Apache-2.0
"""Per-cell symbol metadata: names, kinds, definition sizes and timestamps.

The full namespace inventory reports every name the session holds. This module
reports the symbols a cell actually defined or changed, with a source-sized
definition and a timestamp, so the UI can list symbols per terminal without
ever carrying a value or a repr.
"""

from __future__ import annotations

import ast
from typing import cast

from automata_runtime import delta


def _binding_nodes(tree: ast.AST) -> dict[str, tuple[str, int, int]]:  # noqa: C901, PLR0912
    """Map names bound by top-level statements to (kind, start_line, end_line)."""
    out: dict[str, tuple[str, int, int]] = {}
    for node in getattr(tree, "body", ()):
        start = int(getattr(node, "lineno", 1))
        end = int(getattr(node, "end_lineno", start) or start)
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            out[node.name] = ("function", start, end)
        elif isinstance(node, ast.ClassDef):
            out[node.name] = ("class", start, end)
        elif isinstance(node, (ast.Import, ast.ImportFrom)):
            for alias in node.names:
                if alias.name == "*":
                    continue
                name = alias.asname or alias.name.split(".")[0]
                out[name] = ("module", start, end)
        elif isinstance(node, (ast.Assign, ast.AnnAssign, ast.AugAssign)):
            is_lambda = isinstance(getattr(node, "value", None), ast.Lambda)
            targets: list[ast.expr] = []
            if isinstance(node, ast.Assign):
                targets = list(node.targets)
            else:
                target = getattr(node, "target", None)
                if isinstance(target, ast.expr):
                    targets = [target]
            for target in targets:
                for child in ast.walk(target):
                    if not isinstance(child, ast.Name) or not isinstance(
                        child.ctx, ast.Store
                    ):
                        continue
                    if is_lambda:
                        kind = "function"
                    elif child.id.isupper():
                        kind = "constant"
                    else:
                        kind = "variable"
                    out[child.id] = (kind, start, end)
        elif isinstance(node, (ast.For, ast.AsyncFor, ast.With, ast.AsyncWith)):
            for child in ast.walk(node):
                if isinstance(child, ast.Name) and isinstance(child.ctx, ast.Store):
                    out[child.id] = ("variable", start, end)
    return out


def _source_size(lines: list[str], start: int, end: int, fallback: int) -> int:
    if start <= 0 or end < start or end > len(lines):
        return fallback
    return len("\n".join(lines[start - 1 : end]).encode("utf-8"))


def report(  # noqa: PLR0913
    namespace: dict[str, object],
    code: str,
    before: frozenset[str],
    meta: dict[str, dict[str, object]],
    *,
    cell: str,
    timestamp_ms: int,
) -> dict[str, object]:
    """Update meta and return the symbols changed by one cell."""
    tree: ast.AST | None = None
    try:
        tree = ast.parse(code)
    except SyntaxError:
        tree = None
    bindings = _binding_nodes(tree) if tree is not None else {}
    lines = code.splitlines()
    fallback_size = len(code.encode("utf-8"))
    current = delta.bound_names(namespace)
    names = sorted(set(bindings) | (current - before))
    rows: list[dict[str, object]] = []
    removed: list[str] = []
    for name in names:
        if name not in current:
            if name in meta:
                meta.pop(name, None)
                removed.append(name)
            continue
        binding = bindings.get(name)
        if binding is not None:
            kind, start, end = binding
            size = _source_size(lines, start, end, fallback_size)
        else:
            existing = meta.get(name)
            if existing is not None:
                kind = str(existing.get("kind", "variable"))
                size = int(cast("int", existing.get("size", fallback_size)))
            else:
                kind = "function" if callable(namespace[name]) else "variable"
                size = fallback_size
        row: dict[str, object] = {
            "name": name,
            "kind": kind,
            "size": max(1, size),
            "date": timestamp_ms,
            "cell": cell,
        }
        meta[name] = row
        rows.append(row)
    for stale in [name for name in meta if name not in current]:
        meta.pop(stale, None)
        if stale not in removed:
            removed.append(stale)
    rows.sort(key=lambda item: str(item["name"]))
    return {
        "symbols": rows[:128],
        "removed": sorted(removed)[:128],
        "hidden": max(0, len(rows) - 128),
    }
