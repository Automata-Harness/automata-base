# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.workspace tools (generated; do not edit)."""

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
    "add_project",
    "info",
    "init",
    "list_projects",
    "remove_project",
    "resolve_path",
    "show_project",
    "update_project",
    "validate",
]


def info(path: str = ".") -> dict[str, object]:
    """Report workspace configuration summary.

    Signature:
        automata.workspace.info(path: str = ".") -> dict[str, object]

    Args:
        path: Workspace path.

    """
    return cast("dict[str, object]", _invoke("automata.workspace.info", {"path": path}))


def validate() -> dict[str, object]:
    """Validate workspace configuration.

    Signature:
        automata.workspace.validate() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.workspace.validate", {}))


def list_projects() -> Sequence[dict[str, object]]:
    """List workspace projects.

    Signature:
        automata.workspace.list_projects() -> Sequence[dict[str, object]]

    """
    return cast(
        "Sequence[dict[str, object]]",
        _invoke(
            "automata.workspace.list_projects",
            {},
        ),
    )


def show_project(name: str) -> dict[str, object]:
    """Show one project configuration.

    Signature:
        automata.workspace.show_project(name: str) -> dict[str, object]

    Args:
        name: Project name.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.show_project",
            {
                "name": name,
            },
        ),
    )


def resolve_path(path: str) -> dict[str, object]:
    """Resolve one workspace path safely.

    Signature:
        automata.workspace.resolve_path(path: str) -> dict[str, object]

    Args:
        path: Path to resolve.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.resolve_path",
            {
                "path": path,
            },
        ),
    )


def init(name: str) -> dict[str, object]:
    """Initialize a workspace project registry.

    Signature:
        automata.workspace.init(name: str) -> dict[str, object]

    Args:
        name: Project name.

    """
    return cast("dict[str, object]", _invoke("automata.workspace.init", {"name": name}))


def add_project(name: str, path: str) -> dict[str, object]:
    """Add one workspace project.

    Signature:
        automata.workspace.add_project(name: str, path: str) -> dict[str, object]

    Args:
        name: Project name.
        path: Project path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.add_project",
            {
                "name": name,
                "path": path,
            },
        ),
    )


def update_project(name: str, path: str | None = None) -> dict[str, object]:
    """Update one workspace project.

    Signature:
        automata.workspace.update_project(name: str, path: str | None = None) -> dict[str, object]

    Args:
        name: Project name.
        path: New project path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.update_project",
            {
                "name": name,
                "path": path,
            },
        ),
    )


def remove_project(name: str) -> dict[str, object]:
    """Remove one workspace project.

    Signature:
        automata.workspace.remove_project(name: str) -> dict[str, object]

    Args:
        name: Project name.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.remove_project",
            {
                "name": name,
            },
        ),
    )


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "workspace"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
