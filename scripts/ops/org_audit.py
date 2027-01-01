#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Audit organization repository settings, labels, teams and Actions policy."""

from __future__ import annotations

import argparse
import json
import pathlib
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/ops"))
import visibility_policy  # noqa: E402

POLICY = visibility_policy.load_policy()
REPOS = list(POLICY)
PUBLIC_REPOS = [name for name, visibility in POLICY.items() if visibility == "public"]
TEAM_PERMS = {"owners": "admin", "maintainers": "push", "triage": "pull"}


def settings_problems(
    name: str, repo: dict[str, object], expected_visibility: str
) -> list[str]:
    """Return drift between one repository payload and the target settings."""
    problems: list[str] = []
    expected = {
        "private": expected_visibility == "private",
        "visibility": expected_visibility,
        "default_branch": "dev",
        "has_issues": True,
        "has_wiki": False,
        "has_projects": False,
        "has_discussions": False,
        "allow_squash_merge": True,
        "allow_merge_commit": True,
        "allow_rebase_merge": True,
        "delete_branch_on_merge": True,
        "allow_auto_merge": True,
        "allow_update_branch": True,
        "web_commit_signoff_required": True,
    }
    for field, value in expected.items():
        if field in repo and repo[field] != value:
            problems.append(f"{name}: {field}={repo[field]!r}, expected {value!r}")
    return problems


def action_problems(
    org_permissions: dict[str, object], workflow: dict[str, object]
) -> list[str]:
    """Return drift from the selected-action and read-only token policy."""
    problems: list[str] = []
    if org_permissions.get("enabled_repositories") != "all":
        problems.append("org Actions enabled_repositories must be all")
    if org_permissions.get("allowed_actions") != "selected":
        problems.append("org Actions allowed_actions must be selected")
    if org_permissions.get("sha_pinning_required") is not True:
        problems.append("org Actions must require SHA pinning")
    if workflow.get("default_workflow_permissions") != "read":
        problems.append("default workflow token permissions must be read")
    if workflow.get("can_approve_pull_request_reviews") is not False:
        problems.append("workflow tokens must not approve pull requests")
    return problems


def team_problems(
    team_repos: dict[str, list[dict[str, object]]],
    owner_members: list[str],
    owner: str,
) -> list[str]:
    """Return missing teams, permissions or owner membership."""
    problems: list[str] = []
    if owner not in owner_members:
        problems.append(f"owners team must contain {owner}")
    expected_flag = {"owners": "admin", "maintainers": "push", "triage": "pull"}
    for slug in TEAM_PERMS:
        entries = {str(item.get("name")): item for item in team_repos.get(slug, [])}
        for repo in PUBLIC_REPOS:
            entry = entries.get(repo)
            if entry is None:
                problems.append(f"team {slug} missing access to {repo}")
                continue
            permissions = entry.get("permissions") or {}
            if not isinstance(permissions, dict):
                problems.append(f"team {slug} malformed permissions for {repo}")
                continue
            if expected_flag[slug] not in {"admin", "push", "pull"}:
                problems.append(f"team {slug} has unknown permission policy")
            if slug == "owners" and permissions.get("admin") is not True:
                problems.append(f"owners team lacks admin on {repo}")
            elif slug == "maintainers" and permissions.get("push") is not True:
                problems.append(f"maintainers team lacks push on {repo}")
            elif slug == "triage" and permissions.get("pull") is not True:
                problems.append(f"triage team lacks pull on {repo}")
    return problems


def collaborator_problems(
    repo: str, collaborators: list[dict[str, object]], allowed: set[str]
) -> list[str]:
    """Return direct collaborators holding write access outside the teams."""
    problems: list[str] = []
    for item in collaborators:
        login = str(item.get("login", ""))
        permissions = item.get("permissions") or {}
        if not isinstance(permissions, dict):
            problems.append(f"{repo}: collaborator {login} malformed permissions")
            continue
        if (
            permissions.get("admin")
            or permissions.get("push")
            or permissions.get("maintain")
        ):
            if login not in allowed:
                problems.append(
                    f"{repo}: collaborator {login} has write/admin outside owners/maintainers"
                )
    return problems


def label_problems(repo: str, labels: set[str], expected: set[str]) -> list[str]:
    """Return labels declared in labels.yml but absent remotely."""
    return [f"{repo}: label {name} missing" for name in sorted(expected - labels)]


def expected_labels(root: pathlib.Path = ROOT) -> set[str]:
    """Return label names declared by the repository labels.yml."""
    names: set[str] = set()
    for line in (root / ".github/labels.yml").read_text(encoding="utf-8").splitlines():
        if line.startswith("- name:"):
            raw = line.split(":", 1)[1].strip()
            names.add(raw.strip('"').strip("'"))
    return names


def gh(args: list[str], data: object | None = None) -> object:
    """Run one gh api call and decode JSON, raising a typed error on failure."""
    result = subprocess.run(
        ["gh", "api", *args],
        input=json.dumps(data) if data is not None else None,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip())
    text = result.stdout.strip()
    return json.loads(text) if text else None


def audit(org: str, owner: str) -> list[str]:
    """Fetch live organization state and return all drift findings."""
    problems: list[str] = []
    repos = gh([f"orgs/{org}/repos?per_page=100", "--paginate"])
    if not isinstance(repos, list):
        return [f"organization {org}: repository list is malformed"]
    by_name = {str(item.get("name")): item for item in repos if isinstance(item, dict)}
    actual_visibility = {
        name: str(item.get("visibility", "private")).lower()
        for name, item in by_name.items()
    }
    problems.extend(visibility_policy.evaluate(POLICY, actual_visibility))
    for repo in PUBLIC_REPOS:
        item = by_name.get(repo)
        if item is None:
            problems.append(f"repository missing: {repo}")
        else:
            problems.extend(settings_problems(repo, item, POLICY[repo]))
    expected = expected_labels()
    for repo in PUBLIC_REPOS:
        if repo not in by_name:
            continue
        labels = gh([f"repos/{org}/{repo}/labels?per_page=100", "--paginate"])
        names = (
            {str(item.get("name")) for item in labels if isinstance(item, dict)}
            if isinstance(labels, list)
            else set()
        )
        problems.extend(label_problems(repo, names, expected))
    org_permissions = gh([f"orgs/{org}/actions/permissions"])
    workflow = gh([f"orgs/{org}/actions/permissions/workflow"])
    if isinstance(org_permissions, dict) and isinstance(workflow, dict):
        problems.extend(action_problems(org_permissions, workflow))
    team_repos: dict[str, list[dict[str, object]]] = {}
    for slug in TEAM_PERMS:
        entries = gh([f"orgs/{org}/teams/{slug}/repos?per_page=100", "--paginate"])
        team_repos[slug] = entries if isinstance(entries, list) else []
    owner_members = gh([f"orgs/{org}/teams/owners/members"])
    logins = (
        [str(item.get("login")) for item in owner_members if isinstance(item, dict)]
        if isinstance(owner_members, list)
        else []
    )
    problems.extend(team_problems(team_repos, logins, owner))
    maintainer_members = gh([f"orgs/{org}/teams/maintainers/members"])
    maintainers = (
        [
            str(item.get("login"))
            for item in maintainer_members
            if isinstance(item, dict)
        ]
        if isinstance(maintainer_members, list)
        else []
    )
    allowed = set(logins) | set(maintainers)
    for repo in PUBLIC_REPOS:
        if repo not in by_name:
            continue
        collaborators = gh(
            [f"repos/{org}/{repo}/collaborators?per_page=100", "--paginate"]
        )
        entries = collaborators if isinstance(collaborators, list) else []
        problems.extend(collaborator_problems(repo, entries, allowed))
    return problems


def main() -> int:
    """Run drift audit or test pure findings helpers."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--org", default="")
    parser.add_argument("--owner", default="flouffy0")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        if not settings_problems(
            "demo", {"private": True, "visibility": "private"}, "public"
        ):
            print("org-audit self-test: private repo accepted", file=sys.stderr)
            return 1
        if settings_problems(
            "demo", {"private": False, "visibility": "public"}, "public"
        ):
            print("org-audit self-test: public repo rejected", file=sys.stderr)
            return 1
        if not action_problems(
            {"enabled_repositories": "all", "allowed_actions": "all"}, {}
        ):
            print("org-audit self-test: unselected actions accepted", file=sys.stderr)
            return 1
        if not team_problems({}, [], "flouffy0"):
            print("org-audit self-test: missing owner team accepted", file=sys.stderr)
            return 1
        if not collaborator_problems(
            "demo", [{"login": "stranger", "permissions": {"push": True}}], {"flouffy0"}
        ):
            print("org-audit self-test: outside collaborator accepted", file=sys.stderr)
            return 1
        if collaborator_problems(
            "demo",
            [{"login": "maintainer", "permissions": {"push": True}}],
            {"maintainer"},
        ):
            print("org-audit self-test: team collaborator rejected", file=sys.stderr)
            return 1
        print("org-audit self-test ok")
        return 0
    if not args.org:
        print("org-audit: --org required", file=sys.stderr)
        return 2
    if shutil.which("gh") is None:
        print("org-audit: gh missing", file=sys.stderr)
        return 2
    problems = audit(args.org, args.owner)
    if problems:
        for problem in problems:
            print(f"org-audit: {problem}", file=sys.stderr)
        return 1
    public = sum(1 for value in POLICY.values() if value == "public")
    private = len(POLICY) - public
    print(
        f"org-audit: {len(REPOS)} repositories ({public} public, {private} private), "
        "settings, labels, teams and Actions policy clean"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
