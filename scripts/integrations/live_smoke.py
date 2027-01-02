# SPDX-License-Identifier: MIT OR Apache-2.0
"""Opt-in read-only live smoke against a real forge repository.

Set REPLEN_LIVE_SMOKE_REPO (owner/repo) and REPLEN_LIVE_SMOKE_TOKEN only on
a trusted runner. Without them this exits 0 after printing a skip line and makes
no network request. The token is never printed or placed in argv.
"""

from __future__ import annotations

import os
import sys
import urllib.parse
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from forge import ApiClient, ApiError, Auth, redact_text


def main() -> int:
    provider = os.environ.get("REPLEN_LIVE_SMOKE_PROVIDER", "github").strip()
    repo = os.environ.get("REPLEN_LIVE_SMOKE_REPO", "").strip()
    token = os.environ.get("REPLEN_LIVE_SMOKE_TOKEN", "").strip()
    if not repo or not token:
        print("live smoke skipped: REPLEN_LIVE_SMOKE_REPO/TOKEN not set")
        return 0
    if provider not in ("github", "gitlab"):
        print("live smoke: provider must be github or gitlab", file=sys.stderr)
        return 2
    api_base = os.environ.get("REPLEN_LIVE_SMOKE_API_BASE", "").strip()
    if not api_base:
        api_base = (
            "https://api.github.com"
            if provider == "github"
            else "https://gitlab.com/api/v4"
        )
    auth = Auth(provider, token, "bearer" if provider == "github" else "private")
    client = ApiClient(api_base, auth, secrets=(token,))
    try:
        if provider == "github":
            repo_data = client.request_json("GET", f"/repos/{repo}", expected=(200,))
            pulls = client.paginate(
                f"/repos/{repo}/pulls",
                query={"state": "open", "per_page": 1},
                max_pages=1,
            )
            summary = {
                "provider": provider,
                "repository": repo_data.get("full_name")
                if isinstance(repo_data, dict)
                else repo,
                "default_branch": repo_data.get("default_branch")
                if isinstance(repo_data, dict)
                else None,
                "open_pulls_sample": len(pulls),
            }
        else:
            encoded = urllib.parse.quote(repo, safe="")
            project = client.request_json(
                "GET", f"/projects/{encoded}", expected=(200,)
            )
            mrs = client.paginate(
                f"/projects/{encoded}/merge_requests",
                query={"state": "opened", "per_page": 1},
                max_pages=1,
            )
            summary = {
                "provider": provider,
                "repository": project.get("path_with_namespace")
                if isinstance(project, dict)
                else repo,
                "default_branch": project.get("default_branch")
                if isinstance(project, dict)
                else None,
                "open_merge_requests_sample": len(mrs),
            }
    except ApiError as error:
        print(
            f"live smoke failed: {redact_text(error.message, (token,))}",
            file=sys.stderr,
        )
        return 2
    print(redact_text(str(summary), (token,)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
