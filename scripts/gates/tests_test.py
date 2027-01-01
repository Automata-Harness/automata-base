#!/usr/bin/env python3
"""The targeted test step's guards, proved on scratch repositories.

`scripts/gates/tests.sh` selects the changed crates and their reverse-dependency
closure, prints what it skipped, and falls back to the workspace when a manifest
or the census generator changes. A selection nobody has watched refuse may be
selecting nothing, so every rule has a case here that reds when it is removed:

  * the changed-crate read names only the crate the diff touched;
  * the closure adds every dependent transitively, and a deliberately broken
    dependent reds the step - the closure is a build, not a guess;
  * the skipped crates are named;
  * `--workspace` still runs the whole workspace on demand;
  * a manifest or `scripts/scaffold.py` change runs the workspace, because the
    dependency graph cannot see the feature flag or generated file it moved;
  * `--staged` reads the merge `scoped.sh` stages, which is the mode the
    landing actually runs.

The fake-cargo cases record the argv the step passes, so the selection is
asserted exactly rather than inferred from cargo's output. The broken-dependent
case runs real cargo over a two-crate workspace: it is the one proof that the
closure reaches a dependent's tests, and it compiles two tiny crates.

No network, no model, no sleep.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed, 2
could not run (a missing tool, or a fixture root that cannot be created).
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable

HERE = Path(__file__).resolve().parent
TESTS = HERE / "tests.sh"
LIB = HERE / "lib.sh"
SCRATCH_NAME = "replen-tests-test"

VERBOSE = False
CASES: list[tuple[str, Callable[[], None]]] = []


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
            error = (
                f"REPLEN_TEST_TMPDIR names {base}, which is not an existing directory"
            )
            raise CannotRunError(error)
    else:
        base = Path("/tmp/opencode")
    root = base / SCRATCH_NAME
    try:
        root.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        message = f"the fixture root {root} could not be created: {error}"
        raise CannotRunError(message) from error
    return root


def make_root(prefix: str) -> Path:
    """Make one fixture directory under the scratch root."""
    return Path(tempfile.mkdtemp(prefix=prefix, dir=scratch_root()))


def remove_root(root: Path) -> None:
    """Remove a fixture, and raise if it survives: a leak is never silent."""
    try:
        shutil.rmtree(root)
    except OSError as error:
        message = f"the fixture at {root} survived removal: {error}"
        raise AssertionError(message) from error
    if root.exists():
        message = f"the fixture at {root} still exists after rmtree"
        raise AssertionError(message)


def git(root: Path, *arguments: str) -> subprocess.CompletedProcess[str]:
    """Run git in a fixture with no host configuration deciding the answer."""
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_CONFIG_SYSTEM"] = os.devnull
    env["GIT_CEILING_DIRECTORIES"] = str(scratch_root())
    return subprocess.run(
        ["git", *arguments],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=env,
    )


def init_repo(root: Path) -> None:
    """Create a git repository with a main branch and one commit."""
    for command in (
        ("init", "-q", "-b", "main"),
        ("config", "user.email", "test@example.invalid"),
        ("config", "user.name", "test"),
        ("config", "maintenance.auto", "false"),
    ):
        proc = git(root, *command)
        if proc.returncode != 0:
            message = f"git {' '.join(command)} failed: {proc.stderr}"
            raise AssertionError(message)


def commit(root: Path, message: str) -> str:
    """Stage everything and commit, and return the new HEAD sha."""
    for command in (("add", "-A"), ("commit", "-qm", message)):
        proc = git(root, *command)
        if proc.returncode != 0:
            message_text = f"git {' '.join(command)} failed: {proc.stderr}"
            raise AssertionError(message_text)
    proc = git(root, "rev-parse", "HEAD")
    return proc.stdout.strip()


def write(path: Path, text: str) -> None:
    """Write one fixture file, creating its parent."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def install_scripts(root: Path) -> None:
    """Copy the step and its helper into the fixture, as the gate does.

    `lib.sh` derives `ROOT` from the script's own path, so the copy governs the
    fixture and the real checkout is never touched.
    """
    gates = root / "scripts" / "gates"
    gates.mkdir(parents=True, exist_ok=True)
    shutil.copy(TESTS, gates / "tests.sh")
    shutil.copy(LIB, gates / "lib.sh")


def metadata_for(edges: dict[str, list[str]]) -> dict[str, object]:
    """Build the `cargo metadata --no-deps` shape for a fake workspace."""
    packages = [
        {
            "id": f"path+file:///fixture/crates/{name}#0.1.0",
            "name": name,
            "manifest_path": f"/fixture/crates/{name}/Cargo.toml",
            "dependencies": [
                {"name": dependency, "kind": None, "rename": None}
                for dependency in dependencies
            ],
        }
        for name, dependencies in edges.items()
    ]
    return {
        "packages": packages,
        "workspace_members": [package["id"] for package in packages],
        "workspace_root": "/fixture",
        "resolve": None,
    }


def install_fake_cargo(root: Path, edges: dict[str, list[str]]) -> tuple[Path, Path]:
    """Install a cargo stand-in that records each invocation.

    `metadata` answers with the fake workspace; every other subcommand exits 0,
    so the case asserts the argv the step built rather than cargo's behaviour.
    """
    bin_dir = root / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    metadata = root / "metadata.json"
    metadata.write_text(json.dumps(metadata_for(edges)), encoding="utf-8")
    record = root / "cargo-record.txt"
    record.write_text("", encoding="utf-8")
    cargo = bin_dir / "cargo"
    write(
        cargo,
        """#!/bin/sh
case "$1" in
    metadata) cat "$FAKE_METADATA"; exit 0 ;;
    test)
        printf 'INVOCATION\\n' >> "$FAKE_RECORD"
        printf '%s\\n' "$@" >> "$FAKE_RECORD"
        exit 0
        ;;
    *) exit 0 ;;
esac
""",
    )
    cargo.chmod(0o755)
    return metadata, record


def run_step(
    root: Path, *arguments: str, extra_env: dict[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    """Run the fixture's copy of the step."""
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_CONFIG_SYSTEM"] = os.devnull
    env["GIT_CEILING_DIRECTORIES"] = str(scratch_root())
    env["PATH"] = f"{root / 'bin'}{os.pathsep}{env.get('PATH', '')}"
    if extra_env is not None:
        env.update(extra_env)
    return subprocess.run(
        ["sh", str(root / "scripts" / "gates" / "tests.sh"), *arguments],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=env,
    )


def invocations(record: Path) -> list[list[str]]:
    """Read the cargo invocations the stand-in recorded."""
    groups: list[list[str]] = []
    current: list[str] | None = None
    for line in record.read_text(encoding="utf-8").splitlines():
        if line == "INVOCATION":
            current = []
            groups.append(current)
        elif current is not None:
            current.append(line)
    return groups


@case("changed-crate names only the crate the diff touched")
def changed_crates_select_the_diff() -> None:
    """Prove a lane that changed gamma selects gamma and no other crate."""
    root = make_root("changed-")
    try:
        write(root / "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        for name in ("alpha", "beta", "gamma", "delta"):
            write(root / "crates" / name / "src" / "lib.rs", f"// {name}\n")
        install_scripts(root)
        init_repo(root)
        base = commit(root, "chore: fixture")
        write(root / "crates" / "gamma" / "src" / "lib.rs", "// gamma changed\n")
        commit(root, "feat: change gamma")
        metadata, record = install_fake_cargo(
            root, {"alpha": [], "beta": ["alpha"], "gamma": ["beta"], "delta": []}
        )
        proc = run_step(
            root,
            "--changed",
            base,
            extra_env={"FAKE_METADATA": str(metadata), "FAKE_RECORD": str(record)},
        )
        assert proc.returncode == 0, proc.stderr
        assert "-p gamma" in " ".join(
            [" ".join(group) for group in invocations(record)]
        )
        recorded = " ".join(" ".join(group) for group in invocations(record))
        for absent in ("-p alpha", "-p beta", "-p delta"):
            assert absent not in recorded, recorded
    finally:
        remove_root(root)


@case("the closure adds every dependent transitively")
def closure_adds_dependents() -> None:
    """Prove changing alpha runs beta and gamma, which depend on it, and not delta."""
    root = make_root("closure-")
    try:
        write(root / "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        for name in ("alpha", "beta", "gamma", "delta"):
            write(root / "crates" / name / "src" / "lib.rs", f"// {name}\n")
        install_scripts(root)
        init_repo(root)
        base = commit(root, "chore: fixture")
        write(root / "crates" / "alpha" / "src" / "lib.rs", "// alpha changed\n")
        commit(root, "feat: change alpha")
        metadata, record = install_fake_cargo(
            root, {"alpha": [], "beta": ["alpha"], "gamma": ["beta"], "delta": []}
        )
        proc = run_step(
            root,
            "--changed",
            base,
            extra_env={"FAKE_METADATA": str(metadata), "FAKE_RECORD": str(record)},
        )
        assert proc.returncode == 0, proc.stderr
        recorded = " ".join(" ".join(group) for group in invocations(record))
        for present in ("-p alpha", "-p beta", "-p gamma"):
            assert present in recorded, recorded
        assert "-p delta" not in recorded, recorded
        assert "tests: closure: alpha beta gamma" in proc.stdout, proc.stdout
    finally:
        remove_root(root)


@case("a deliberately broken dependent reds the step")
def broken_dependent_reds() -> None:
    """Prove a behaviour change in base fails dep's test, so the closure is real."""
    root = make_root("dependent-")
    try:
        write(
            root / "Cargo.toml",
            '[workspace]\nresolver = "3"\nmembers = ["crates/base", "crates/dep"]\n',
        )
        write(
            root / "crates" / "base" / "Cargo.toml",
            '[package]\nname = "base"\nversion = "0.1.0"\nedition = "2024"\n',
        )
        write(
            root / "crates" / "base" / "src" / "lib.rs",
            "pub fn value() -> i32 {\n    1\n}\n",
        )
        write(
            root / "crates" / "dep" / "Cargo.toml",
            '[package]\nname = "dep"\nversion = "0.1.0"\nedition = "2024"\n'
            '\n[dependencies]\nbase = { path = "../base" }\n',
        )
        write(
            root / "crates" / "dep" / "src" / "lib.rs",
            "pub fn doubled() -> i32 {\n    base::value() * 2\n}\n"
            "\n#[cfg(test)]\nmod tests {\n    #[test]\n"
            "    fn the_dependent_sees_the_changed_value() {\n"
            "        assert_eq!(super::doubled(), 2);\n    }\n}\n",
        )
        install_scripts(root)
        init_repo(root)
        env = dict(os.environ)
        env["CARGO_TARGET_DIR"] = str(root / "target")
        lock = subprocess.run(
            ["cargo", "generate-lockfile", "--offline"],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
            env=env,
        )
        if lock.returncode != 0:
            raise CannotRunError(f"cargo generate-lockfile failed: {lock.stderr}")
        base = commit(root, "feat: base value")
        write(
            root / "crates" / "base" / "src" / "lib.rs",
            "pub fn value() -> i32 {\n    2\n}\n",
        )
        commit(root, "feat: change the base value")
        proc = run_step(
            root,
            "--changed",
            base,
            extra_env={"CARGO_TARGET_DIR": str(root / "target")},
        )
        assert proc.returncode != 0, (
            "the targeted step stayed green over a broken dependent:\n"
            f"stdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
        combined = proc.stdout + proc.stderr
        assert "tests: closure: base dep" in combined, combined
        assert "the_dependent_sees_the_changed_value" in combined, combined
    finally:
        remove_root(root)


@case("the skipped crates are named")
def skipped_crates_are_named() -> None:
    """Prove a crate outside the closure is printed by name, not silently dropped."""
    root = make_root("skipped-")
    try:
        write(root / "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        for name in ("alpha", "beta", "delta"):
            write(root / "crates" / name / "src" / "lib.rs", f"// {name}\n")
        install_scripts(root)
        init_repo(root)
        base = commit(root, "chore: fixture")
        write(root / "crates" / "alpha" / "src" / "lib.rs", "// alpha changed\n")
        commit(root, "feat: change alpha")
        metadata, record = install_fake_cargo(
            root, {"alpha": [], "beta": ["alpha"], "delta": []}
        )
        proc = run_step(
            root,
            "--changed",
            base,
            extra_env={"FAKE_METADATA": str(metadata), "FAKE_RECORD": str(record)},
        )
        assert proc.returncode == 0, proc.stderr
        assert "tests: skipped: delta" in proc.stdout, proc.stdout
        assert "(1 crate(s))" in proc.stdout, proc.stdout
    finally:
        remove_root(root)


@case("--workspace runs the whole workspace on demand")
def workspace_mode_runs_everything() -> None:
    """Prove the full suite still exists: the release gate and a nightly run use it."""
    root = make_root("workspace-")
    try:
        write(root / "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        for name in ("alpha", "beta"):
            write(root / "crates" / name / "src" / "lib.rs", f"// {name}\n")
        install_scripts(root)
        init_repo(root)
        commit(root, "chore: fixture")
        metadata, record = install_fake_cargo(root, {"alpha": [], "beta": ["alpha"]})
        proc = run_step(
            root,
            "--workspace",
            extra_env={"FAKE_METADATA": str(metadata), "FAKE_RECORD": str(record)},
        )
        assert proc.returncode == 0, proc.stderr
        assert "tests: workspace mode: every crate" in proc.stdout, proc.stdout
        groups = invocations(record)
        assert len(groups) == 1, groups
        assert groups[0][0] == "test", groups
        assert "--workspace" in groups[0], groups
        assert "-p" not in groups[0], groups
    finally:
        remove_root(root)


@case("a manifest change runs the workspace")
def manifest_change_runs_workspace() -> None:
    """Prove a lock change moves crates the dependency graph cannot see."""
    root = make_root("manifest-")
    try:
        write(root / "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        write(root / "crates" / "alpha" / "src" / "lib.rs", "// alpha\n")
        install_scripts(root)
        init_repo(root)
        base = commit(root, "chore: fixture")
        write(root / "Cargo.lock", "# a lock change moves every crate\n")
        commit(root, "chore: lock")
        metadata, record = install_fake_cargo(root, {"alpha": []})
        proc = run_step(
            root,
            "--changed",
            base,
            extra_env={"FAKE_METADATA": str(metadata), "FAKE_RECORD": str(record)},
        )
        assert proc.returncode == 0, proc.stderr
        assert "tests: Cargo.lock changed" in proc.stdout, proc.stdout
        assert "tests: workspace mode: every crate" in proc.stdout, proc.stdout
        groups = invocations(record)
        assert groups and "--workspace" in groups[-1], groups
    finally:
        remove_root(root)


@case("--staged runs the closure of a staged merge")
def staged_merge_runs_closure() -> None:
    """Prove the landing's own mode selects from the merge in the index.

    `scoped.sh` runs `tests.sh --staged` on the merge `dispatch.py merge` stages
    and before it commits. Deleting that arm left this suite green while the
    landing's test step could not run at all, so the case stages a real
    `git merge --no-commit` and reads what the step selected.
    """
    root = make_root("staged-")
    try:
        write(root / "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        for name in ("alpha", "beta", "gamma", "delta"):
            write(root / "crates" / name / "src" / "lib.rs", f"// {name}\n")
        install_scripts(root)
        init_repo(root)
        commit(root, "chore: fixture")
        checkout = git(root, "checkout", "-q", "-b", "lane")
        assert checkout.returncode == 0, checkout.stderr
        write(root / "crates" / "alpha" / "src" / "lib.rs", "// alpha changed\n")
        commit(root, "feat: change alpha")
        checkout = git(root, "checkout", "-q", "main")
        assert checkout.returncode == 0, checkout.stderr
        staged = git(root, "merge", "--no-ff", "--no-commit", "lane")
        assert staged.returncode == 0, staged.stderr
        metadata, record = install_fake_cargo(
            root, {"alpha": [], "beta": ["alpha"], "gamma": ["beta"], "delta": []}
        )
        proc = run_step(
            root,
            "--staged",
            extra_env={"FAKE_METADATA": str(metadata), "FAKE_RECORD": str(record)},
        )
        assert proc.returncode == 0, proc.stdout + proc.stderr
        assert "tests: closure: alpha beta gamma" in proc.stdout, proc.stdout
        recorded = " ".join(" ".join(group) for group in invocations(record))
        for present in ("-p alpha", "-p beta", "-p gamma"):
            assert present in recorded, recorded
        assert "-p delta" not in recorded, recorded
    finally:
        remove_root(root)


@case("the scoped gate runs the staged test step")
def scoped_gate_runs_staged_step() -> None:
    """Prove scoped.sh wires the landing to tests.sh, not to cargo test.

    The `--staged` arm is the mode the landing runs. This reads the gate that
    calls it: reverting the step to `cargo test $pkgs` would leave the arm
    tested and the landing unguarded, which is the hole the arm case exists for
    and this line closes.
    """
    scoped = (HERE / "scoped.sh").read_text(encoding="utf-8")
    staged = 'run_step "test" fixed_test_env bash scripts/gates/tests.sh --staged'
    ranged = (
        'run_step "test" fixed_test_env bash scripts/gates/tests.sh --changed "$base"'
    )
    assert staged in scoped, "the staged landing does not run tests.sh --staged"
    assert ranged in scoped, "the lane mode does not run tests.sh --changed"
    assert "cargo test $pkgs" not in scoped, "the landing went back to cargo test"


def main(argv: list[str]) -> int:
    """Run the selected cases and print the count."""
    global VERBOSE
    verbose = "--verbose" in argv or "-v" in argv
    VERBOSE = verbose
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
    if shutil.which("cargo") is None:
        print("cannot run: cargo is not installed", file=sys.stderr)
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
