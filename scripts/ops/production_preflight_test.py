#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-test for read-only production preflight blockers and clean state."""

from __future__ import annotations

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import production_preflight as preflight


def fixture(rulesets_ok: bool, two_factor: bool, workflows_active: bool) -> dict:
    return {
        "org": {
            "two_factor_requirement_enabled": two_factor,
            "members_can_create_public_repositories": True,
        },
        "actions": {
            "enabled_repositories": "all",
            "allowed_actions": "selected",
            "sha_pinning_required": True,
        },
        "workflow": {
            "default_workflow_permissions": "read",
            "can_approve_pull_request_reviews": False,
        },
        "rulesets": (200, "3 rulesets")
        if rulesets_ok
        else (403, "Upgrade to GitHub Team"),
        "repo": {
            "private": False,
            "visibility": "public",
            "security_and_analysis": {"secret_scanning": {"status": "enabled"}},
        },
        "workflows": [
            {
                "name": "CI",
                "state": "active" if workflows_active else "disabled_manually",
            }
        ],
        "secrets": [],
        "environments": [{"name": "release"}],
    }


def main() -> int:
    clean = preflight.evaluate(**fixture(True, True, True))
    if not clean["ok"]:
        print(f"production-preflight self-test: clean failed {clean}", file=sys.stderr)
        return 1
    blocked = preflight.evaluate(**fixture(False, False, False))
    failed = {item["id"] for item in blocked["checks"] if not item["ok"]}
    expected = {
        "org.2fa_required",
        "org.rulesets_available",
        "workflows.enabled",
    }
    if blocked["ok"] or failed != expected:
        print(
            f"production-preflight self-test: blockers mismatch {failed}",
            file=sys.stderr,
        )
        return 1
    retired = fixture(True, True, True)
    retired["secrets"] = [{"name": "REPLEN_SUBMODULE_TOKEN"}]
    retired_report = preflight.evaluate(**retired)
    if retired_report["ok"]:
        print(
            "production-preflight self-test: retired token accepted",
            file=sys.stderr,
        )
        return 1
    rendered = str(blocked).lower()
    if "never reads secret values" not in rendered:
        print("production-preflight self-test: scope missing", file=sys.stderr)
        return 1
    print("production-preflight self-test ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
