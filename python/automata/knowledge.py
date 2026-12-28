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

__all__ = [
    "node",
    "outline",
    "refresh",
    "resolve_many",
    "search",
    "status",
]


def status(scope: object | None = None) -> dict[str, object]:
    """Report index coverage, freshness, target kinds, graph edge counts and revision.

    Signature:
        automata.knowledge.status(scope: object | None = None) -> dict[str, object]

    Args:
        scope: Optional scope selector.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.status",
            {
                "scope": scope,
            },
        ),
    )


def search(  # noqa: PLR0913, PLR0917
    aspects: object | None = None,
    scope: object | None = None,
    kinds: list[str] | None = None,
    labels: list[str] | None = None,
    limit: int = 5,
    budget_tokens: int | None = None,
    *,
    detail: bool = False,
    report: str | None = None,
) -> dict[str, object]:
    """Find pointer targets for query aspects or a bug/crash report.

    Signature:
        automata.knowledge.search(aspects: object | None = None, scope: object | None = None, kinds: list[str] | None = None, labels: list[str] | None = None, limit: int = 5, budget_tokens: int | None = None, *, detail: bool = False, report: str | None = None) -> dict[str, object]

    Args:
        aspects: Query aspects or identifier.
        scope: Optional scope selector.
        kinds: Optional target kinds.
        labels: Optional required labels.
        limit: Maximum results.
        budget_tokens: Answer token budget.
        detail: Return full metadata.
        report: Optional bug/crash report text.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.search",
            {
                "aspects": aspects,
                "scope": scope,
                "kinds": kinds,
                "labels": labels,
                "limit": limit,
                "budget_tokens": budget_tokens,
                "detail": detail,
                "report": report,
            },
        ),
    )


def resolve_many(
    symbols: object | None = None,
    limit_per: int = 1,
) -> dict[str, object]:
    """Resolve exact symbol names to compact pointer targets in one call.

    Signature:
        automata.knowledge.resolve_many(symbols: object | None = None, limit_per: int = 1) -> dict[str, object]

    Args:
        symbols: Symbol names to resolve.
        limit_per: Maximum matches per symbol.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.resolve_many",
            {
                "symbols": symbols,
                "limit_per": limit_per,
            },
        ),
    )


def node(
    target_id: str,
    depth: int = 0,
    budget_tokens: int = 600,
    *,
    detail: bool = False,
) -> dict[str, object]:
    """Read one target's compact one-hop graph links and metadata.

    Signature:
        automata.knowledge.node(target_id: str, depth: int = 0, budget_tokens: int = 600, *, detail: bool = False) -> dict[str, object]

    Args:
        target_id: Knowledge target id.
        depth: Child depth.
        budget_tokens: Answer token budget.
        detail: Return full metadata.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.node",
            {
                "target_id": target_id,
                "depth": depth,
                "budget_tokens": budget_tokens,
                "detail": detail,
            },
        ),
    )


def outline(
    target: str | None = None,
    depth: int = 2,
    budget_tokens: int = 1200,
) -> dict[str, object]:
    """List bounded INDEX/directory/file child pointers for orientation.

    Signature:
        automata.knowledge.outline(target: str | None = None, depth: int = 2, budget_tokens: int = 1200) -> dict[str, object]

    Args:
        target: Optional target selector.
        depth: Child depth.
        budget_tokens: Answer token budget.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.outline",
            {
                "target": target,
                "depth": depth,
                "budget_tokens": budget_tokens,
            },
        ),
    )


def refresh(
    scope: object | None = None,
    paths: list[str] | None = None,
) -> dict[str, object]:
    """Incrementally refresh the workspace knowledge index and graph edges.

    Signature:
        automata.knowledge.refresh(scope: object | None = None, paths: list[str] | None = None) -> dict[str, object]

    Args:
        scope: Optional scope selector.
        paths: Optional paths to refresh.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.knowledge.refresh",
            {
                "scope": scope,
                "paths": paths,
            },
        ),
    )


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "knowledge"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
