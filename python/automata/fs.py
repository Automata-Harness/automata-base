# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.fs tools (generated; do not edit)."""

from __future__ import annotations

from typing import TYPE_CHECKING, cast

from automata_runtime.automata_api import (
    invoke as _invoke,
)
from automata_runtime.automata_api import (
    module_attribute_error as _module_attribute_error,
)

if TYPE_CHECKING:
    import builtins
    from collections.abc import Sequence

__all__ = [
    "delete",
    "edit",
    "list",
    "move",
    "read",
    "stat",
    "write",
]


def list(path: str = ".") -> Sequence[dict[str, object]]:  # noqa: A001
    """List one directory in the workspace through the daemon bridge.

    Signature:
        automata.fs.list(path: str = ".") -> Sequence[dict[str, object]]

    Args:
        path: Workspace-relative directory path.

    """
    return cast(
        "Sequence[dict[str, object]]",
        _invoke(
            "automata.fs.list",
            {
                "path": path,
            },
        ),
    )


def read(path: str, offset: int = 0, limit: int = 2000) -> str:
    """Read a bounded slice of one workspace text file.

    Signature:
        automata.fs.read(path: str, offset: int = 0, limit: int = 2000) -> str

    Args:
        path: Workspace-relative file path.
        offset: Zero-based line offset.
        limit: Maximum lines to return.

    """
    return cast(
        "str",
        _invoke(
            "automata.fs.read",
            {
                "path": path,
                "offset": offset,
                "limit": limit,
            },
        ),
    )


def write(path: str, content: str) -> dict[str, object]:
    """Write a workspace text file through permission checks.

    Signature:
        automata.fs.write(path: str, content: str) -> dict[str, object]

    Args:
        path: Workspace-relative file path.
        content: Text content to write.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.fs.write",
            {
                "path": path,
                "content": content,
            },
        ),
    )


def edit(path: str, old: str, new: str, count: int = 1) -> dict[str, object]:
    """Replace bounded occurrences of text in a workspace file.

    Signature:
        automata.fs.edit(path: str, old: str, new: str, count: int = 1) -> dict[str, object]

    Args:
        path: Workspace-relative file path.
        old: Exact text to replace.
        new: Replacement text.
        count: Maximum replacements.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.fs.edit",
            {
                "path": path,
                "old": old,
                "new": new,
                "count": count,
            },
        ),
    )


def delete(path: str, *, recursive: bool = False) -> dict[str, object]:
    """Delete a workspace file or directory through permission checks.

    Signature:
        automata.fs.delete(path: str, *, recursive: bool = False) -> dict[str, object]

    Args:
        path: Workspace-relative target path.
        recursive: Allow recursive directory deletion.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.fs.delete",
            {
                "path": path,
                "recursive": recursive,
            },
        ),
    )


def move(source: str, destination: str) -> dict[str, object]:
    """Move a workspace file or directory.

    Signature:
        automata.fs.move(source: str, destination: str) -> dict[str, object]

    Args:
        source: Workspace-relative source path.
        destination: Workspace-relative destination path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.fs.move",
            {
                "source": source,
                "destination": destination,
            },
        ),
    )


def stat(path: str) -> dict[str, object]:
    """Return bounded metadata for one workspace path.

    Signature:
        automata.fs.stat(path: str) -> dict[str, object]

    Args:
        path: Workspace-relative path.

    """
    return cast("dict[str, object]", _invoke("automata.fs.stat", {"path": path}))


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "fs"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
