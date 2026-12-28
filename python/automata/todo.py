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
from automata_runtime.automata_api_spec import UNSET as _UNSET

if TYPE_CHECKING:
    import builtins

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


def list_items() -> dict[str, object]:
    """Return the session todolist with counts, active id and derived readiness.

    Signature:
        automata.todo.list_items() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.todo.list_items", {}))


def show_item(item_id: str) -> dict[str, object]:
    """Return one todo item with derived readiness.

    Signature:
        automata.todo.show_item(item_id: str) -> dict[str, object]

    Args:
        item_id: Todo item id.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.show_item",
            {
                "item_id": item_id,
            },
        ),
    )


def add_item(  # noqa: PLR0913, PLR0917
    title: str,
    kind: str = "implement",
    description: str = "",
    skills: list[str] | None = None,
    depends_on: list[str] | None = None,
    checks: list[dict[str, object]] | None = None,
) -> dict[str, object]:
    """Add one todo item.

    Signature:
        automata.todo.add_item(title: str, kind: str = "implement", description: str = "", skills: list[str] | None = None, depends_on: list[str] | None = None, checks: list[dict[str, object]] | None = None) -> dict[str, object]

    Args:
        title: Item title.
        kind: Item kind slug.
        description: Item description.
        skills: Assigned skills.
        depends_on: Dependency item ids.
        checks: Validation checks.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.add_item",
            {
                "title": title,
                "kind": kind,
                "description": description,
                "skills": skills,
                "depends_on": depends_on,
                "checks": checks,
            },
        ),
    )


def update_item(  # noqa: PLR0913
    item_id: str,
    *,
    title: object = _UNSET,
    kind: object = _UNSET,
    description: object = _UNSET,
    skills: object = _UNSET,
    depends_on: object = _UNSET,
    checks: object = _UNSET,
) -> dict[str, object]:
    """Update todo item content before it is started.

    Signature:
        automata.todo.update_item(item_id: str, *, title: object = _UNSET, kind: object = _UNSET, description: object = _UNSET, skills: object = _UNSET, depends_on: object = _UNSET, checks: object = _UNSET) -> dict[str, object]

    Args:
        item_id: Todo item id.
        title: New title.
        kind: New kind.
        description: New description.
        skills: New skills.
        depends_on: New dependencies.
        checks: New checks.

    """
    arguments: dict[str, object] = {
        "item_id": item_id,
    }
    if title is not _UNSET:
        arguments["title"] = title
    if kind is not _UNSET:
        arguments["kind"] = kind
    if description is not _UNSET:
        arguments["description"] = description
    if skills is not _UNSET:
        arguments["skills"] = skills
    if depends_on is not _UNSET:
        arguments["depends_on"] = depends_on
    if checks is not _UNSET:
        arguments["checks"] = checks
    return cast(
        "dict[str, object]",
        _invoke("automata.todo.update_item", arguments),
    )


def start_item(item_id: str) -> dict[str, object]:
    """Start one ready todo item and freeze its contract.

    Signature:
        automata.todo.start_item(item_id: str) -> dict[str, object]

    Args:
        item_id: Todo item id.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.start_item",
            {
                "item_id": item_id,
            },
        ),
    )


def block_item(item_id: str, reason: str) -> dict[str, object]:
    """Mark the active todo item blocked.

    Signature:
        automata.todo.block_item(item_id: str, reason: str) -> dict[str, object]

    Args:
        item_id: Todo item id.
        reason: Block reason.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.block_item",
            {
                "item_id": item_id,
                "reason": reason,
            },
        ),
    )


def unblock_item(item_id: str) -> dict[str, object]:
    """Return a blocked todo item to open.

    Signature:
        automata.todo.unblock_item(item_id: str) -> dict[str, object]

    Args:
        item_id: Todo item id.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.unblock_item",
            {
                "item_id": item_id,
            },
        ),
    )


def complete_item(item_id: str, judgement: str = "") -> dict[str, object]:
    """Complete the active todo item after checks or judgement.

    Signature:
        automata.todo.complete_item(item_id: str, judgement: str = "") -> dict[str, object]

    Args:
        item_id: Todo item id.
        judgement: Rationale for unchecked items.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.complete_item",
            {
                "item_id": item_id,
                "judgement": judgement,
            },
        ),
    )


def cancel_item(item_id: str) -> dict[str, object]:
    """Cancel one todo item.

    Signature:
        automata.todo.cancel_item(item_id: str) -> dict[str, object]

    Args:
        item_id: Todo item id.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.todo.cancel_item",
            {
                "item_id": item_id,
            },
        ),
    )


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "todo"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
