# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.todo tools (generated; do not edit)."""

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
    "add_item",
    "block_item",
    "cancel_item",
    "complete_item",
    "list_items",
    "show_item",
    "start_item",
    "unblock_item",
    "update_item",
]


def list_items() -> Sequence[dict[str, object]]:
    """List todo items.

    Signature:
        automata.todo.list_items() -> Sequence[dict[str, object]]

    """
    return cast("Sequence[dict[str, object]]", _invoke("automata.todo.list_items", {}))


def show_item(id: str) -> dict[str, object]:  # noqa: A002
    """Show one todo item.

    Signature:
        automata.todo.show_item(id: str) -> dict[str, object]

    Args:
        id: Todo item id.

    """
    return cast("dict[str, object]", _invoke("automata.todo.show_item", {"id": id}))


def add_item(title: str, description: str = "") -> dict[str, object]:
    """Add a todo item.

    Signature:
        automata.todo.add_item(title: str, description: str = "") -> dict[str, object]

    Args:
        title: Item title.
        description: Item description.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.add_item",
            {
                "title": title,
                "description": description,
            },
        ),
    )


def update_item(
    id: str,  # noqa: A002
    title: str | None = None,
    description: str | None = None,
) -> dict[str, object]:
    """Update todo metadata.

    Signature:
        automata.todo.update_item(id: str, title: str | None = None, description: str | None = None) -> dict[str, object]

    Args:
        id: Todo item id.
        title: New title.
        description: New description.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.update_item",
            {
                "id": id,
                "title": title,
                "description": description,
            },
        ),
    )


def start_item(id: str) -> dict[str, object]:  # noqa: A002
    """Mark one todo item in progress.

    Signature:
        automata.todo.start_item(id: str) -> dict[str, object]

    Args:
        id: Todo item id.

    """
    return cast("dict[str, object]", _invoke("automata.todo.start_item", {"id": id}))


def block_item(id: str, reason: str = "") -> dict[str, object]:  # noqa: A002
    """Mark one todo item blocked.

    Signature:
        automata.todo.block_item(id: str, reason: str = "") -> dict[str, object]

    Args:
        id: Todo item id.
        reason: Block reason.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.block_item",
            {
                "id": id,
                "reason": reason,
            },
        ),
    )


def unblock_item(id: str) -> dict[str, object]:  # noqa: A002
    """Unblock one todo item.

    Signature:
        automata.todo.unblock_item(id: str) -> dict[str, object]

    Args:
        id: Todo item id.

    """
    return cast("dict[str, object]", _invoke("automata.todo.unblock_item", {"id": id}))


def complete_item(id: str) -> dict[str, object]:  # noqa: A002
    """Complete one todo item.

    Signature:
        automata.todo.complete_item(id: str) -> dict[str, object]

    Args:
        id: Todo item id.

    """
    return cast("dict[str, object]", _invoke("automata.todo.complete_item", {"id": id}))


def cancel_item(id: str) -> dict[str, object]:  # noqa: A002
    """Cancel one todo item.

    Signature:
        automata.todo.cancel_item(id: str) -> dict[str, object]

    Args:
        id: Todo item id.

    """
    return cast("dict[str, object]", _invoke("automata.todo.cancel_item", {"id": id}))


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "todo"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
