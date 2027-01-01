#!/usr/bin/env python3
"""Dependency documentation is derived, and never enters git.

ADR-0010 decision 1 puts the dependency documentation index under the
workspace's `index/`, beside the code graph, and decision 2 says nothing
third-party enters git. The rule was written down before the index existed; a
document is not a checker, so this is the checker.

Two assertions, and each can fail:

1. **No path under the workspace's `index/` is tracked.** `git ls-files` reads
   the index, which is also where a staged addition lives, so a file added
   with `git add -f` is caught before the commit rather than after it. `-f` is
   not hypothetical: `.gitignore` is the only thing in the way, and the one
   command that bypasses it would otherwise be invisible.
2. **The directory is ignored.** An empty `git ls-files` proves nothing about
   tomorrow: delete the index line from `.gitignore` and the next
   `git add -A` tracks the graph and every fetched document. `git check-ignore`
   answers whether the rule still exists, on a path that need not exist.

Exit codes follow the gate convention: 0 clean, 1 a violation, 2 could not run.
A repository this check cannot read is not a clean repository.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

COORD = Path(__file__).resolve().parent.parent / "coord"
if str(COORD) not in sys.path:
    sys.path.insert(0, str(COORD))

from workspace import workspace_dir  # noqa: E402 (the import needs COORD on sys.path)


def git(*arguments: str) -> subprocess.CompletedProcess[str]:
    """Run git, capturing text.

    No shell, no inherited environment surprises beyond the caller's own git
    configuration: the gate runs on the operator's machine and must answer for
    the operator's repository.

    A missing `git` is the gate's "could not run", not a violation: the message
    says so and the return code is 2, like every other prerequisite this gate
    cannot find. Letting `FileNotFoundError` escape would exit 1 and claim the
    repository was dirty when nothing was read.
    """
    try:
        return subprocess.run(
            ["git", *arguments],
            capture_output=True,
            text=True,
            check=False,
        )
    except FileNotFoundError:
        return subprocess.CompletedProcess(
            ["git", *arguments],
            2,
            "",
            "git is not installed",
        )


def main() -> int:
    """Check the derived index; return the gate's exit code."""
    if shutil.which("git") is None:
        print("deps: cannot run: git is not installed", file=sys.stderr)
        return 2
    top = git("rev-parse", "--show-toplevel")
    if top.returncode != 0:
        print(
            "deps: not inside a git repository; this check cannot know what is "
            f"tracked ({top.stderr.strip()})",
            file=sys.stderr,
        )
        return 2
    root = top.stdout.strip()
    if not root:
        print("deps: git reported an empty repository root", file=sys.stderr)
        return 2

    # The workspace name is resolved by `workspace.py`, the one implementation
    # of it. An absent workspace is a cannot-run, not an empty index that
    # reports a clean tree.
    workspace = workspace_dir(Path(root))
    if workspace is None:
        print(
            f"deps: no workspace directory under {root}; the derived index has "
            "no .replen directory to live under",
            file=sys.stderr,
        )
        return 2
    index = (workspace / "index").relative_to(root).as_posix()
    # A path that need not exist: `git check-ignore` matches the pattern, not
    # the file.
    probe = f"{index}/ignore-probe"

    tracked = git("-C", root, "ls-files", "-z", "--", index)
    if tracked.returncode != 0:
        print(
            f"deps: cannot list tracked paths under {index}: {tracked.stderr.strip()}",
            file=sys.stderr,
        )
        return 2
    paths = [path for path in tracked.stdout.split("\0") if path]
    if paths:
        print(
            f"deps: {len(paths)} path(s) under {index}/ are tracked by git; "
            "the dependency documentation index is derived (ADR-0010) and must "
            "never be committed:",
        )
        for path in paths:
            print(f"  {path}")
        print("  fix: git rm --cached <path>, and keep /" + index + "/ in .gitignore")
        return 1

    ignored = git("-C", root, "check-ignore", "-q", "--", probe)
    if ignored.returncode == 0:
        print(f"ok: {index}/ is ignored and nothing under it is tracked")
        return 0
    if ignored.returncode == 1:
        print(
            f"deps: {index}/ is not ignored; the next `git add -A` would commit "
            "derived dependency documentation, which ADR-0010 forbids",
            file=sys.stderr,
        )
        print(f"  fix: add /{index}/ to .gitignore", file=sys.stderr)
        return 1
    print(
        f"deps: git check-ignore failed ({ignored.stderr.strip()}); nothing was "
        f"proven about {index}/",
        file=sys.stderr,
    )
    return 2


if __name__ == "__main__":
    sys.exit(main())
