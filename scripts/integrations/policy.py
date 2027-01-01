# SPDX-License-Identifier: MIT OR Apache-2.0
"""Organization policy and budget limits for the CI integration runner."""

from __future__ import annotations

import dataclasses
import fnmatch
import json
from pathlib import Path

ACTIONS = ("issue", "review", "fix-ci", "comment")
POLICY_KEYS = {
    "allowed_repositories",
    "allowed_target_branches",
    "allowed_actions",
    "allowed_comment_associations",
    "trigger_label",
    "require_human_approval",
    "require_draft_pr",
    "max_turns",
    "max_tokens",
    "max_time_ms",
    "max_tool_calls",
    "max_cost_micros",
    "max_findings",
    "branch_prefix",
}


@dataclasses.dataclass(frozen=True)
class Policy:
    """The default-deny-friendly org policy loaded from JSON."""

    allowed_repositories: tuple[str, ...] = ("*",)
    allowed_target_branches: tuple[str, ...] = ("main",)
    allowed_actions: tuple[str, ...] = ACTIONS
    allowed_comment_associations: tuple[str, ...] = (
        "OWNER",
        "MEMBER",
        "COLLABORATOR",
    )
    trigger_label: str = "replen"
    require_human_approval: bool = True
    require_draft_pr: bool = True
    max_turns: int = 8
    max_tokens: int = 200_000
    max_time_ms: int = 300_000
    max_tool_calls: int = 32
    max_cost_micros: int | None = None
    max_findings: int = 20
    branch_prefix: str = "replen/"

    def repository_allowed(self, repository: str) -> bool:
        """Whether the repository matches an allowed glob pattern."""
        return any(
            fnmatch.fnmatchcase(repository, pattern)
            for pattern in self.allowed_repositories
        )

    def target_branch_allowed(self, branch: str) -> bool:
        """Whether the target branch matches the org allowlist."""
        return any(
            fnmatch.fnmatchcase(branch, pattern)
            for pattern in self.allowed_target_branches
        )

    def action_allowed(self, action: str) -> bool:
        """Whether this integration action is enabled."""
        return action in self.allowed_actions

    def comment_author_allowed(self, association: str) -> bool:
        """Whether a comment author association may trigger work."""
        return association.upper() in self.allowed_comment_associations


class PolicyError(ValueError):
    """The org policy document is malformed or unsafe."""


def _string_list(
    value: object, field: str, *, allow_empty: bool = False
) -> tuple[str, ...]:
    if not isinstance(value, list) or any(
        not isinstance(item, str) or not item.strip() for item in value
    ):
        raise PolicyError(f"policy.{field} must be a list of non-empty strings")
    if not value and not allow_empty:
        raise PolicyError(f"policy.{field} must not be empty")
    return tuple(item.strip() for item in value)


def _positive_int(value: object, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        raise PolicyError(f"policy.{field} must be a positive integer")
    return value


def parse_policy(data: object) -> Policy:
    """Validate one policy JSON object without guessing unknown fields."""
    if not isinstance(data, dict):
        raise PolicyError("policy must be a JSON object")
    unknown = set(data) - POLICY_KEYS
    if unknown:
        raise PolicyError(f"policy has unknown fields: {', '.join(sorted(unknown))}")
    values: dict[str, object] = {}
    for field in ("allowed_repositories", "allowed_target_branches", "allowed_actions"):
        if field in data:
            values[field] = _string_list(data[field], field)
    if "allowed_comment_associations" in data:
        values["allowed_comment_associations"] = tuple(
            item.upper()
            for item in _string_list(
                data["allowed_comment_associations"], "allowed_comment_associations"
            )
        )
    for field in ("trigger_label", "branch_prefix"):
        if field in data:
            value = data[field]
            if not isinstance(value, str) or not value.strip():
                raise PolicyError(f"policy.{field} must be a non-empty string")
            if field == "branch_prefix" and (
                ".." in value or value.startswith("/") or "\\" in value
            ):
                raise PolicyError("policy.branch_prefix is not a safe branch prefix")
            values[field] = value.strip()
    for field in ("require_human_approval", "require_draft_pr"):
        if field in data:
            if not isinstance(data[field], bool):
                raise PolicyError(f"policy.{field} must be a boolean")
            values[field] = data[field]
    for field in (
        "max_turns",
        "max_tokens",
        "max_time_ms",
        "max_tool_calls",
        "max_findings",
    ):
        if field in data:
            values[field] = _positive_int(data[field], field)
    if "max_cost_micros" in data:
        value = data["max_cost_micros"]
        if value is not None and (
            isinstance(value, bool) or not isinstance(value, int) or value < 0
        ):
            raise PolicyError(
                "policy.max_cost_micros must be a non-negative integer or null"
            )
        values["max_cost_micros"] = value
    policy = dataclasses.replace(Policy(), **values)
    invalid_actions = [item for item in policy.allowed_actions if item not in ACTIONS]
    if invalid_actions:
        raise PolicyError(
            f"policy.allowed_actions has unknown actions: {', '.join(invalid_actions)}"
        )
    return policy


def load_policy(path: str | None) -> Policy:
    """Load a policy JSON file, or the built-in defaults when no path is set."""
    if not path:
        return Policy()
    source = Path(path)
    try:
        raw = source.read_text(encoding="utf-8")
    except OSError as error:
        raise PolicyError(f"cannot read policy {source}: {error}") from error
    try:
        data = json.loads(raw)
    except json.JSONDecodeError as error:
        raise PolicyError(f"policy {source} is not valid JSON: {error}") from error
    return parse_policy(data)
