# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.knowledge tools (generated; do not edit)."""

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
    "node",
    "outline",
    "refresh",
    "resolve_many",
    "search",
    "status",
]


def status() -> dict[str, object]:
    """Report knowledge index status.

    Signature:
        automata.knowledge.status() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.knowledge.status", {}))


def search(query: str, budget_tokens: int = 1600) -> dict[str, object]:
    """Search indexed workspace knowledge.

    Signature:
        automata.knowledge.search(query: str, budget_tokens: int = 1600) -> dict[str, object]

    Args:
        query: Search query.
        budget_tokens: Answer token budget.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.search",
            {
                "query": query,
                "budget_tokens": budget_tokens,
            },
        ),
    )


def resolve_many(keys: Sequence[str]) -> dict[str, object]:
    """Resolve knowledge identities.

    Signature:
        automata.knowledge.resolve_many(keys: Sequence[str]) -> dict[str, object]

    Args:
        keys: Keys to resolve.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.resolve_many",
            {
                "keys": keys,
            },
        ),
    )


def node(key: str) -> dict[str, object]:
    """Read one knowledge node.

    Signature:
        automata.knowledge.node(key: str) -> dict[str, object]

    Args:
        key: Knowledge node key.

    """
    return cast("dict[str, object]", _invoke("automata.knowledge.node", {"key": key}))


def outline(path: str) -> dict[str, object]:
    """Read one file outline.

    Signature:
        automata.knowledge.outline(path: str) -> dict[str, object]

    Args:
        path: Workspace-relative file path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.outline",
            {
                "path": path,
            },
        ),
    )


def refresh() -> dict[str, object]:
    """Refresh derived knowledge data.

    Signature:
        automata.knowledge.refresh() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.knowledge.refresh", {}))


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "knowledge"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
