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
from automata_runtime.automata_api_spec import UNSET as _UNSET

if TYPE_CHECKING:
    import builtins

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


def info() -> dict[str, object]:
    """Report workspace root, marker, vault layout and project registry summary.

    Signature:
        automata.workspace.info() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.workspace.info", {}))


def validate() -> dict[str, object]:
    """Validate the project registry and return structured errors and projects.

    Signature:
        automata.workspace.validate() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.workspace.validate", {}))


def list_projects() -> dict[str, object]:
    """List validated projects declared in the workspace registry.

    Signature:
        automata.workspace.list_projects() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.workspace.list_projects", {}))


def show_project(project_id: str) -> dict[str, object]:
    """Show one project with resolved root, source file and dependencies.

    Signature:
        automata.workspace.show_project(project_id: str) -> dict[str, object]

    Args:
        project_id: Project id.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.show_project",
            {
                "project_id": project_id,
            },
        ),
    )


def resolve_path(path: str = ".") -> dict[str, object]:
    """Resolve a workspace-relative path and attribute it to its deepest project.

    Signature:
        automata.workspace.resolve_path(path: str = ".") -> dict[str, object]

    Args:
        path: Workspace-relative path.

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


def init() -> dict[str, object]:
    """Create or repair the .automata marker and vault folders idempotently.

    Signature:
        automata.workspace.init() -> dict[str, object]

    """
    return cast("dict[str, object]", _invoke("automata.workspace.init", {}))


def add_project(  # noqa: PLR0913, PLR0917
    project_id: str,
    name: str,
    root: str,
    languages: list[str],
    ignore: list[str] | None = None,
    build: list[str] | None = None,
    default_branch: str | None = None,
    parent: str | None = None,
    depends_on: list[str] | None = None,
) -> dict[str, object]:
    """Validate and add a project as a registry fragment.

    Signature:
        automata.workspace.add_project(project_id: str, name: str, root: str, languages: list[str], ignore: list[str] | None = None, build: list[str] | None = None, default_branch: str | None = None, parent: str | None = None, depends_on: list[str] | None = None) -> dict[str, object]

    Args:
        project_id: Project id slug.
        name: Project display name.
        root: Workspace-relative project root.
        languages: Declared languages.
        ignore: Ignore globs.
        build: Build commands.
        default_branch: Default branch.
        parent: Parent project id.
        depends_on: Dependency project ids.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.add_project",
            {
                "project_id": project_id,
                "name": name,
                "root": root,
                "languages": languages,
                "ignore": ignore,
                "build": build,
                "default_branch": default_branch,
                "parent": parent,
                "depends_on": depends_on,
            },
        ),
    )


def update_project(  # noqa: PLR0913
    project_id: str,
    *,
    name: object = _UNSET,
    root: object = _UNSET,
    languages: object = _UNSET,
    ignore: object = _UNSET,
    build: object = _UNSET,
    default_branch: object = _UNSET,
    parent: object = _UNSET,
    depends_on: object = _UNSET,
) -> dict[str, object]:
    """Update a project declaration with full prospective validation.

    Signature:
        automata.workspace.update_project(project_id: str, *, name: object = _UNSET, root: object = _UNSET, languages: object = _UNSET, ignore: object = _UNSET, build: object = _UNSET, default_branch: object = _UNSET, parent: object = _UNSET, depends_on: object = _UNSET) -> dict[str, object]

    Args:
        project_id: Project id.
        name: New display name.
        root: New root.
        languages: New languages.
        ignore: New ignore globs.
        build: New build commands.
        default_branch: New default branch.
        parent: New parent id.
        depends_on: New dependency ids.

    """
    arguments: dict[str, object] = {
        "project_id": project_id,
    }
    if name is not _UNSET:
        arguments["name"] = name
    if root is not _UNSET:
        arguments["root"] = root
    if languages is not _UNSET:
        arguments["languages"] = languages
    if ignore is not _UNSET:
        arguments["ignore"] = ignore
    if build is not _UNSET:
        arguments["build"] = build
    if default_branch is not _UNSET:
        arguments["default_branch"] = default_branch
    if parent is not _UNSET:
        arguments["parent"] = parent
    if depends_on is not _UNSET:
        arguments["depends_on"] = depends_on
    return cast(
        "dict[str, object]",
        _invoke("automata.workspace.update_project", arguments),
    )


def remove_project(project_id: str) -> dict[str, object]:
    """Remove a project declaration without deleting project files.

    Signature:
        automata.workspace.remove_project(project_id: str) -> dict[str, object]

    Args:
        project_id: Project id.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.workspace.remove_project",
            {
                "project_id": project_id,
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
