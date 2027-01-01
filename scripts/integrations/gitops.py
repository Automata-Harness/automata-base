# SPDX-License-Identifier: MIT OR Apache-2.0
"""Isolated git worktree, commit and push operations for CI runs."""

from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from forge import redact_text


class GitError(RuntimeError):
    """A git command refused or could not run."""


def _git(
    args: list[str],
    *,
    cwd: Path,
    env: dict[str, str] | None = None,
    allow_failure: bool = False,
) -> tuple[int, str, str]:
    if shutil.which("git") is None:
        raise GitError("git is not installed")
    try:
        completed = subprocess.run(
            ["git", *args],
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise GitError(f"git {' '.join(args[:2])} could not run: {error}") from error
    if completed.returncode != 0 and not allow_failure:
        raise GitError(
            redact_text(
                f"git {' '.join(args[:2])} failed: {completed.stderr.strip()[:512]}"
            )
        )
    return completed.returncode, completed.stdout.strip(), completed.stderr.strip()


def repo_root(root: Path) -> Path:
    """Resolve the enclosing git worktree root."""
    code, output, error = _git(
        ["rev-parse", "--show-toplevel"],
        cwd=root,
        allow_failure=True,
    )
    if code != 0 or not output:
        raise GitError(f"{root} is not inside a git repository: {error}")
    return Path(output).resolve()


def validate_branch(branch: str) -> str:
    """Refuse branch names outside the safe automation subset."""
    if (
        not branch
        or branch.startswith(("/", "refs/"))
        or branch.endswith("/")
        or ".." in branch
        or any(
            char in branch
            for char in (" ", "\t", "\n", "\\", "~", "^", ":", "?", "*", "[")
        )
    ):
        raise GitError(f"branch {branch!r} is not safe for an automation branch")
    return branch


def _base_ref(root: Path, base: str) -> str:
    code, _out, _err = _git(
        ["rev-parse", "--verify", "--quiet", f"{base}^{{commit}}"],
        cwd=root,
        allow_failure=True,
    )
    if code == 0:
        return base
    return "HEAD"


def branch_exists(root: Path, branch: str) -> bool:
    code, _out, _err = _git(
        ["show-ref", "--verify", "--quiet", f"refs/heads/{branch}"],
        cwd=root,
        allow_failure=True,
    )
    return code == 0


def ensure_worktree(
    root: Path,
    branch: str,
    base: str,
    *,
    worktree_parent: Path | None = None,
) -> tuple[Path, Path]:
    """Create a temporary worktree on branch (reusing the branch if present)."""
    branch = validate_branch(branch)
    base_ref = _base_ref(root, base)
    if worktree_parent is not None:
        worktree_parent.mkdir(parents=True, exist_ok=True)
    parent = Path(tempfile.mkdtemp(prefix="replen-ci-", dir=worktree_parent))
    worktree = parent / "worktree"
    if branch_exists(root, branch):
        _git(["worktree", "add", str(worktree), branch], cwd=root)
    else:
        _git(["worktree", "add", "-b", branch, str(worktree), base_ref], cwd=root)
    return worktree, parent


def cleanup_worktree(root: Path, worktree: Path, parent: Path) -> None:
    """Remove the temporary worktree and its empty parent directory."""
    _git(
        ["worktree", "remove", "--force", str(worktree)],
        cwd=root,
        allow_failure=True,
    )
    _git(["worktree", "prune"], cwd=root, allow_failure=True)
    shutil.rmtree(parent, ignore_errors=True)


def has_changes(worktree: Path) -> bool:
    """Whether the worktree has staged or unstaged changes."""
    _code, output, _error = _git(["status", "--porcelain"], cwd=worktree)
    return bool(output)


def commit_all(
    worktree: Path,
    message: str,
    *,
    name: str = "replen[bot]",
    email: str = "replen[bot]@users.noreply.invalid",
) -> str:
    """Stage and commit every change, answering the new commit sha."""
    if not has_changes(worktree):
        raise GitError("no changes to commit")
    _git(["add", "-A"], cwd=worktree)
    env = dict(os.environ)
    env.update(
        {
            "GIT_AUTHOR_NAME": name,
            "GIT_AUTHOR_EMAIL": email,
            "GIT_COMMITTER_NAME": name,
            "GIT_COMMITTER_EMAIL": email,
        }
    )
    _git(["commit", "-m", message], cwd=worktree, env=env)
    _code, sha, _error = _git(["rev-parse", "HEAD"], cwd=worktree)
    return sha


def push_branch(worktree: Path, branch: str, remote: str = "origin") -> None:
    """Push the automation branch to the configured remote."""
    branch = validate_branch(branch)
    _git(["push", remote, f"HEAD:refs/heads/{branch}"], cwd=worktree)


def diff_name_list(root: Path, base: str, head: str) -> list[str]:
    """List changed files for review context, bounded and best effort."""
    for spec in (f"{base}...{head}", f"{base}..{head}", "HEAD~1..HEAD"):
        code, output, _error = _git(
            ["diff", "--name-only", spec],
            cwd=root,
            allow_failure=True,
        )
        if code == 0 and output:
            return [line for line in output.splitlines() if line][:200]
    return []
