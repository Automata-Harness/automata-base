#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Validate community/security/support policies and cross-repo consistency."""

from __future__ import annotations

import argparse
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
REPOS = [
    "replen",
    "replen-base",
    "replen-daemon",
    "replen-tui",
    "replen-gui",
    "replen-plugin-sdk",
    "replen-plugin-goal",
    "replen-plugin-todo",
    "replen-plugin-ui-panels",
    "replen-tool-git",
    "replen-tool-knowledge",
    "replen-tool-todo",
    "replen-tool-workspace",
]
CANONICAL_FILES = [
    "SECURITY.md",
    "SUPPORT.md",
    "CONTRIBUTING.md",
    "CODE_OF_CONDUCT.md",
    "MAINTAINERS.md",
    "ROADMAP.md",
    "CHANGELOG.md",
    ".github/PULL_REQUEST_TEMPLATE.md",
    ".github/ISSUE_TEMPLATE/bug.yml",
    ".github/ISSUE_TEMPLATE/feature.yml",
    ".github/ISSUE_TEMPLATE/plugin.yml",
    ".github/ISSUE_TEMPLATE/config.yml",
]
REQUIRED_SNIPPETS = {
    "SECURITY.md": [
        "Reporting a vulnerability",
        "private",
        "Scope and guarantees",
        "Safe harbor",
        "owner approval pending",
    ],
    "SUPPORT.md": [
        "private pre-production",
        "replen support",
        "diagnostics",
        "owner approval pending",
        "Security vulnerability: follow [SECURITY.md](SECURITY.md)",
    ],
    "CONTRIBUTING.md": [
        "Dev bootstrap",
        "architecture map",
        "Gates and checks",
        "Angular commit",
        "Signed-off-by",
        "plugin-authoring",
        "Release process",
        "good first issue",
    ],
    "CODE_OF_CONDUCT.md": [
        "Enforcement and contacts",
        "@flouffy0",
        "private organization",
    ],
    "MAINTAINERS.md": ["Rotation", "Triage", "owner sign-off pending"],
    "ROADMAP.md": ["Themes", "Release cadence and changelog", "owner"],
    "CHANGELOG.md": ["release-plz", "Owner approval"],
    ".github/PULL_REQUEST_TEMPLATE.md": [
        "Angular format",
        "Signed-off-by",
        "remain private",
        "DCO",
    ],
    ".github/ISSUE_TEMPLATE/bug.yml": [
        "diagnostics",
        "replen support",
        "credentials",
        "required: true",
    ],
    ".github/ISSUE_TEMPLATE/feature.yml": [
        "owner-gated",
        "credentials",
        "required: true",
    ],
    ".github/ISSUE_TEMPLATE/plugin.yml": [
        "plugin.toml",
        "capabilities",
        "replen support",
        "credentials",
        "required: true",
    ],
    ".github/ISSUE_TEMPLATE/config.yml": [
        "blank_issues_enabled: false",
        "Security report (private)",
        "private vulnerability reporting",
    ],
}


def check_repo(root: pathlib.Path) -> list[str]:
    """Return problems for one repository's community files and docs."""
    problems: list[str] = []
    for rel in CANONICAL_FILES:
        path = root / rel
        if not path.is_file():
            problems.append(f"{rel}: missing")
            continue
        text = path.read_text(encoding="utf-8")
        for snippet in REQUIRED_SNIPPETS.get(rel, []):
            if snippet not in text:
                problems.append(f"{rel}: missing snippet {snippet!r}")
        if rel.endswith(".yml") and "\t" in text:
            problems.append(f"{rel}: tab character")
    labels = root / ".github/labels.yml"
    if not labels.is_file():
        problems.append(".github/labels.yml: missing")
    else:
        label_text = labels.read_text(encoding="utf-8")
        for label in ("good first issue", "help wanted", "status/needs-triage"):
            if f"- name: {label}" not in label_text:
                problems.append(f".github/labels.yml: missing label {label}")
    for rel in (
        "docs/support/README.md",
        "docs/contributing/README.md",
        "docs/community/triage.md",
    ):
        if root == ROOT and not (root / rel).is_file():
            problems.append(f"{rel}: missing umbrella handbook")
    for rel in ("SECURITY.md", "SUPPORT.md", "CONTRIBUTING.md"):
        path = root / rel
        if (
            path.is_file()
            and "/discussions" in path.read_text(encoding="utf-8").lower()
        ):
            problems.append(f"{rel}: public discussions link present while private")
    return problems


def check_consistency(canonical: pathlib.Path, workspace: pathlib.Path) -> list[str]:
    """Compare canonical files across all sibling repositories."""
    problems: list[str] = []
    for repo in REPOS:
        root = workspace / repo
        if not root.is_dir():
            continue
        for rel in CANONICAL_FILES:
            base = canonical / rel
            target = root / rel
            if not target.is_file():
                problems.append(f"{repo}/{rel}: missing")
            elif base.is_file() and target.read_bytes() != base.read_bytes():
                problems.append(f"{repo}/{rel}: differs from umbrella canonical file")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=ROOT)
    parser.add_argument("--workspace-root", type=pathlib.Path)
    args = parser.parse_args()
    problems = check_repo(args.root)
    if args.workspace_root:
        problems.extend(check_consistency(args.root, args.workspace_root))
    if problems:
        for problem in problems:
            print(f"community: {problem}", file=sys.stderr)
        return 1
    print("community: policy, templates, labels and consistency validated")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
