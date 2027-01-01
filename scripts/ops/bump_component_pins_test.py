#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Behavioural self-test for bump-component-pins using local git fixtures."""

from __future__ import annotations

import os
import pathlib
import subprocess
import sys
import tempfile
import tomllib

SCRIPT = pathlib.Path(__file__).resolve().parent / "bump-component-pins.py"
OLD = "1111111111111111111111111111111111111111"
NEW = "2222222222222222222222222222222222222222"
OLD_DEFAULT = "3333333333333333333333333333333333333333"
BASE = pathlib.Path("/tmp/opencode")


def git_env(tmp: pathlib.Path) -> dict[str, str]:
    """Return an isolated git environment for fixture commands."""
    empty = tmp / "gitconfig-empty"
    empty.touch(exist_ok=True)
    env = dict(os.environ)
    env["GIT_CONFIG_GLOBAL"] = str(empty)
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CEILING_DIRECTORIES"] = str(tmp)
    env["GIT_TERMINAL_PROMPT"] = "0"
    return env


def git(root: pathlib.Path, env: dict[str, str], *args: str) -> str:
    """Run git in a fixture and return stdout, failing loudly on error."""
    result = subprocess.run(
        ["git", "-C", str(root), *args],
        capture_output=True,
        text=True,
        check=False,
        env=env,
    )
    if result.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} failed: {result.stderr}")
    return result.stdout


def init_repo(root: pathlib.Path, env: dict[str, str], branch: str = "dev") -> None:
    """Initialise a fixture repository with identity and no auto maintenance."""
    root.mkdir(parents=True, exist_ok=True)
    git(root, env, "init", "-q", "-b", branch)
    git(root, env, "config", "user.name", "fixture")
    git(root, env, "config", "user.email", "fixture@example.invalid")
    git(root, env, "config", "maintenance.auto", "false")


def make_umbrella(
    tmp: pathlib.Path,
    env: dict[str, str],
    name: str,
    old_sha: str,
    with_origin: bool,
) -> pathlib.Path:
    """Build an umbrella fixture with versions, gitlink, manifests and lock."""
    root = tmp / name
    init_repo(root, env)
    if with_origin:
        remotes = tmp / "remotes"
        remotes.mkdir(exist_ok=True)
        umbrella = remotes / "umbrella.git"
        git(tmp, env, "init", "--bare", "-q", str(umbrella))
        git(root, env, "remote", "add", "origin", str(umbrella))
    versions = root / "versions.toml"
    versions.write_text(
        "# fixture pins\n"
        "[components]\n"
        '"components/base" = { repo = "replen-base", kind = "base", '
        'url = "../replen-base.git", commit = "' + old_sha + '", '
        'branch = "main" }\n',
        encoding="utf-8",
    )
    (root / ".gitmodules").write_text(
        '[submodule "components/base"]\n'
        "\tpath = components/base\n"
        "\turl = ../replen-base.git\n"
        "\tbranch = main\n",
        encoding="utf-8",
    )
    (root / "Cargo.toml").write_text(
        '[workspace]\nresolver = "3"\nmembers = ["crates/*"]\n',
        encoding="utf-8",
    )
    for crate in ("replen-bench", "replen-coord"):
        crate_dir = root / "crates" / crate
        crate_dir.mkdir(parents=True)
        (crate_dir / "Cargo.toml").write_text(
            "[package]\n"
            f'name = "{crate}"\n'
            'version = "0.1.0"\n'
            "[dependencies]\n"
            "replen-core = { git = "
            '"https://github.com/replen-harness/replen-base.git", '
            f'rev = "{old_sha}" }}\n',
            encoding="utf-8",
        )
    (root / "Cargo.lock").write_text(
        "# fixture lock\n"
        "version = 4\n"
        "[[package]]\n"
        'name = "replen-core"\n'
        'version = "0.1.0"\n'
        'source = "git+https://github.com/replen-harness/replen-base.git'
        f'?rev={old_sha}#{old_sha}"\n',
        encoding="utf-8",
    )
    git(
        root,
        env,
        "add",
        "versions.toml",
        ".gitmodules",
        "Cargo.toml",
        "crates",
        "Cargo.lock",
    )
    git(
        root,
        env,
        "update-index",
        "--add",
        "--cacheinfo",
        f"160000,{old_sha},components/base",
    )
    git(root, env, "commit", "-qm", "chore: fixture")
    return root


def run_script(
    root: pathlib.Path, env: dict[str, str], *args: str
) -> subprocess.CompletedProcess[str]:
    """Run the bump script against a fixture."""
    return subprocess.run(
        [sys.executable, str(SCRIPT), "--root", str(root), *args],
        capture_output=True,
        text=True,
        check=False,
        env=env,
    )


def snapshot(root: pathlib.Path, env: dict[str, str]) -> dict[str, str]:
    """Capture the mutable files and the gitlink index entry."""
    files = {
        name: (root / name).read_text(encoding="utf-8")
        for name in (
            "versions.toml",
            ".gitmodules",
            "Cargo.lock",
            "crates/replen-bench/Cargo.toml",
            "crates/replen-coord/Cargo.toml",
        )
    }
    files["gitlink"] = git(root, env, "ls-files", "-s", "components/base")
    return files


def check_unknown_component(tmp: pathlib.Path, env: dict[str, str]) -> list[str]:
    """Unknown --target names fail with exit 1 and no mutations."""
    root = make_umbrella(tmp, env, "unknown", OLD, with_origin=False)
    before = snapshot(root, env)
    result = run_script(
        root,
        env,
        "--target",
        f"components/nope={NEW}",
        "--dry-run",
    )
    if result.returncode != 1 or "unknown component" not in result.stderr:
        return [
            f"unknown component was not refused: {result.returncode} {result.stderr}"
        ]
    if snapshot(root, env) != before:
        return ["unknown component run mutated the fixture"]
    return []


def check_dry_run_and_bump(tmp: pathlib.Path, env: dict[str, str]) -> list[str]:
    """Dry-run is read-only; a real bump updates every pin surface."""
    problems: list[str] = []
    root = make_umbrella(tmp, env, "override", OLD, with_origin=False)
    before = snapshot(root, env)
    dry = run_script(
        root,
        env,
        "--target",
        f"components/base={NEW}",
        "--dry-run",
    )
    if dry.returncode != 0 or "dry-run" not in dry.stdout or NEW not in dry.stdout:
        problems.append(f"dry-run failed: {dry.returncode} {dry.stdout} {dry.stderr}")
    if snapshot(root, env) != before:
        problems.append("dry-run mutated the fixture")
    result = run_script(root, env, "--target", f"replen-base={NEW}")
    if result.returncode != 0:
        problems.append(f"bump failed: {result.returncode} {result.stderr}")
        return problems
    versions = tomllib.loads((root / "versions.toml").read_text(encoding="utf-8"))
    entry = versions["components"]["components/base"]
    if entry["commit"] != NEW or entry["branch"] != "dev":
        problems.append(f"versions.toml not updated: {entry}")
    modules = (root / ".gitmodules").read_text(encoding="utf-8")
    if "branch = dev" not in modules or "branch = main" in modules:
        problems.append(".gitmodules branch not updated")
    for crate in ("replen-bench", "replen-coord"):
        manifest = (root / "crates" / crate / "Cargo.toml").read_text(encoding="utf-8")
        if f'rev = "{NEW}"' not in manifest or OLD in manifest:
            problems.append(f"{crate} Cargo.toml rev not updated")
    lock = (root / "Cargo.lock").read_text(encoding="utf-8")
    if f"rev={NEW}#{NEW}" not in lock or OLD in lock:
        problems.append("Cargo.lock git source not updated")
    gitlink = git(root, env, "ls-files", "-s", "components/base")
    if not gitlink.startswith(f"160000 {NEW} 0"):
        problems.append(f"gitlink not updated: {gitlink.strip()}")
    return problems


def check_default_dev_resolution(tmp: pathlib.Path, env: dict[str, str]) -> list[str]:
    """The default target is the local component remote dev HEAD."""
    work = tmp / "base-work"
    init_repo(work, env, branch="dev")
    (work / "README.md").write_text("fixture\n", encoding="utf-8")
    git(work, env, "add", "README.md")
    git(work, env, "commit", "-qm", "chore: fixture base")
    target = git(work, env, "rev-parse", "HEAD").strip()
    remotes = tmp / "remotes"
    remotes.mkdir(exist_ok=True)
    bare = remotes / "replen-base.git"
    git(tmp, env, "init", "--bare", "-q", str(bare))
    git(work, env, "push", "-q", str(bare), "dev:dev")
    root = make_umbrella(tmp, env, "default", OLD_DEFAULT, with_origin=True)
    result = run_script(root, env)
    if result.returncode != 0:
        return [f"default resolution failed: {result.returncode} {result.stderr}"]
    versions = tomllib.loads((root / "versions.toml").read_text(encoding="utf-8"))
    entry = versions["components"]["components/base"]
    if entry["commit"] != target or entry["branch"] != "dev":
        return [f"default target not recorded: {entry}"]
    gitlink = git(root, env, "ls-files", "-s", "components/base")
    if not gitlink.startswith(f"160000 {target} 0"):
        return [f"default gitlink not updated: {gitlink.strip()}"]
    return []


def main() -> int:
    """Run all fixture cases."""
    base = BASE if BASE.is_dir() else None
    with tempfile.TemporaryDirectory(prefix="bump-pins-test-", dir=base) as raw:
        tmp = pathlib.Path(raw)
        env = git_env(tmp)
        problems: list[str] = []
        for case in (
            check_unknown_component,
            check_dry_run_and_bump,
            check_default_dev_resolution,
        ):
            case_tmp = tmp / case.__name__
            case_tmp.mkdir()
            problems.extend(case(case_tmp, env))
        if problems:
            for problem in problems:
                print(f"bump-component-pins self-test: {problem}", file=sys.stderr)
            return 1
    print("bump-component-pins self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
