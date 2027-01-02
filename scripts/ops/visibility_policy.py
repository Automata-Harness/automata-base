#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Audit repository visibility against ops/visibility.toml."""

from __future__ import annotations

import argparse
import json
import pathlib
import shutil
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]
POLICY = ROOT / "ops" / "visibility.toml"
ALLOWED = {"private", "public"}


def load_policy(path: pathlib.Path | None = None) -> dict[str, str]:
    """Load the expected visibility map."""
    data = tomllib.loads((path or POLICY).read_text(encoding="utf-8"))
    repositories = data.get("repositories")
    if not isinstance(repositories, dict):
        raise TypeError("ops/visibility.toml: missing [repositories]")
    policy: dict[str, str] = {}
    for name, visibility in repositories.items():
        if not isinstance(name, str) or not isinstance(visibility, str):
            raise TypeError("visibility entries must be strings")
        value = visibility.lower()
        if value not in ALLOWED:
            raise ValueError(f"{name}: visibility must be private or public")
        policy[name] = value
    if not policy:
        raise ValueError("visibility policy is empty")
    return policy


def normalize(repos: list[dict[str, object]]) -> dict[str, str]:
    """Return name -> visibility from the gh repo list shape."""
    result: dict[str, str] = {}
    for repo in repos:
        name = str(repo.get("name", ""))
        visibility = str(repo.get("visibility", "")).lower()
        if not visibility:
            visibility = "private" if repo.get("isPrivate") else "public"
        result[name] = visibility
    return result


def evaluate(policy: dict[str, str], actual: dict[str, str]) -> list[str]:
    """Return visibility problems; empty means the policy holds."""
    problems: list[str] = []
    for name, expected in policy.items():
        if name not in actual:
            problems.append(f"missing repository: {name}")
        elif actual[name] != expected:
            problems.append(f"{name}: expected {expected}, got {actual[name]}")
    for name in sorted(set(actual) - set(policy)):
        problems.append(f"unexpected repository: {name} ({actual[name]})")
    return problems


def gh_repos(org: str) -> dict[str, str]:
    """Read repository visibility from the GitHub CLI."""
    gh = shutil.which("gh")
    if gh is None:
        raise RuntimeError("gh missing")
    result = subprocess.run(
        [
            gh,
            "repo",
            "list",
            org,
            "--limit",
            "200",
            "--json",
            "name,visibility,isPrivate",
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or "gh repo list failed")
    return normalize(json.loads(result.stdout))


def main() -> int:
    """Audit visibility from a JSON fixture or the GitHub CLI."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--fixture", type=pathlib.Path)
    parser.add_argument("--org", default="")
    parser.add_argument("--policy", type=pathlib.Path, default=POLICY)
    args = parser.parse_args()
    try:
        policy = load_policy(args.policy)
        if args.fixture:
            actual = normalize(json.loads(args.fixture.read_text(encoding="utf-8")))
        else:
            if not args.org:
                print("visibility: --org or --fixture required", file=sys.stderr)
                return 2
            actual = gh_repos(args.org)
    except (OSError, ValueError, RuntimeError, json.JSONDecodeError) as error:
        print(f"visibility: {error}", file=sys.stderr)
        return 2
    problems = evaluate(policy, actual)
    if problems:
        for problem in problems:
            print(f"visibility: {problem}", file=sys.stderr)
        return 1
    public = sum(1 for value in policy.values() if value == "public")
    private = len(policy) - public
    print(f"visibility: {public} public, {private} private")
    return 0


if __name__ == "__main__":
    sys.exit(main())
