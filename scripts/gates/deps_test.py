#!/usr/bin/env python3
"""Both refusals of `scripts/gates/deps.py`, proved on a scratch repository.

A gate step that is only ever run over a clean tree proves that it can print
`ok`, not that it refuses anything. The rule it exists for is ADR-0010's: the
dependency documentation index is derived and never enters git. This test builds
a throwaway repository for each case, so the tracked-path refusal is exercised
by staging a file the way a person would after `git add -f`, and the ignore
refusal by deleting the line from `.gitignore`.

The control matters as much as the refusals: an empty `git ls-files` for a
directory that is ignored is the clean case, and if the control were red the two
refusal cases would pass for the wrong reason.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed, 2
could not run (git missing, or the gate script missing).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Callable
from pathlib import Path

HERE = Path(__file__).resolve().parent
DEPS = HERE / "deps.py"
SCRATCH_NAME = "replen-deps-test"


class CannotRunError(Exception):
    """The fixture root could not be acquired, which is the gate's exit 2."""


def scratch_root() -> Path:
    """Where fixtures live: `REPLEN_TEST_TMPDIR` when set, `/tmp/opencode` otherwise.

    The same rule `dispatch_test.py` and `skills_test.py` follow, so one
    variable moves every suite and two gates cannot land in one fixed directory.
    A configured root must already exist: the variable names a directory the
    caller vouched for, and a missing one is exit 2 rather than a new tree in a
    place nobody named. The default is created when missing. A root that cannot
    be created tested nothing, so it also says so with exit 2 instead of failing
    a case or falling back.

    Not under `target/` either, though AGENTS.md says scratch lives outside the
    checkout: a fixture inside the checkout is inside a git repository, and a
    case that asserts there is no repository would find the parent's `.git`.
    The default is the fixed `/tmp/opencode`, never the process temporary
    directory, because that honours `TMPDIR` and a lane points `TMPDIR` at its
    checkout to prove a guard.
    """
    configured = os.environ.get("REPLEN_TEST_TMPDIR") or ""
    if configured:
        base = Path(configured)
        if not base.is_dir():
            raise CannotRunError(
                f"REPLEN_TEST_TMPDIR names {base}, which is not an existing directory"
            )
    else:
        base = Path("/tmp/opencode")
    root = base / SCRATCH_NAME
    try:
        root.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        raise CannotRunError(
            f"the fixture root {root} could not be created: {error}"
        ) from error
    return root


def environment(path: str | None = None) -> dict[str, str]:
    scratch = scratch_root()
    # Neither the system nor the operator's global config may decide what a
    # fixture repository contains. `GIT_CONFIG_NOSYSTEM` covers the first; the
    # second is a real file because a global `core.excludesFile` matching
    # `.replen/index` would make the missing-ignore case fail for the wrong reason.
    global_config = scratch / "gitconfig-empty"
    global_config.touch(exist_ok=True)
    env = dict(os.environ)
    env["GIT_CEILING_DIRECTORIES"] = str(scratch)
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(global_config)
    if path is not None:
        env["PATH"] = path
    return env


def git(root: Path, *arguments: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", *arguments],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=environment(),
    )


def make_fixture() -> Path:
    root = Path(tempfile.mkdtemp(prefix="fixture-", dir=scratch_root()))
    init = git(root, "init", "-q", "-b", "main")
    if init.returncode != 0:
        raise AssertionError(f"git init failed: {init.stderr}")
    (root / ".gitignore").write_text("/.replen/index/\n", encoding="utf-8")
    # The checker resolves the workspace name at run time; a fixture with no
    # workspace is a cannot-run, which the absent-workspace case drives.
    (root / ".replen").mkdir()
    return root


def run_deps(root: Path, path: str | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(DEPS)],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=environment(path),
    )


def remove_fixture(root: Path, name: str) -> None:
    """Remove a fixture, and say so if it cannot.

    `ignore_errors=True` is how the coordinator's own harness leaked 2.4 GiB: a
    cleanup nobody hears is the same defect as a test that asserts nothing.
    """
    if not root.exists():
        return

    def retry(
        function: Callable[[str], object], path: str, _error: BaseException
    ) -> None:
        try:
            Path(path).chmod(0o700)
            function(path)
        except OSError as error:
            raise AssertionError(
                f"{name}: could not remove the fixture at {root}: {error}"
            ) from error

    try:
        shutil.rmtree(root, onexc=retry)
    except OSError as error:
        raise AssertionError(
            f"{name}: the fixture at {root} could not be removed: {error}"
        ) from error


Fixture = Callable[[Path], None]
TESTS: list[tuple[str, Fixture]] = []


def test(name: str) -> Callable[[Fixture], Fixture]:
    """Register a case under the sentence that names the property it asserts."""

    def register(function: Fixture) -> Fixture:
        TESTS.append((name, function))
        return function

    return register


@test("the fixture root follows REPLEN_TEST_TMPDIR (control)")
def _(root: Path) -> None:
    """Prove a hardcoded root and the configured one agree on an ordinary host.

    The bug this item fixes was invisible while both were `/tmp/opencode`; the
    check reds the moment the variable points elsewhere and the test ignores it.
    """
    configured = os.environ.get("REPLEN_TEST_TMPDIR")
    if configured is None:
        return
    expected = Path(configured).resolve()
    actual = root.resolve()
    assert actual == expected or expected in actual.parents, (
        f"the fixture {actual} is not under REPLEN_TEST_TMPDIR={expected}"
    )


@test("a clean repository passes (control)")
def _(root: Path) -> None:
    result = run_deps(root)
    assert result.returncode == 0, f"exit {result.returncode}: {result.stderr}"
    assert "is ignored and nothing under it is tracked" in result.stdout, result.stdout


@test("an absent workspace cannot run")
def _(root: Path) -> None:
    """Prove an absent `.replen` leaves no index to judge.

    The checker must not glob an absent directory and report a clean tree: a
    workspace that moved is a question this gate cannot answer, which is exit
    2, not a pass.
    """
    shutil.rmtree(root / ".replen")
    result = run_deps(root)
    assert result.returncode == 2, f"exit {result.returncode}: {result.stdout}"
    assert "no workspace directory" in result.stderr, result.stderr


@test("a tracked index file fails and is named")
def _(root: Path) -> None:
    document = root / ".replen" / "index" / "docs" / "index.json"
    document.parent.mkdir(parents=True)
    document.write_text('{"schema": 1}\n', encoding="utf-8")
    added = git(root, "add", "-f", ".replen/index/docs/index.json")
    assert added.returncode == 0, added.stderr
    result = run_deps(root)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert ".replen/index/docs/index.json" in result.stdout, result.stdout


@test("an untracked index file passes")
def _(root: Path) -> None:
    document = root / ".replen" / "index" / "docs" / "index.json"
    document.parent.mkdir(parents=True)
    document.write_text('{"schema": 1}\n', encoding="utf-8")
    result = run_deps(root)
    assert result.returncode == 0, (
        f"the gate refuses a file it does not track: {result.stdout}"
    )


@test("a missing ignore rule fails even with nothing tracked")
def _(root: Path) -> None:
    (root / ".gitignore").write_text("# the rule was deleted\n", encoding="utf-8")
    result = run_deps(root)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "is not ignored" in result.stderr, result.stderr


@test("a directory that is not a repository cannot run")
def _(_root: Path) -> None:
    bare = Path(tempfile.mkdtemp(prefix="not-a-repo-", dir=scratch_root()))
    try:
        result = run_deps(bare)
        assert result.returncode == 2, f"exit {result.returncode}: {result.stdout}"
        assert "not inside a git repository" in result.stderr, result.stderr
    finally:
        remove_fixture(bare, "a directory that is not a repository cannot run")


@test("a missing git cannot run")
def _(root: Path) -> None:
    result = run_deps(root, path="")
    assert result.returncode == 2, f"exit {result.returncode}: {result.stdout}"
    assert "git is not installed" in result.stderr, result.stderr


def main(argv: list[str]) -> int:
    only = argv[0] if argv else None
    if shutil.which("git") is None:
        print("cannot run: git is not installed", file=sys.stderr)
        return 2
    if not DEPS.exists():
        print(f"cannot run: {DEPS} does not exist", file=sys.stderr)
        return 2
    try:
        scratch_root()
    except CannotRunError as error:
        print(f"cannot run: {error}", file=sys.stderr)
        return 2

    failures = 0
    selected = [
        (name, function) for name, function in TESTS if only is None or only in name
    ]
    if not selected:
        print(f"cannot run: no case matches {only!r}", file=sys.stderr)
        return 2
    for name, function in selected:
        root = make_fixture()
        try:
            function(root)
        except CannotRunError as error:
            print(f"cannot run: {error}", file=sys.stderr)
            return 2
        except AssertionError as error:
            failures += 1
            print(f"FAIL  {name}")
            print(f"      {error}")
        except Exception:
            failures += 1
            print(f"ERROR {name}")
            raise
        else:
            print(f"ok    {name}")
        finally:
            remove_fixture(root, name)

    total = len(selected)
    if failures:
        print(f"\n{failures} of {total} failed")
        return 1
    print(f"\n{total} cases pass")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
