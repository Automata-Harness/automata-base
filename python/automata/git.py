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
    from collections.abc import Sequence

__all__ = [
    "branch_create",
    "branch_delete",
    "branch_list",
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
    """Report repository root, branch, head and state.

    Signature:
        automata.git.repo_info(path: str = ".") -> dict[str, object]

    Args:
        path: Repository path.

    """
    return cast("dict[str, object]", _invoke("automata.git.repo_info", {"path": path}))


def status(path: str = ".", limit: int = 200) -> dict[str, object]:
    """Report staged, unstaged, untracked and conflicted paths.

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


def log(path: str = ".", rev: str = "HEAD", limit: int = 20) -> dict[str, object]:
    """List commits newest first.

    Signature:
        automata.git.log(path: str = ".", rev: str = "HEAD", limit: int = 20) -> dict[str, object]

    Args:
        path: Repository path.
        rev: Revision to walk.
        limit: Maximum commits.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.log",
            {
                "path": path,
                "rev": rev,
                "limit": limit,
            },
        ),
    )


def diff(
    path: str = ".",
    from_rev: str | None = None,
    to_rev: str | None = None,
    *,
    staged: bool = False,
    max_chars: int = 12000,
) -> dict[str, object]:
    """Show a bounded patch for commits or the worktree.

    Signature:
        automata.git.diff(path: str = ".", from_rev: str | None = None, to_rev: str | None = None, *, staged: bool = False, max_chars: int = 12000) -> dict[str, object]

    Args:
        path: Repository path.
        from_rev: Base revision.
        to_rev: Target revision.
        staged: Diff the index.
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


def branch_list(path: str = ".") -> dict[str, object]:
    """List local branches and worktrees.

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
    """List registered worktrees.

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


def stage(paths: Sequence[str], path: str = ".") -> dict[str, object]:
    """Stage explicit workspace-relative paths.

    Signature:
        automata.git.stage(paths: Sequence[str], path: str = ".") -> dict[str, object]

    Args:
        paths: Paths to stage.
        path: Repository path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.stage",
            {
                "paths": paths,
                "path": path,
            },
        ),
    )


def commit(message: str, path: str = ".") -> dict[str, object]:
    """Create a normal commit with hooks and signing.

    Signature:
        automata.git.commit(message: str, path: str = ".") -> dict[str, object]

    Args:
        message: Commit message.
        path: Repository path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.commit",
            {
                "message": message,
                "path": path,
            },
        ),
    )


def branch_create(name: str, path: str = ".", start: str = "HEAD") -> dict[str, object]:
    """Create a branch without switching.

    Signature:
        automata.git.branch_create(name: str, path: str = ".", start: str = "HEAD") -> dict[str, object]

    Args:
        name: New branch name.
        path: Repository path.
        start: Start revision.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.branch_create",
            {
                "name": name,
                "path": path,
                "start": start,
            },
        ),
    )


def branch_delete(name: str, path: str = ".") -> dict[str, object]:
    """Delete a merged unchecked-out branch.

    Signature:
        automata.git.branch_delete(name: str, path: str = ".") -> dict[str, object]

    Args:
        name: Branch name.
        path: Repository path.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.branch_delete",
            {
                "name": name,
                "path": path,
            },
        ),
    )


def merge(
    branch: str,
    path: str = ".",
    message: str | None = None,
    *,
    no_ff: bool = False,
) -> dict[str, object]:
    """Merge a clean branch.

    Signature:
        automata.git.merge(branch: str, path: str = ".", message: str | None = None, *, no_ff: bool = False) -> dict[str, object]

    Args:
        branch: Branch to merge.
        path: Repository path.
        message: Merge message.
        no_ff: Disable fast-forward.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.git.merge",
            {
                "branch": branch,
                "path": path,
                "message": message,
                "no_ff": no_ff,
            },
        ),
    )


def worktree_create(
    name: str,
    path: str = ".",
    base: str = "HEAD",
    branch: str | None = None,
    *,
    detach: bool = False,
) -> dict[str, object]:
    """Create a managed linked worktree.

    Signature:
        automata.git.worktree_create(name: str, path: str = ".", base: str = "HEAD", branch: str | None = None, *, detach: bool = False) -> dict[str, object]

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
    name: str,
    path: str = ".",
    *,
    delete_branch: bool = False,
) -> dict[str, object]:
    """Remove a clean managed worktree.

    Signature:
        automata.git.worktree_remove(name: str, path: str = ".", *, delete_branch: bool = False) -> dict[str, object]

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
