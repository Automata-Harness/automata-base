#!/usr/bin/env python3
"""The merge preflight's guards, proved against a stand-in cargo.

The preflight runs `cargo fmt --all --check` and `cargo clippy --workspace
--all-targets --locked -- -D warnings` on the merged tree before the gate. Its
guards are both commands, the fix-item skeleton a failure writes, and the
ordering that keeps the gate from starting over a red tree. Each case here reds
when its guard is removed:

  * a formatting failure is caught and names its crate;
  * a clippy warning in a crate the diff did not touch is caught, because the
    preflight is workspace-wide;
  * `merge` refuses with `BOARD_PREFLIGHT_RED` and never starts the gate;
  * a clean preflight passes through and the landing closes.

The first two drive `scripts/gates/preflight.py` directly over a scratch tree
and a cargo stand-in, so the fixture needs no workspace and no compile. The
merge cases use `dispatch_test`'s board fixture - the real repository, the real
lane, the real `dispatch.py` - because the ordering claim is about `cmd_merge`
and not about a helper beside it.

No network, no model, no sleep.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed, 2
could not run (git missing, or a fixture root that cannot be created).
"""

from __future__ import annotations

import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable

HERE = Path(__file__).resolve().parent
PREFLIGHT = HERE / "preflight.py"
sys.path.insert(0, str(HERE.parent / "coord"))
# The board's own suite is the fixture: it builds the throwaway repository, the
# lane, the coordinator worktree and the reviewer, and drives the real
# `dispatch.py`. Importing it registers its cases but runs none of them.
import dispatch_test  # noqa: E402

CASES: list[tuple[str, Callable[[], None]]] = []
VERBOSE = False


def case(name: str) -> Callable[[Callable[[], None]], Callable[[], None]]:
    """Register one named case, so `--only` can select it."""

    def register(function: Callable[[], None]) -> Callable[[], None]:
        CASES.append((name, function))
        return function

    return register


class CannotRunError(Exception):
    """A prerequisite the suite cannot supply, which is the gate's exit 2."""


def scratch_root() -> Path:
    """Where fixtures live: `REPLEN_TEST_TMPDIR` when set, `/tmp/opencode` otherwise."""
    configured = os.environ.get("REPLEN_TEST_TMPDIR") or ""
    if configured:
        base = Path(configured)
        if not base.is_dir():
            message = (
                f"REPLEN_TEST_TMPDIR names {base}, which is not an existing directory"
            )
            raise CannotRunError(message)
    else:
        base = Path("/tmp/opencode")
    root = base / "replen-preflight-test"
    try:
        root.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        message = f"the fixture root {root} could not be created: {error}"
        raise CannotRunError(message) from error
    return root


def make_root(prefix: str) -> Path:
    """Make one scratch directory for a direct preflight case."""
    return Path(tempfile.mkdtemp(prefix=prefix, dir=scratch_root()))


def remove_root(root: Path) -> None:
    """Remove a scratch tree, and raise if it survives: a leak is never silent."""
    try:
        shutil.rmtree(root)
    except OSError as error:
        message = f"the fixture at {root} survived removal: {error}"
        raise AssertionError(message) from error
    if root.exists():
        message = f"the fixture at {root} still exists after rmtree"
        raise AssertionError(message)


def install_cargo_shim(
    root: Path,
    *,
    fmt_status: int = 0,
    clippy_status: int = 0,
    fmt_diagnostic: str = "",
    clippy_diagnostic: str = "",
) -> Path:
    """Install a cargo stand-in and return the directory to put first on PATH."""
    bin_dir = root / "shim-bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    cargo = bin_dir / "cargo"
    cargo.write_text(
        "#!/bin/sh\n"
        'case "$1" in\n'
        f"fmt) printf '%s' {shlex.quote(fmt_diagnostic)}; exit {fmt_status} ;;\n"
        f"clippy) printf '%s' {shlex.quote(clippy_diagnostic)}; exit {clippy_status} ;;\n"
        "*) exit 0 ;;\n"
        "esac\n",
        encoding="utf-8",
    )
    cargo.chmod(0o755)
    return bin_dir


def run_preflight(root: Path, bin_dir: Path) -> subprocess.CompletedProcess[str]:
    """Run the real preflight over `root` with `bin_dir` first on PATH."""
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    return subprocess.run(
        [sys.executable, str(PREFLIGHT), "--root", str(root)],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=env,
    )


@case("preflight reds on a format difference and writes the fix skeleton")
def format_failure_names_crate() -> None:
    """Prove a formatting failure is caught and its crate is in the skeleton."""
    root = make_root("preflight-format-")
    try:
        (root / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        (root / "crates" / "replen-alpha" / "src").mkdir(parents=True)
        (root / "crates" / "replen-alpha" / "src" / "lib.rs").write_text(
            "// changed\n", encoding="utf-8"
        )
        bin_dir = install_cargo_shim(
            root,
            fmt_status=1,
            fmt_diagnostic="Diff in crates/replen-alpha/src/lib.rs at line 1:\n",
        )
        proc = run_preflight(root, bin_dir)
        assert proc.returncode == 1, proc.stdout + proc.stderr
        assert "crates/replen-alpha/src/lib.rs" in proc.stdout, proc.stdout
        skeleton = root / "target" / "evidence" / "preflight-fix.md"
        assert skeleton.is_file(), f"no skeleton at {skeleton}"
        text = skeleton.read_text(encoding="utf-8")
        assert "cargo fmt --all --check" in text, text
        assert_scope_names_paths(root, text)
        assert (
            "cargo clippy --workspace --all-targets --locked -- -D warnings" in text
        ), text
    finally:
        remove_root(root)


def assert_scope_names_paths(root: Path, skeleton_text: str) -> None:
    """Assert every scope glob names a real path and carries no stray character.

    The first pattern captured the `)` from cargo's `Checking ... (/path)`
    line and wrote `crates/replen-delegates)/**`: a glob that names nothing. A
    test that only checks the keyword would pass over it, so the path itself is
    resolved.
    """
    scope_line = next(
        (line for line in skeleton_text.splitlines() if line.startswith("scope: ")),
        "",
    )
    assert scope_line, skeleton_text
    scope = json.loads(scope_line[len("scope: ") :])
    assert scope, skeleton_text
    for glob in scope:
        assert ")" not in glob and "," not in glob, glob
        path = root / glob.removesuffix("/**")
        assert path.is_dir(), f"scope glob {glob} names no path under {root}"


@case("preflight reds on a clippy warning the diff did not touch")
def clippy_failure_names_crate() -> None:
    """Prove the workspace-wide preflight finds an untouched crate's warning."""
    root = make_root("preflight-clippy-")
    try:
        (root / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        (root / "crates" / "replen-delegates" / "src").mkdir(parents=True)
        (root / "crates" / "replen-delegates" / "src" / "lib.rs").write_text(
            "// untouched\n", encoding="utf-8"
        )
        bin_dir = install_cargo_shim(
            root,
            clippy_status=1,
            clippy_diagnostic=(
                "    Checking replen-delegates v0.1.0 (/checkout/crates/replen-delegates)\n"
                "error: unused variable: `planted`\n"
                " --> crates/replen-delegates/src/lib.rs:4:5\n"
            ),
        )
        proc = run_preflight(root, bin_dir)
        assert proc.returncode == 1, proc.stdout + proc.stderr
        assert "preflight: failing crates: crates/replen-delegates" in proc.stdout, (
            proc.stdout
        )
        skeleton = root / "target" / "evidence" / "preflight-fix.md"
        assert skeleton.is_file(), f"no skeleton at {skeleton}"
        text = skeleton.read_text(encoding="utf-8")
        assert_scope_names_paths(root, text)
    finally:
        remove_root(root)


@case("merge preflights an already-landed tree before closing it")
def merge_preflights_already_landed() -> None:
    """Prove the close path runs the preflight, not only the staged merge."""
    fixture = workspace_fixture()
    try:
        bin_dir = install_cargo_shim(
            fixture.root,
            clippy_status=1,
            clippy_diagnostic=" --> crates/replen-alpha/src/lib.rs:1:1\n",
        )
        fixture.ok("start", "A")
        sha = fixture.commit_in(
            dispatch_test.worktree_rel("A"), "work.txt", "feat: work"
        )
        # Land the lane on replen/dev without the board recording it. `merge` then
        # takes its already-landed path, which must run the same preflight.
        fixture.git(
            "-C",
            dispatch_test.worktree_rel("coord"),
            "merge",
            "--ff-only",
            "replen/dev-A",
        )
        fixture.ok("report", "A", "--commit", sha)
        fixture.ok("review", "A", "--verdict", "pass", "--reviewer", "ses_test")
        coord = fixture.worktree("coord")
        marker = coord / "gate-ran"
        restore = with_path(bin_dir)
        try:
            fixture.refuses(
                "BOARD_PREFLIGHT_RED",
                "merge",
                "A",
                "--gate",
                f"touch {shlex.quote(str(marker))}",
            )
        finally:
            restore()
        assert not marker.exists(), "the gate ran despite a red preflight"
        assert (coord / "target" / "evidence" / "preflight-fix.md").is_file()
        assert "state: in-review" in fixture.read_item("A")
    finally:
        dispatch_test.remove_fixture(fixture, "preflight already landed")


def with_path(bin_dir: Path) -> Callable[[], None]:
    """Prepend `bin_dir` to the host PATH for the duration of a fixture call.

    `dispatch_test.Fixture.dispatch` copies `os.environ` at call time, so
    changing it here reaches the child without editing the fixture's harness.
    """
    original = os.environ.get("PATH", "")
    os.environ["PATH"] = f"{bin_dir}{os.pathsep}{original}"

    def restore() -> None:
        os.environ["PATH"] = original

    return restore


def workspace_fixture() -> dispatch_test.Fixture:
    """Build a lane fixture whose tree carries the gate script and a workspace."""
    fixture = dispatch_test.make_fixture()
    (fixture.root / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
    fixture.git("add", "Cargo.toml")
    fixture.git("commit", "-qm", "chore: a workspace")
    # `merge` runs the preflight from the board's own checkout - the root its
    # `dispatch.py` belongs to, which for this fixture is the fixture root - so
    # the real script goes beside that copy.
    shutil.copy(PREFLIGHT, fixture.root / "scripts" / "gates" / "preflight.py")
    return dispatch_test.lane_fixture(fixture)


@case("merge runs the preflight before the gate and never starts a red one")
def merge_refuses_before_gate() -> None:
    """Prove a red preflight refuses the landing before the gate's first step."""
    fixture = workspace_fixture()
    try:
        bin_dir = install_cargo_shim(
            fixture.root,
            clippy_status=1,
            clippy_diagnostic=" --> crates/replen-alpha/src/lib.rs:1:1\n",
        )
        fixture.ok("start", "A")
        sha = fixture.commit_in(
            dispatch_test.worktree_rel("A"), "work.txt", "feat: work"
        )
        fixture.ok("report", "A", "--commit", sha)
        fixture.ok("review", "A", "--verdict", "pass", "--reviewer", "ses_test")
        coord = fixture.worktree("coord")
        marker = coord / "gate-ran"
        restore = with_path(bin_dir)
        try:
            fixture.refuses(
                "BOARD_PREFLIGHT_RED",
                "merge",
                "A",
                "--gate",
                f"touch {shlex.quote(str(marker))}",
            )
        finally:
            restore()
        assert not marker.exists(), "the gate ran despite a red preflight"
        assert (coord / "target" / "evidence" / "preflight-fix.md").is_file()
        assert "state: in-review" in fixture.read_item("A")
        merge_head = subprocess.run(
            ["git", "rev-parse", "--quiet", "--verify", "MERGE_HEAD"],
            cwd=coord,
            capture_output=True,
            text=True,
            check=False,
            env=dispatch_test.fixture_env(),
        )
        assert merge_head.returncode != 0, "the staged merge was not discarded"
    finally:
        dispatch_test.remove_fixture(fixture, "preflight merge red")


@case("merge runs a green preflight and then the gate")
def merge_runs_green_preflight() -> None:
    """Prove a clean preflight passes through and the landing closes."""
    fixture = workspace_fixture()
    try:
        bin_dir = install_cargo_shim(fixture.root)
        fixture.ok("start", "A")
        sha = fixture.commit_in(
            dispatch_test.worktree_rel("A"), "work.txt", "feat: work"
        )
        fixture.ok("report", "A", "--commit", sha)
        fixture.ok("review", "A", "--verdict", "pass", "--reviewer", "ses_test")
        marker = fixture.worktree("coord") / "gate-ran"
        restore = with_path(bin_dir)
        try:
            proc = fixture.ok(
                "merge",
                "A",
                "--gate",
                f"touch {shlex.quote(str(marker))}",
            )
        finally:
            restore()
        assert "preflight: formatting and clippy are clean" in proc.stdout, proc.stdout
        assert marker.exists(), "the gate did not run after a green preflight"
        assert "state: closed" in fixture.read_item("A")
    finally:
        dispatch_test.remove_fixture(fixture, "preflight merge green")


def main(argv: list[str]) -> int:
    """Run the selected cases and print the count."""
    global VERBOSE
    VERBOSE = "--verbose" in argv or "-v" in argv
    only = None
    if "--only" in argv:
        index = argv.index("--only")
        if index + 1 >= len(argv):
            print("cannot run: --only needs a name", file=sys.stderr)
            return 2
        only = argv[index + 1]
    if shutil.which("git") is None:
        print("cannot run: git is not installed", file=sys.stderr)
        return 2
    selected = [(name, fn) for name, fn in CASES if only is None or only in name]
    if not selected:
        print(f"cannot run: no case matches {only!r}", file=sys.stderr)
        return 2
    failures = 0
    for name, function in selected:
        try:
            function()
        except CannotRunError as error:
            print(f"CANNOT RUN  {name}: {error}", file=sys.stderr)
            return 2
        except AssertionError as error:
            failures += 1
            print(f"FAIL  {name}")
            print(f"      {error}")
        else:
            if VERBOSE:
                print(f"ok    {name}")
    if failures:
        print(f"\n{failures} of {len(selected)} failed ({len(CASES)} registered)")
        return 1
    print(f"\n{len(selected)} tests pass ({len(CASES)} registered)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
