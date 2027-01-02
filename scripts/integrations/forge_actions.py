# SPDX-License-Identifier: MIT OR Apache-2.0
"""GitHub and GitLab forge operations used by the CI integration runner.

Every mutation uses a stable idempotency marker supplied by the runner, so a
replayed webhook finds the same PR or existing comments and does not spam.
Pushes always target an automation branch, never a protected target branch.
"""

from __future__ import annotations

import re
import urllib.parse
from typing import Any

from forge import ApiClient, ApiError, Auth, redact_text

REPO_PART = re.compile(r"^[A-Za-z0-9_.-]+$")


def _check_repository(repository: str) -> str:
    parts = repository.strip().split("/")
    if len(parts) < 2 or any(
        not REPO_PART.match(part) or part in (".", "..") for part in parts
    ):
        raise ValueError(f"repository {repository!r} is not <owner>/<repo>")
    return repository.strip()


def normalize_pr(provider: str, raw: dict[str, Any]) -> dict[str, Any]:
    """Normalize a GitHub pull or GitLab merge request to one shape."""
    if provider == "github":
        return {
            "id": int(raw.get("number", 0)),
            "url": str(raw.get("html_url", "")),
            "body": str(raw.get("body") or ""),
            "draft": bool(raw.get("draft", False)),
            "raw": raw,
        }
    title = str(raw.get("title", ""))
    return {
        "id": int(raw.get("iid", 0)),
        "url": str(raw.get("web_url", "")),
        "body": str(raw.get("description") or ""),
        "draft": title.lower().startswith("draft:"),
        "raw": raw,
    }


class ForgeClient:
    """Provider-specific GitHub/GitLab API operations."""

    def __init__(
        self,
        provider: str,
        api_base: str,
        auth: Auth,
        repository: str,
        *,
        secrets: tuple[str, ...] = (),
        sleep: Any = None,
        max_retries: int = 3,
        max_wait: float = 30.0,
    ) -> None:
        if provider not in ("github", "gitlab"):
            raise ValueError(f"unknown forge provider {provider!r}")
        self.provider = provider
        self.repository = _check_repository(repository)
        self.owner = self.repository.split("/", 1)[0]
        self.secrets = secrets
        kwargs: dict[str, Any] = {
            "secrets": secrets,
            "max_retries": max_retries,
            "max_wait": max_wait,
        }
        if sleep is not None:
            kwargs["sleep"] = sleep
        self.client = ApiClient(api_base, auth, **kwargs)
        self.api = self.client

    def _repo_path(self) -> str:
        if self.provider == "github":
            return "/repos/" + "/".join(
                urllib.parse.quote(part, safe="") for part in self.repository.split("/")
            )
        return "/projects/" + urllib.parse.quote(self.repository, safe="")

    def _validate_branch(self, branch: str) -> str:
        if (
            not branch
            or branch.startswith("/")
            or branch.endswith("/")
            or ".." in branch
            or any(
                char in branch for char in (" ", "\t", "\n", "\\", "~", "^", ":", "?")
            )
        ):
            raise ValueError(f"branch {branch!r} is not a safe branch name")
        return branch

    def find_open_pr(self, branch: str, base_branch: str) -> dict[str, Any] | None:
        """Find an open PR/MR for head branch and target branch."""
        branch = self._validate_branch(branch)
        base_branch = self._validate_branch(base_branch)
        base = self._repo_path()
        if self.provider == "github":
            items = self.client.paginate(
                f"{base}/pulls",
                query={
                    "state": "open",
                    "head": f"{self.owner}:{branch}",
                    "base": base_branch,
                },
                max_pages=2,
            )
            matches = [
                item
                for item in items
                if isinstance(item, dict) and item.get("state", "open") == "open"
            ]
            return normalize_pr("github", matches[0]) if matches else None
        items = self.client.paginate(
            f"{base}/merge_requests",
            query={
                "state": "opened",
                "source_branch": branch,
                "target_branch": base_branch,
            },
            max_pages=2,
        )
        matches = [item for item in items if isinstance(item, dict)]
        return normalize_pr("gitlab", matches[0]) if matches else None

    def create_or_update_pr(
        self,
        branch: str,
        base_branch: str,
        title: str,
        body: str,
        *,
        draft: bool = True,
    ) -> dict[str, Any]:
        """Create a draft PR/MR or update the open one for this branch."""
        branch = self._validate_branch(branch)
        base_branch = self._validate_branch(base_branch)
        if branch == base_branch:
            raise ValueError("the source branch must differ from the target branch")
        existing = self.find_open_pr(branch, base_branch)
        base = self._repo_path()
        if existing is not None:
            number = existing["id"]
            if self.provider == "github":
                data = self.client.request_json(
                    "PATCH",
                    f"{base}/pulls/{number}",
                    body={"title": title, "body": body},
                    expected=(200,),
                )
            else:
                mr_title = (
                    title
                    if not draft or title.lower().startswith("draft:")
                    else f"Draft: {title}"
                )
                data = self.client.request_json(
                    "PUT",
                    f"{base}/merge_requests/{number}",
                    body={"title": mr_title, "description": body},
                    expected=(200,),
                )
            updated = normalize_pr(
                self.provider, data if isinstance(data, dict) else {}
            )
            updated["created"] = False
            return updated
        if self.provider == "github":
            data = self.client.request_json(
                "POST",
                f"{base}/pulls",
                body={
                    "title": title,
                    "body": body,
                    "head": branch,
                    "base": base_branch,
                    "draft": draft,
                },
                expected=(201,),
            )
        else:
            mr_title = (
                title
                if not draft or title.lower().startswith("draft:")
                else f"Draft: {title}"
            )
            data = self.client.request_json(
                "POST",
                f"{base}/merge_requests",
                body={
                    "source_branch": branch,
                    "target_branch": base_branch,
                    "title": mr_title,
                    "description": body,
                },
                expected=(201,),
            )
        if not isinstance(data, dict):
            raise ApiError(0, "bad_response", "PR creation returned no object")
        created = normalize_pr(self.provider, data)
        created["created"] = True
        return created

    def branch_protected(self, branch: str) -> bool:
        """Ask the forge whether target branch is protected."""
        branch = self._validate_branch(branch)
        base = self._repo_path()
        if self.provider == "github":
            data = self.client.request_json(
                "GET",
                f"{base}/branches/{urllib.parse.quote(branch, safe='')}",
                expected=(200,),
            )
        else:
            data = self.client.request_json(
                "GET",
                f"{base}/repository/branches/{urllib.parse.quote(branch, safe='')}",
                expected=(200,),
            )
        return bool(data.get("protected", False)) if isinstance(data, dict) else False

    def list_issue_comments(self, number: int) -> list[dict[str, Any]]:
        """Read every comment/note on an issue or merge request."""
        base = self._repo_path()
        if self.provider == "github":
            return self.client.paginate(f"{base}/issues/{number}/comments")
        return self.client.paginate(f"{base}/issues/{number}/notes")

    def add_issue_comment(self, number: int, body: str) -> dict[str, Any]:
        """Post one comment/note on an issue or merge request."""
        base = self._repo_path()
        if self.provider == "github":
            data = self.client.request_json(
                "POST",
                f"{base}/issues/{number}/comments",
                body={"body": body},
                expected=(201,),
            )
        else:
            data = self.client.request_json(
                "POST",
                f"{base}/issues/{number}/notes",
                body={"body": body},
                expected=(201,),
            )
        return data if isinstance(data, dict) else {}

    def list_review_bodies(self, number: int) -> list[str]:
        """Read existing PR/MR review comments and summary notes as text."""
        base = self._repo_path()
        bodies: list[str] = []
        if self.provider == "github":
            for item in self.client.paginate(f"{base}/pulls/{number}/comments"):
                if isinstance(item, dict) and isinstance(item.get("body"), str):
                    bodies.append(item["body"])
            for item in self.client.paginate(f"{base}/issues/{number}/comments"):
                if isinstance(item, dict) and isinstance(item.get("body"), str):
                    bodies.append(item["body"])
        else:
            for item in self.client.paginate(f"{base}/merge_requests/{number}/notes"):
                if isinstance(item, dict) and isinstance(item.get("body"), str):
                    bodies.append(item["body"])
        return bodies

    def _gitlab_diff_refs(self, mr_iid: int) -> dict[str, str]:
        base = self._repo_path()
        data = self.client.request_json(
            "GET",
            f"{base}/merge_requests/{mr_iid}",
            expected=(200,),
        )
        refs = data.get("diff_refs") if isinstance(data, dict) else None
        if not isinstance(refs, dict):
            return {}
        return {
            str(key): str(value)
            for key, value in refs.items()
            if isinstance(key, str) and value
        }

    def post_review_comment(
        self,
        number: int,
        head_sha: str,
        path: str,
        line: int,
        body: str,
    ) -> dict[str, Any]:
        """Post one file/line review comment, with an issue fallback."""
        base = self._repo_path()
        if self.provider == "github":
            payload = {
                "body": body,
                "commit_id": head_sha,
                "path": path,
                "line": line,
                "side": "RIGHT",
            }
            try:
                data = self.client.request_json(
                    "POST",
                    f"{base}/pulls/{number}/comments",
                    body=payload,
                    expected=(201,),
                )
                return data if isinstance(data, dict) else {}
            except ApiError as error:
                if error.status != 422:
                    raise
                fallback = f"{body}\n\nLocation: `{path}:{line}`"
                return self.add_issue_comment(number, fallback)
        refs = self._gitlab_diff_refs(number)
        position = {
            "position_type": "text",
            "new_path": path,
            "new_line": line,
        }
        for key in ("base_sha", "start_sha", "head_sha"):
            if refs.get(key):
                position[key] = refs[key]
        if "head_sha" not in position and head_sha:
            position["head_sha"] = head_sha
        try:
            data = self.client.request_json(
                "POST",
                f"{base}/merge_requests/{number}/discussions",
                body={"body": body, "position": position},
                expected=(201,),
            )
            return data if isinstance(data, dict) else {}
        except ApiError as error:
            if error.status not in (400, 422):
                raise
            fallback = f"{body}\n\nLocation: `{path}:{line}`"
            return self.add_issue_comment(number, fallback)

    def failed_jobs(self, run_id: str) -> list[dict[str, Any]]:
        """Read failed job names and URLs for a GitHub run or GitLab pipeline."""
        base = self._repo_path()
        jobs: list[dict[str, Any]] = []
        if self.provider == "github":
            raw = self.client.paginate(
                f"{base}/actions/runs/{urllib.parse.quote(str(run_id), safe='')}/jobs",
                query={"filter": "latest"},
            )
        else:
            raw = self.client.paginate(
                f"{base}/pipelines/{urllib.parse.quote(str(run_id), safe='')}/jobs",
                query={"scope[]": "failed"},
            )
        for item in raw:
            if not isinstance(item, dict):
                continue
            conclusion = str(item.get("conclusion") or item.get("status") or "")
            if self.provider == "gitlab" or conclusion in (
                "failure",
                "cancelled",
                "timed_out",
            ):
                jobs.append(
                    {
                        "name": str(item.get("name", "job")),
                        "stage": str(item.get("stage", "")),
                        "url": str(item.get("html_url") or item.get("web_url") or ""),
                        "conclusion": conclusion,
                    }
                )
        return jobs

    def redact(self, text: object) -> str:
        """Redact forge secrets from a message."""
        return redact_text(text, self.secrets)

    def pull_request_details(self, number: int) -> dict[str, Any]:
        """Fetch normalized PR/MR details including head/base refs and sha."""
        base = self._repo_path()
        if self.provider == "github":
            data = self.client.request_json(
                "GET",
                f"{base}/pulls/{number}",
                expected=(200,),
            )
        else:
            data = self.client.request_json(
                "GET",
                f"{base}/merge_requests/{number}",
                expected=(200,),
            )
        if not isinstance(data, dict):
            raise ApiError(0, "bad_response", "PR details response was not an object")
        normalized = normalize_pr(self.provider, data)
        if self.provider == "github":
            head = data.get("head") if isinstance(data.get("head"), dict) else {}
            base_ref = data.get("base") if isinstance(data.get("base"), dict) else {}
            normalized.update(
                {
                    "head_sha": str(head.get("sha", "")),
                    "head_branch": str(head.get("ref", "")),
                    "base_branch": str(base_ref.get("ref", "")),
                    "title": str(data.get("title", "")),
                }
            )
        else:
            head = data.get("head") if isinstance(data.get("head"), dict) else {}
            normalized.update(
                {
                    "head_sha": str(head.get("sha", "")),
                    "head_branch": str(data.get("source_branch", "")),
                    "base_branch": str(data.get("target_branch", "")),
                    "title": str(data.get("title", "")),
                }
            )
        return normalized

    def member_association(self, user_id: str) -> str:
        """Map a GitLab member access level to a GitHub-like association."""
        if self.provider == "github":
            return "NONE"
        base = self._repo_path()
        try:
            data = self.client.request_json(
                "GET",
                f"{base}/members/all/{urllib.parse.quote(str(user_id), safe='')}",
                expected=(200,),
            )
        except ApiError as error:
            if error.status in (403, 404):
                return "NONE"
            raise
        level = int(data.get("access_level", 0)) if isinstance(data, dict) else 0
        if level >= 50:
            return "OWNER"
        if level >= 40:
            return "MEMBER"
        if level >= 30:
            return "COLLABORATOR"
        return "NONE"

    def add_pr_summary(self, number: int, body: str) -> dict[str, Any]:
        """Post the one summary comment/note on a PR/MR."""
        base = self._repo_path()
        if self.provider == "github":
            data = self.client.request_json(
                "POST",
                f"{base}/issues/{number}/comments",
                body={"body": body},
                expected=(201,),
            )
        else:
            data = self.client.request_json(
                "POST",
                f"{base}/merge_requests/{number}/notes",
                body={"body": body},
                expected=(201,),
            )
        return data if isinstance(data, dict) else {}
