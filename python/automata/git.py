# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.git tools (generated; do not edit)."""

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
    "branch_create",
    "branch_delete",
    "branch_list",
    "changes",
    "commit",
    "diff",
    "log",
    "merge",
    "repo_info",
    "show",
    "stage",
    "status",
    "worktree_create",
    "worktree_list",
    "worktree_remove",
]


def repo_info(path: str = ".") -> dict[str, object]:
    """Report repository top level, branch, HEAD, upstream and in-progress operation.

    Signature:
        automata.git.repo_info(path: str = ".") -> dict[str, object]

    Args:
        path: Repository path.

    """
    return cast("dict[str, object]", _invoke("automata.git.repo_info", {"path": path}))


def status(path: str = ".", limit: int = 200) -> dict[str, object]:
    """Report structured staged, unstaged, untracked and conflicted paths.

    Signature:
        automata.git.status(path: str = ".", limit: int = 200) -> dict[str, object]

    Args:
        path: Repository path.
        limit: Maximum entries.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.status",
            {
                "path": path,
                "limit": limit,
            },
        ),
    )


def log(
    path: str = ".",
    rev: str = "HEAD",
    limit: int = 20,
    paths: list[str] | None = None,
) -> dict[str, object]:
    """List commits newest first with author, time and parents.

    Signature:
        automata.git.log(path: str = ".", rev: str = "HEAD", limit: int = 20, paths: list[str] | None = None) -> dict[str, object]

    Args:
        path: Repository path.
        rev: Revision to walk.
        limit: Maximum commits.
        paths: Optional path filters.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.log",
            {
                "path": path,
                "rev": rev,
                "limit": limit,
                "paths": paths,
            },
        ),
    )


def diff(  # noqa: PLR0913
    path: str = ".",
    from_rev: str | None = None,
    to_rev: str | None = None,
    *,
    staged: bool = False,
    paths: list[str] | None = None,
    context: int = 3,
    max_chars: int = 12000,
) -> dict[str, object]:
    """Show a bounded patch for commits or the worktree.

    Signature:
        automata.git.diff(path: str = ".", from_rev: str | None = None, to_rev: str | None = None, *, staged: bool = False, paths: list[str] | None = None, context: int = 3, max_chars: int = 12000) -> dict[str, object]

    Args:
        path: Repository path.
        from_rev: Base revision.
        to_rev: Target revision.
        staged: Diff the index.
        paths: Optional path filters.
        context: Patch context lines.
        max_chars: Patch bound.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.diff",
            {
                "path": path,
                "from_rev": from_rev,
                "to_rev": to_rev,
                "staged": staged,
                "paths": paths,
                "context": context,
                "max_chars": max_chars,
            },
        ),
    )


def show(
    path: str = ".",
    rev: str = "HEAD",
    max_chars: int = 12000,
) -> dict[str, object]:
    """Show one commit metadata and bounded patch.

    Signature:
        automata.git.show(path: str = ".", rev: str = "HEAD", max_chars: int = 12000) -> dict[str, object]

    Args:
        path: Repository path.
        rev: Commit revision.
        max_chars: Patch bound.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.show",
            {
                "path": path,
                "rev": rev,
                "max_chars": max_chars,
            },
        ),
    )


def changes(  # noqa: PLR0913
    path: str = ".",
    from_rev: str | None = None,
    to_rev: str | None = None,
    *,
    staged: bool = False,
    paths: list[str] | None = None,
    merge_base: bool = True,
    max_hunks: int = 2000,
) -> dict[str, object]:
    """Return structured zero-context hunks for a branch or working-tree diff.

    Signature:
        automata.git.changes(path: str = ".", from_rev: str | None = None, to_rev: str | None = None, *, staged: bool = False, paths: list[str] | None = None, merge_base: bool = True, max_hunks: int = 2000) -> dict[str, object]

    Args:
        path: Repository path.
        from_rev: Base revision.
        to_rev: Target revision.
        staged: Diff the index.
        paths: Optional path filters.
        merge_base: Compare from the merge base of both revisions.
        max_hunks: Maximum changed hunks.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.changes",
            {
                "path": path,
                "from_rev": from_rev,
                "to_rev": to_rev,
                "staged": staged,
                "paths": paths,
                "merge_base": merge_base,
                "max_hunks": max_hunks,
            },
        ),
    )


def branch_list(path: str = ".") -> dict[str, object]:
    """List local branches with head, upstream and checked-out worktree.

    Signature:
        automata.git.branch_list(path: str = ".") -> dict[str, object]

    Args:
        path: Repository path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.branch_list",
            {
                "path": path,
            },
        ),
    )


def worktree_list(path: str = ".") -> dict[str, object]:
    """List registered worktrees with branch, detach, lock and managed flags.

    Signature:
        automata.git.worktree_list(path: str = ".") -> dict[str, object]

    Args:
        path: Repository path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.worktree_list",
            {
                "path": path,
            },
        ),
    )


def stage(path: str = ".", paths: list[str] | None = None) -> dict[str, object]:
    """Stage explicit workspace-relative paths with literal pathspecs.

    Signature:
        automata.git.stage(path: str = ".", paths: list[str] | None = None) -> dict[str, object]

    Args:
        path: Repository path.
        paths: Paths to stage.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.stage",
            {
                "path": path,
                "paths": paths,
            },
        ),
    )


def commit(path: str = ".", message: str = "") -> dict[str, object]:
    """Create a normal commit so project hooks and signing apply.

    Signature:
        automata.git.commit(path: str = ".", message: str = "") -> dict[str, object]

    Args:
        path: Repository path.
        message: Commit message.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.commit",
            {
                "path": path,
                "message": message,
            },
        ),
    )


def branch_create(
    path: str = ".",
    name: str = "",
    start: str = "HEAD",
) -> dict[str, object]:
    """Create a local branch from a validated commit without switching.

    Signature:
        automata.git.branch_create(path: str = ".", name: str = "", start: str = "HEAD") -> dict[str, object]

    Args:
        path: Repository path.
        name: New branch name.
        start: Start revision.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.branch_create",
            {
                "path": path,
                "name": name,
                "start": start,
            },
        ),
    )


def branch_delete(path: str = ".", name: str = "") -> dict[str, object]:
    """Delete a fully merged, unchecked-out local branch.

    Signature:
        automata.git.branch_delete(path: str = ".", name: str = "") -> dict[str, object]

    Args:
        path: Repository path.
        name: Branch name.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.branch_delete",
            {
                "path": path,
                "name": name,
            },
        ),
    )


def merge(
    path: str = ".",
    branch: str = "",
    message: str | None = None,
    *,
    no_ff: bool = False,
) -> dict[str, object]:
    """Merge a branch into a clean worktree, leaving conflicts with paths.

    Signature:
        automata.git.merge(path: str = ".", branch: str = "", message: str | None = None, *, no_ff: bool = False) -> dict[str, object]

    Args:
        path: Repository path.
        branch: Branch to merge.
        message: Merge message.
        no_ff: Disable fast-forward.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.merge",
            {
                "path": path,
                "branch": branch,
                "message": message,
                "no_ff": no_ff,
            },
        ),
    )


def worktree_create(
    name: str = "",
    path: str = ".",
    base: str = "HEAD",
    branch: str | None = None,
    *,
    detach: bool = False,
) -> dict[str, object]:
    """Create a linked worktree under .automata/worktrees.

    Signature:
        automata.git.worktree_create(name: str = "", path: str = ".", base: str = "HEAD", branch: str | None = None, *, detach: bool = False) -> dict[str, object]

    Args:
        name: Managed worktree name.
        path: Repository path.
        base: Base revision.
        branch: Optional branch.
        detach: Detach HEAD.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.worktree_create",
            {
                "name": name,
                "path": path,
                "base": base,
                "branch": branch,
                "detach": detach,
            },
        ),
    )


def worktree_remove(
    name: str = "",
    path: str = ".",
    *,
    delete_branch: bool = False,
) -> dict[str, object]:
    """Remove a clean managed worktree, optionally deleting its merged branch.

    Signature:
        automata.git.worktree_remove(name: str = "", path: str = ".", *, delete_branch: bool = False) -> dict[str, object]

    Args:
        name: Managed worktree name.
        path: Repository path.
        delete_branch: Delete merged branch.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.worktree_remove",
            {
                "name": name,
                "path": path,
                "delete_branch": delete_branch,
            },
        ),
    )


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "git"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
