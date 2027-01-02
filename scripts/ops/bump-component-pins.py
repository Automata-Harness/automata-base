#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Deterministically bump umbrella component pins to component dev heads.

Reads versions.toml [components] and updates each pinned component. Targets
come from --target PATH_OR_REPO=SHA overrides or, by default, the component
repository's dev branch HEAD resolved through the local submodule checkout or
git ls-remote. A bump updates versions.toml, .gitmodules branch fields, the
umbrella gitlinks in the index, Cargo.toml git revs and Cargo.lock git sources.

Exit codes: 0 clean/updated/dry-run, 1 invalid target or config, 2 cannot run.
"""

from __future__ import annotations

import argparse
import pathlib
import posixpath
import re
import shutil
import subprocess
import sys
import tomllib
from typing import Any
from urllib.parse import urlsplit, urlunsplit

ROOT = pathlib.Path(__file__).resolve().parents[2]
DEFAULT_BRANCH = "dev"
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
BRANCH_RE = re.compile(r"^[A-Za-z0-9._/-]+$")
INLINE_COMPONENT_RE = re.compile(
    r'^(?P<indent>\s*)(?P<key>"[^"]+"|[A-Za-z0-9_./-]+)\s*=\s*(?P<value>\{.*\})\s*$'
)
GIT_URL_RE = re.compile(r'\bgit\s*=\s*"([^"]+)"')
LOCK_GIT_RE = re.compile(r'source\s*=\s*"git\+([^"#?]+)')


class BumpError(Exception):
    """A deterministic failure with its exit code."""

    def __init__(self, message: str, exit_code: int = 1) -> None:
        super().__init__(message)
        self.message = message
        self.exit_code = exit_code


def run_git(
    cwd: pathlib.Path, arguments: list[str]
) -> subprocess.CompletedProcess[str]:
    """Run one git command without raising on a non-zero exit."""
    return subprocess.run(
        ["git", "-C", str(cwd), *arguments],
        capture_output=True,
        text=True,
        check=False,
    )


def load_components(root: pathlib.Path) -> dict[str, dict[str, Any]]:
    """Read and validate the [components] table from versions.toml."""
    versions = root / "versions.toml"
    if not versions.is_file():
        raise BumpError("versions.toml missing", 2)
    try:
        data = tomllib.loads(versions.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as error:
        raise BumpError(f"versions.toml is not valid TOML: {error}") from error
    components = data.get("components")
    if not isinstance(components, dict) or not components:
        raise BumpError("versions.toml [components] missing or empty")
    for path, entry in components.items():
        if not isinstance(path, str) or not isinstance(entry, dict):
            raise BumpError("versions.toml component entry is not a table")
        commit = entry.get("commit")
        repo = entry.get("repo")
        url = entry.get("url")
        if not isinstance(commit, str) or not SHA_RE.match(commit):
            raise BumpError(f"{path}: versions.toml commit is not a 40-char sha")
        if not isinstance(repo, str) or not repo:
            raise BumpError(f"{path}: versions.toml repo is missing")
        if not isinstance(url, str) or not url:
            raise BumpError(f"{path}: versions.toml url is missing")
    return components


def parse_target_values(values: list[str]) -> dict[str, str]:
    """Parse repeatable --target NAME=SHA arguments."""
    targets: dict[str, str] = {}
    for raw in values:
        if "=" not in raw:
            raise BumpError(f"--target must be NAME=SHA: {raw}")
        name, sha = raw.split("=", 1)
        name = name.strip().strip('"')
        sha = sha.strip().lower()
        if not name or not SHA_RE.match(sha):
            raise BumpError(f"--target must be NAME=40-char-sha: {raw}")
        if name in targets:
            raise BumpError(f"duplicate --target for {name}")
        targets[name] = sha
    return targets


def resolve_overrides(
    components: dict[str, dict[str, Any]], raw: dict[str, str]
) -> dict[str, str]:
    """Map path or repo-name target keys to component paths."""
    by_repo = {
        str(entry["repo"]): path
        for path, entry in components.items()
        if isinstance(entry.get("repo"), str)
    }
    resolved: dict[str, str] = {}
    for key, sha in raw.items():
        path = key if key in components else by_repo.get(key)
        if path is None:
            raise BumpError(f"unknown component: {key}")
        if path in resolved:
            raise BumpError(f"duplicate target for component {path}")
        resolved[path] = sha
    return resolved


def relative_remote_url(base: str, relative: str) -> str:
    """Resolve a Git relative submodule URL against the umbrella origin."""
    if "://" in base:
        parts = urlsplit(base)
        path = posixpath.normpath(posixpath.join(parts.path, relative))
        return urlunsplit((parts.scheme, parts.netloc, path, "", ""))
    if re.match(r"^[^/]+@[^:]+:", base):
        prefix, path = base.split(":", 1)
        joined = posixpath.normpath(posixpath.join(path, relative))
        return f"{prefix}:{joined}"
    return posixpath.normpath(posixpath.join(base, relative))


def resolve_remote_url(root: pathlib.Path, path: str, url: str) -> str:
    """Resolve one component URL, using the umbrella origin for ../ URLs."""
    if not url.startswith(("./", "../")):
        return url
    origin = run_git(root, ["remote", "get-url", "origin"])
    if origin.returncode == 0 and origin.stdout.strip():
        return relative_remote_url(origin.stdout.strip(), url)
    sub = root / path
    if (sub / ".git").exists():
        sub_origin = run_git(sub, ["remote", "get-url", "origin"])
        if sub_origin.returncode == 0 and sub_origin.stdout.strip():
            return relative_remote_url(sub_origin.stdout.strip(), url)
    raise BumpError(f"{path}: cannot resolve relative url {url}", 2)


def parse_ls_remote(output: str, branch: str) -> str | None:
    """Return the sha for refs/heads/<branch> from git ls-remote output."""
    wanted = f"refs/heads/{branch}"
    for line in output.splitlines():
        fields = line.split()
        if len(fields) == 2 and fields[1] == wanted and SHA_RE.match(fields[0]):
            return fields[0]
    return None


def resolve_dev_head(
    root: pathlib.Path,
    path: str,
    entry: dict[str, Any],
    branch: str,
) -> str:
    """Resolve a component branch HEAD via its submodule or git ls-remote."""
    sub = root / path
    if (sub / ".git").exists():
        remote = run_git(sub, ["ls-remote", "origin", f"refs/heads/{branch}"])
        if remote.returncode == 0:
            sha = parse_ls_remote(remote.stdout, branch)
            if sha is not None:
                return sha
        for ref in (
            f"refs/heads/{branch}^{{commit}}",
            f"refs/remotes/origin/{branch}^{{commit}}",
        ):
            local = run_git(sub, ["rev-parse", "--verify", ref])
            if local.returncode == 0:
                sha = local.stdout.strip()
                if SHA_RE.match(sha):
                    return sha
    url = str(entry["url"])
    remote_url = resolve_remote_url(root, path, url)
    result = run_git(root, ["ls-remote", remote_url, f"refs/heads/{branch}"])
    if result.returncode != 0:
        detail = result.stderr.strip() or "git ls-remote failed"
        raise BumpError(f"{path}: {detail}", 2)
    sha = parse_ls_remote(result.stdout, branch)
    if sha is None:
        raise BumpError(f"{path}: branch {branch} missing at {remote_url}", 2)
    return sha


def update_versions_text(text: str, updates: dict[str, tuple[str, str]]) -> str:
    """Rewrite commit and branch fields in versions.toml inline entries."""
    lines = text.splitlines(keepends=True)
    output: list[str] = []
    seen: set[str] = set()
    for line in lines:
        body = line.rstrip("\r\n")
        ending = line[len(body) :]
        match = INLINE_COMPONENT_RE.match(body)
        if match is None:
            output.append(line)
            continue
        key = match.group("key").strip('"')
        if key not in updates:
            output.append(line)
            continue
        value = match.group("value")
        sha, branch = updates[key]
        value, count = re.subn(
            r'(\bcommit\s*=\s*")[0-9a-fA-F]{40}(")',
            rf"\g<1>{sha}\g<2>",
            value,
            count=1,
        )
        if count != 1:
            raise BumpError(f"versions.toml {key}: missing commit field")
        if re.search(r'\bbranch\s*=\s*"[^"]*"', value):
            value = re.sub(
                r'(\bbranch\s*=\s*")[^"]*(")',
                rf"\g<1>{branch}\g<2>",
                value,
                count=1,
            )
        else:
            value = value[:-1].rstrip() + f', branch = "{branch}"' + value[-1]
        start = match.start("value")
        end = match.end("value")
        output.append(body[:start] + value + body[end:] + ending)
        seen.add(key)
    missing = sorted(set(updates) - seen)
    if missing:
        raise BumpError("versions.toml missing component(s): " + ", ".join(missing))
    result = "".join(output)
    try:
        data = tomllib.loads(result)
    except tomllib.TOMLDecodeError as error:
        raise BumpError(f"versions.toml rewrite invalid: {error}") from error
    entries = data.get("components", {})
    for key, (sha, branch) in updates.items():
        entry = entries.get(key, {})
        if entry.get("commit") != sha or entry.get("branch") != branch:
            raise BumpError(f"versions.toml rewrite failed for {key}")
    return result


def update_gitmodules_text(text: str, branches: dict[str, str]) -> str:
    """Rewrite branch fields in .gitmodules sections keyed by path."""
    lines = text.splitlines(keepends=True)
    output: list[str] = []
    index = 0
    while index < len(lines):
        if not lines[index].lstrip().startswith("["):
            output.append(lines[index])
            index += 1
            continue
        block: list[str] = [lines[index]]
        index += 1
        while index < len(lines) and not lines[index].lstrip().startswith("["):
            block.append(lines[index])
            index += 1
        path: str | None = None
        for line in block:
            match = re.match(r"^\s*path\s*=\s*(.+?)\s*$", line.rstrip("\r\n"))
            if match:
                path = match.group(1).strip().strip('"')
                break
        if path is None or path not in branches:
            output.extend(block)
            continue
        branch = branches[path]
        replaced = False
        for position, line in enumerate(block):
            body = line.rstrip("\r\n")
            ending = line[len(body) :]
            branch_match = re.match(r"^(\s*branch\s*=\s*).*$", body)
            if branch_match:
                block[position] = f"{branch_match.group(1)}{branch}{ending}"
                replaced = True
                break
        if not replaced:
            for position, line in enumerate(block):
                if re.match(r"^\s*path\s*=", line):
                    indent = line[: len(line) - len(line.lstrip())] or "\t"
                    if not block[position].endswith(("\n", "\r\n")):
                        block[position] += "\n"
                    block.insert(position + 1, f"{indent}branch = {branch}\n")
                    break
        output.extend(block)
    return "".join(output)


def repo_from_git_url(url: str) -> str:
    """Extract the repository name from a Git dependency URL."""
    path = url.split("?", 1)[0].rstrip("/")
    name = path.rsplit("/", 1)[-1].rsplit(":", 1)[-1]
    return name.removesuffix(".git")


def update_manifest_text(
    text: str, changes: dict[str, tuple[str, str]]
) -> tuple[str, bool]:
    """Rewrite rev fields for internal git dependencies in one Cargo.toml."""
    output: list[str] = []
    changed = False
    for line in text.splitlines(keepends=True):
        body = line.rstrip("\r\n")
        ending = line[len(body) :]
        match = GIT_URL_RE.search(body)
        new_body = body
        if match is not None:
            repo = repo_from_git_url(match.group(1))
            if repo in changes:
                old, new = changes[repo]
                new_body, count = re.subn(
                    r'(\brev\s*=\s*")' + re.escape(old) + r'(")',
                    rf"\g<1>{new}\g<2>",
                    new_body,
                )
                if count:
                    changed = True
        output.append(new_body + ending)
    return "".join(output), changed


def update_lock_text(
    text: str, changes: dict[str, tuple[str, str]]
) -> tuple[str, bool]:
    """Rewrite git source rev and fragment in Cargo.lock textually."""
    output: list[str] = []
    changed = False
    for line in text.splitlines(keepends=True):
        body = line.rstrip("\r\n")
        ending = line[len(body) :]
        match = LOCK_GIT_RE.search(body)
        new_body = body
        if match is not None:
            repo = repo_from_git_url(match.group(1))
            if repo in changes:
                old, new = changes[repo]
                if old in new_body:
                    new_body = new_body.replace(f"rev={old}", f"rev={new}")
                    new_body = new_body.replace(f"#{old}", f"#{new}")
                    if new_body != body:
                        changed = True
        output.append(new_body + ending)
    return "".join(output), changed


def update_cargo_pins(root: pathlib.Path, changes: dict[str, tuple[str, str]]) -> bool:
    """Update umbrella Cargo.toml revs and Cargo.lock git sources."""
    if not changes:
        return False
    changed = False
    manifests: list[pathlib.Path] = []
    if (root / "Cargo.toml").is_file():
        manifests.append(root / "Cargo.toml")
    manifests.extend(sorted(root.glob("crates/*/Cargo.toml")))
    for manifest in manifests:
        original = manifest.read_text(encoding="utf-8")
        updated, manifest_changed = update_manifest_text(original, changes)
        if manifest_changed:
            manifest.write_text(updated, encoding="utf-8")
            changed = True
    lock = root / "Cargo.lock"
    if lock.is_file():
        original = lock.read_text(encoding="utf-8")
        updated, lock_changed = update_lock_text(original, changes)
        if lock_changed:
            lock.write_text(updated, encoding="utf-8")
            changed = True
    return changed


def update_gitlink(root: pathlib.Path, path: str, sha: str) -> None:
    """Point one component gitlink in the umbrella index at sha."""
    result = run_git(
        root, ["update-index", "--add", "--cacheinfo", f"160000,{sha},{path}"]
    )
    if result.returncode != 0:
        detail = result.stderr.strip() or "git update-index failed"
        raise BumpError(f"{path}: {detail}", 2)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    """Parse command-line arguments."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=pathlib.Path,
        default=ROOT,
        help="umbrella repository root (default: this checkout)",
    )
    parser.add_argument(
        "--target",
        action="append",
        default=[],
        metavar="NAME=SHA",
        help="override target sha by component path or repo name; repeatable",
    )
    parser.add_argument(
        "--branch",
        default=DEFAULT_BRANCH,
        help=f"component integration branch (default: {DEFAULT_BRANCH})",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="resolve and print targets without changing files or the index",
    )
    parser.add_argument(
        "--update-worktree",
        action="store_true",
        help="also initialize/check out each bumped submodule worktree",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    """Bump pins, print the plan, or fail with the documented exit code."""
    args = parse_args(argv)
    root = args.root.resolve()
    if shutil.which("git") is None:
        print("bump-component-pins: git missing", file=sys.stderr)
        return 2
    try:
        branch = args.branch.strip()
        if not BRANCH_RE.match(branch):
            raise BumpError(f"invalid branch name: {branch}")
        components = load_components(root)
        raw_targets = parse_target_values(args.target)
        overrides = resolve_overrides(components, raw_targets)
        updates: dict[str, tuple[str, str]] = {}
        changes: dict[str, tuple[str, str]] = {}
        for path, entry in components.items():
            old = str(entry["commit"])
            new = overrides.get(path)
            if new is None:
                new = resolve_dev_head(root, path, entry, branch)
            updates[path] = (new, branch)
            if new != old:
                changes[str(entry["repo"])] = (old, new)
        if args.dry_run:
            for path, (new, target_branch) in updates.items():
                old = str(components[path]["commit"])
                status = "unchanged" if new == old else f"{old} -> {new}"
                print(
                    f"bump-component-pins: dry-run {path} {status} "
                    f"(branch {target_branch})"
                )
            return 0
        versions_path = root / "versions.toml"
        original_versions = versions_path.read_text(encoding="utf-8")
        new_versions = update_versions_text(original_versions, updates)
        if new_versions != original_versions:
            versions_path.write_text(new_versions, encoding="utf-8")
        gitmodules_path = root / ".gitmodules"
        if gitmodules_path.is_file():
            original_modules = gitmodules_path.read_text(encoding="utf-8")
            new_modules = update_gitmodules_text(
                original_modules,
                {path: value[1] for path, value in updates.items()},
            )
            if new_modules != original_modules:
                gitmodules_path.write_text(new_modules, encoding="utf-8")
        update_cargo_pins(root, changes)
        for path, (new, _branch) in updates.items():
            if new != components[path]["commit"]:
                update_gitlink(root, path, new)
        if args.update_worktree:
            for path, (new, _branch) in updates.items():
                if new == components[path]["commit"]:
                    continue
                result = run_git(root, ["submodule", "update", "--init", "--", path])
                if result.returncode != 0:
                    detail = result.stderr.strip() or "git submodule update failed"
                    raise BumpError(f"{path}: {detail}", 2)
        for path, (new, target_branch) in updates.items():
            old = str(components[path]["commit"])
            status = "unchanged" if new == old else f"{old} -> {new}"
            print(f"bump-component-pins: {path} {status} (branch {target_branch})")
        return 0
    except BumpError as error:
        print(f"bump-component-pins: {error.message}", file=sys.stderr)
        return error.exit_code


if __name__ == "__main__":
    sys.exit(main())
