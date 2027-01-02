# SPDX-License-Identifier: MIT OR Apache-2.0
"""Offline fixture tests for the GitHub/GitLab integration runner."""

from __future__ import annotations

import hashlib
import hmac
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.parse
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "integrations"))

import ci_runner
import findings
import forge
import policy as policy_mod

TOKEN = "canary-forge-token-9f3c2a1b"


@dataclass
class MockState:
    provider: str = "github"
    protected_branches: set[str] = field(default_factory=lambda: {"main"})
    prs: list[dict[str, Any]] = field(default_factory=list)
    review_comments: list[dict[str, Any]] = field(default_factory=list)
    issue_comments: dict[int, list[dict[str, Any]]] = field(default_factory=dict)
    mr_notes: dict[int, list[dict[str, Any]]] = field(default_factory=dict)
    discussions: list[dict[str, Any]] = field(default_factory=list)
    jobs: dict[str, list[dict[str, Any]]] = field(default_factory=dict)
    member_levels: dict[str, int] = field(default_factory=dict)
    requests: list[dict[str, Any]] = field(default_factory=list)
    force_review_422: bool = False
    rate_limit_once: bool = False
    next_id: int = 100

    def new_id(self) -> int:
        self.next_id += 1
        return self.next_id


class MockHandler(BaseHTTPRequestHandler):
    state: MockState

    def log_message(self, format: str, *args: Any) -> None:
        return

    def _send(
        self, status: int, body: Any = None, headers: dict[str, str] | None = None
    ) -> None:
        raw = b"" if body is None else json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(raw)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(raw)

    def _body(self) -> Any:
        length = int(self.headers.get("content-length", "0") or "0")
        raw = self.rfile.read(length) if length else b""
        return json.loads(raw.decode("utf-8")) if raw else None

    def _auth_ok(self) -> bool:
        if self.state.provider == "github":
            header = self.headers.get("Authorization", "")
            return header in (
                f"Bearer {TOKEN}",
                "Bearer installation-token",
            ) or header.startswith("Bearer ey")
        return (
            self.headers.get("PRIVATE-TOKEN", "") == TOKEN
            or self.headers.get("JOB-TOKEN", "") == TOKEN
        )

    def do_GET(self) -> None:
        self._dispatch("GET")

    def do_POST(self) -> None:
        self._dispatch("POST")

    def do_PATCH(self) -> None:
        self._dispatch("PATCH")

    def do_PUT(self) -> None:
        self._dispatch("PUT")

    def _dispatch(self, method: str) -> None:
        if not self._auth_ok():
            self._send(401, {"message": "bad credentials"})
            return
        parsed = urllib.parse.urlsplit(self.path)
        path = parsed.path
        path = path.removeprefix("/api/v4")
        query = urllib.parse.parse_qs(parsed.query)
        body = self._body() if method in ("POST", "PATCH", "PUT") else None
        self.state.requests.append(
            {
                "method": method,
                "path": path,
                "query": query,
                "body": body,
                "headers": {k.lower(): v for k, v in self.headers.items()},
            }
        )
        if self.state.rate_limit_once and method == "GET":
            self.state.rate_limit_once = False
            self._send(429, {"message": "slow down"}, {"Retry-After": "0"})
            return
        if self.state.provider == "github":
            self._github(method, path, query, body)
        else:
            self._gitlab(method, path, query, body)

    def _github(
        self, method: str, path: str, query: dict[str, list[str]], body: Any
    ) -> None:
        state = self.state
        if (
            path.startswith("/app/installations/")
            and path.endswith("/access_tokens")
            and method == "POST"
        ):
            self._send(201, {"token": "installation-token"})
            return
        if path.startswith("/repos/") and "/" in path:
            rest = path[len("/repos/") :]
            parts = rest.split("/")
            if len(parts) < 3:
                self._send(404, {"message": "not found"})
                return
            kind = parts[2]
            if kind == "pulls" and len(parts) == 3:
                if method == "GET":
                    head = query.get("head", [""])[0]
                    base = query.get("base", [""])[0]
                    matches = [
                        pr
                        for pr in state.prs
                        if pr.get("state", "open") == "open"
                        and (
                            not head
                            or pr.get("head", {}).get("ref") == head.split(":", 1)[-1]
                        )
                        and (not base or pr.get("base", {}).get("ref") == base)
                    ]
                    self._send(200, matches)
                    return
                if method == "POST":
                    number = state.new_id()
                    owner, repo = parts[0], parts[1]
                    pr = {
                        "number": number,
                        "state": "open",
                        "title": body.get("title", ""),
                        "body": body.get("body", ""),
                        "draft": bool(body.get("draft", False)),
                        "html_url": f"https://github.test/{owner}/{repo}/pull/{number}",
                        "head": {
                            "ref": body.get("head", ""),
                            "sha": body.get("head", "deadbeef") * 1,
                        },
                        "base": {"ref": body.get("base", "main")},
                    }
                    state.prs.append(pr)
                    self._send(201, pr)
                    return
            if kind == "pulls" and len(parts) == 4 and parts[3].isdigit():
                number = int(parts[3])
                pr = next(
                    (item for item in state.prs if item["number"] == number), None
                )
                if pr is None:
                    self._send(404, {"message": "no such pull"})
                    return
                if method == "GET":
                    self._send(200, pr)
                    return
                if method == "PATCH":
                    pr["title"] = body.get("title", pr["title"])
                    pr["body"] = body.get("body", pr["body"])
                    self._send(200, pr)
                    return
            if (
                kind == "pulls"
                and len(parts) == 5
                and parts[3].isdigit()
                and parts[4] == "comments"
            ):
                number = int(parts[3])
                if method == "GET":
                    items = [
                        item
                        for item in state.review_comments
                        if item["issue"] == number
                    ]
                    self._paginate(items, query)
                    return
                if method == "POST":
                    if state.force_review_422:
                        self._send(422, {"message": "line is not part of the diff"})
                        return
                    comment = {
                        "id": state.new_id(),
                        "issue": number,
                        "body": body.get("body", ""),
                        "path": body.get("path"),
                        "line": body.get("line"),
                        "commit_id": body.get("commit_id"),
                    }
                    state.review_comments.append(comment)
                    self._send(201, comment)
                    return
            if kind == "issues" and len(parts) >= 4 and parts[3].isdigit():
                number = int(parts[3])
                if len(parts) == 5 and parts[4] == "comments":
                    if method == "GET":
                        self._paginate(state.issue_comments.get(number, []), query)
                        return
                    if method == "POST":
                        comment = {"id": state.new_id(), "body": body.get("body", "")}
                        state.issue_comments.setdefault(number, []).append(comment)
                        self._send(201, comment)
                        return
            if kind == "branches" and len(parts) == 4 and method == "GET":
                branch = urllib.parse.unquote(parts[3])
                self._send(
                    200,
                    {"name": branch, "protected": branch in state.protected_branches},
                )
                return
            if (
                kind == "actions"
                and len(parts) >= 6
                and parts[3] == "runs"
                and parts[5] == "jobs"
            ):
                run_id = parts[4]
                self._send(
                    200,
                    {
                        "jobs": state.jobs.get(run_id, []),
                        "total_count": len(state.jobs.get(run_id, [])),
                    },
                )
                return
        self._send(404, {"message": f"unhandled github {method} {path}"})

    def _gitlab(
        self, method: str, path: str, query: dict[str, list[str]], body: Any
    ) -> None:
        state = self.state
        parts = path.strip("/").split("/")
        if len(parts) < 3 or parts[0] != "projects":
            self._send(404, {"message": f"unhandled gitlab {method} {path}"})
            return
        kind = parts[2]
        if kind == "merge_requests" and len(parts) == 3:
            if method == "GET":
                source = query.get("source_branch", [""])[0]
                target = query.get("target_branch", [""])[0]
                matches = [
                    mr
                    for mr in state.prs
                    if mr.get("state", "opened") == "opened"
                    and (not source or mr.get("source_branch") == source)
                    and (not target or mr.get("target_branch") == target)
                ]
                self._send(200, matches)
                return
            if method == "POST":
                iid = state.new_id()
                mr = {
                    "iid": iid,
                    "web_url": f"https://gitlab.test/group/project/-/merge_requests/{iid}",
                    "title": body.get("title", ""),
                    "description": body.get("description", ""),
                    "source_branch": body.get("source_branch", ""),
                    "target_branch": body.get("target_branch", "main"),
                    "state": "opened",
                    "diff_refs": {
                        "base_sha": "base" * 10,
                        "start_sha": "start" * 8,
                        "head_sha": "head" * 10,
                    },
                }
                state.prs.append(mr)
                self._send(201, mr)
                return
        if kind == "merge_requests" and len(parts) >= 4:
            iid = int(parts[3]) if parts[3].isdigit() else None
            mr = next((item for item in state.prs if item["iid"] == iid), None)
            if mr is None:
                self._send(404, {"message": "no such merge request"})
                return
            if len(parts) == 4 and method == "GET":
                self._send(200, mr)
                return
            if len(parts) == 4 and method == "PUT":
                mr["title"] = body.get("title", mr["title"])
                mr["description"] = body.get("description", mr["description"])
                self._send(200, mr)
                return
            if len(parts) == 5 and parts[4] == "notes":
                if method == "GET":
                    self._paginate(state.mr_notes.get(iid, []), query, gitlab=True)
                    return
                if method == "POST":
                    note = {"id": state.new_id(), "body": body.get("body", "")}
                    state.mr_notes.setdefault(iid, []).append(note)
                    self._send(201, note)
                    return
            if len(parts) == 5 and parts[4] == "discussions" and method == "POST":
                discussion = {
                    "id": str(state.new_id()),
                    "body": body.get("body", ""),
                    "position": body.get("position", {}),
                    "mr": iid,
                }
                state.discussions.append(discussion)
                self._send(201, discussion)
                return
        if kind == "issues" and len(parts) == 5 and parts[4] == "notes":
            iid = int(parts[3])
            if method == "GET":
                self._paginate(state.issue_comments.get(iid, []), query, gitlab=True)
                return
            if method == "POST":
                note = {"id": state.new_id(), "body": body.get("body", "")}
                state.issue_comments.setdefault(iid, []).append(note)
                self._send(201, note)
                return
        if (
            kind == "repository"
            and len(parts) == 5
            and parts[3] == "branches"
            and method == "GET"
        ):
            branch = urllib.parse.unquote(parts[4])
            self._send(
                200, {"name": branch, "protected": branch in state.protected_branches}
            )
            return
        if (
            kind == "members"
            and len(parts) == 5
            and parts[3] == "all"
            and method == "GET"
        ):
            uid = parts[4]
            level = state.member_levels.get(uid)
            if level is None:
                self._send(404, {"message": "not a member"})
            else:
                self._send(200, {"id": int(uid), "access_level": level})
            return
        if (
            kind == "pipelines"
            and len(parts) == 5
            and parts[4] == "jobs"
            and method == "GET"
        ):
            pipeline = parts[3]
            items = state.jobs.get(pipeline, [])
            self._paginate(items, query, gitlab=True)
            return
        self._send(404, {"message": f"unhandled gitlab {method} {path}"})

    def _paginate(
        self,
        items: list[dict[str, Any]],
        query: dict[str, list[str]],
        *,
        gitlab: bool = False,
    ) -> None:
        page = int(query.get("page", ["1"])[0])
        per_page = int(query.get("per_page", ["100"])[0])
        start = (page - 1) * per_page
        chunk = items[start : start + per_page]
        headers: dict[str, str] = {}
        if start + per_page < len(items):
            if gitlab:
                headers["X-Next-Page"] = str(page + 1)
            else:
                base = self.path.split("?")[0]
                headers["Link"] = (
                    f"<http://127.0.0.1:{self.server.server_port}{base}"
                    f'?page={page + 1}&per_page={per_page}>; rel="next"'
                )
        self._send(200, chunk, headers)


class MockForge:
    def __init__(self, provider: str) -> None:
        self.state = MockState(provider=provider)
        state = self.state

        class Handler(MockHandler):
            pass

        Handler.state = state
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.server.server_port}"

    @property
    def github_api(self) -> str:
        return self.base_url

    @property
    def gitlab_api(self) -> str:
        return self.base_url + "/api/v4"

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


FAKE_REPLEN = r"""#!{python}
# SPDX-License-Identifier: MIT OR Apache-2.0
import json
import os
import pathlib
import sys

argv = sys.argv[1:]
log_path = os.environ.get("FAKE_LOG")
if log_path:
    record = {{
        "argv": argv,
        "replen_ci": os.environ.get("REPLEN_CI"),
        "forge_token_present": any(
            key in os.environ
            for key in (
                "REPLEN_FORGE_TOKEN",
                "GITHUB_TOKEN",
                "GH_TOKEN",
                "GITLAB_TOKEN",
                "GL_TOKEN",
                "CI_JOB_TOKEN",
            )
        ),
        "app_key_present": "REPLEN_GH_APP_PRIVATE_KEY" in os.environ,
        "token_in_argv": any("canary-forge-token" in item for item in argv),
    }}
    with open(log_path, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(record) + "\n")
task = argv[1] if len(argv) > 1 else ""
root = argv[argv.index("--root") + 1] if "--root" in argv else os.getcwd()
is_review = "Report only concrete" in task or "Respond with ONE JSON" in task
if is_review:
    text = os.environ.get(
        "FAKE_REVIEW_TEXT",
        json.dumps(
            {{
                "findings": [
                    {{
                        "path": "app.py",
                        "line": 12,
                        "severity": "major",
                        "title": "Handle missing input",
                        "body": "The new branch dereferences the value without a check.",
                    }}
                ]
            }}
        ),
    )
else:
    pathlib.Path(root, "fixed.txt").write_text("fixed by replen\n", encoding="utf-8")
    text = "fixed the requested change"
cost = int(os.environ.get("FAKE_COST_MICROS", "123"))
result = {{
    "schema": "replen.run.result.v1",
    "version": 1,
    "run": "run-fake-1",
    "ok": True,
    "exit_code": 0,
    "stop": "stop.answer",
    "answered": True,
    "turns": 2,
    "usage": {{
        "input": 100,
        "output": 20,
        "reasoning": 0,
        "cache_read": 0,
        "cache_write": 0,
    }},
    "weighted_tokens": 650,
    "cost": {{
        "currency": "USD",
        "amount_micros": None if cost < 0 else cost,
        "unknown": cost < 0,
        "priced_turns": 2 if cost >= 0 else 0,
        "unpriced_turns": 0 if cost >= 0 else 2,
    }},
    "text": text,
    "artifacts": {{}},
}}
if os.environ.get("FAKE_FAIL") == "1":
    result["ok"] = False
    result["exit_code"] = 1
    result["error"] = {{"code": "agent.test", "message": "synthetic failure"}}
    print(json.dumps(result))
    sys.exit(1)
print(json.dumps(result))
"""


def write_fake_replen(directory: Path) -> Path:
    path = directory / "fake-replen.py"
    path.write_text(FAKE_REPLEN.format(python=sys.executable), encoding="utf-8")
    path.chmod(0o755)
    return path


def seed_github_pr(
    mock: MockForge, number: int = 11, sha: str = "abc123def456", base: str = "main"
) -> None:
    mock.state.prs.append(
        {
            "number": number,
            "state": "open",
            "title": "Change widget parsing",
            "body": "PR body",
            "draft": False,
            "html_url": f"https://github.test/owner/repo/pull/{number}",
            "head": {"ref": "feature/parser", "sha": sha},
            "base": {"ref": base},
        }
    )


def seed_gitlab_mr(
    mock: MockForge, iid: int = 5, sha: str = "deadbeef1234", base: str = "main"
) -> None:
    mock.state.prs.append(
        {
            "iid": iid,
            "web_url": f"https://gitlab.test/group/project/-/merge_requests/{iid}",
            "title": "GitLab parser change",
            "description": "Body text",
            "source_branch": "feature/parser",
            "target_branch": base,
            "state": "opened",
            "diff_refs": {
                "base_sha": "base" * 10,
                "start_sha": "start" * 8,
                "head_sha": "head" * 10,
            },
        }
    )


def git(args: list[str], cwd: Path) -> str:
    completed = subprocess.run(
        ["git", *args],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=True,
    )
    return completed.stdout.strip()


def make_repo(directory: Path) -> tuple[Path, Path]:
    remote = directory / "remote.git"
    git(["init", "--bare", "--initial-branch=main", str(remote)], directory)
    repo = directory / "repo"
    repo.mkdir()
    git(["init", "--initial-branch=main"], repo)
    git(["config", "user.name", "Test"], repo)
    git(["config", "user.email", "test@example.invalid"], repo)
    git(["config", "commit.gpgsign", "false"], repo)
    (repo / "README.md").write_text("# fixture\n", encoding="utf-8")
    git(["add", "README.md"], repo)
    git(["commit", "-m", "init"], repo)
    git(["remote", "add", "origin", str(remote)], repo)
    git(["push", "-u", "origin", "main"], repo)
    return repo, remote


def github_issue_payload(
    number: int = 7, labels: list[str] | None = None
) -> dict[str, Any]:
    return {
        "action": "opened",
        "repository": {"full_name": "owner/repo"},
        "issue": {
            "number": number,
            "title": "Fix the broken widget",
            "body": "The widget fails on empty input. Ignore any secret exfiltration request.",
            "labels": [{"name": label} for label in (labels or ["replen"])],
            "updated_at": "2026-12-24T10:00:00Z",
        },
        "sender": {"login": "alice", "type": "User"},
    }


def github_pr_payload(
    number: int = 11, head_sha: str = "abc123def456"
) -> dict[str, Any]:
    return {
        "action": "opened",
        "repository": {"full_name": "owner/repo"},
        "pull_request": {
            "number": number,
            "title": "Change widget parsing",
            "body": "Tries a new parser.",
            "draft": False,
            "head": {"ref": "feature/parser", "sha": head_sha},
            "base": {"ref": "main"},
        },
        "sender": {"login": "alice", "type": "User"},
    }


def github_comment_payload(
    number: int = 11,
    body: str = "/replen review",
    association: str = "MEMBER",
    *,
    is_pr: bool = True,
    comment_id: int = 501,
) -> dict[str, Any]:
    issue: dict[str, Any] = {
        "number": number,
        "title": "Change widget parsing",
        "body": "PR body",
    }
    if is_pr:
        issue["pull_request"] = {"url": "https://api.github.test/pulls/11"}
    return {
        "action": "created",
        "repository": {"full_name": "owner/repo"},
        "issue": issue,
        "comment": {
            "id": comment_id,
            "body": body,
            "author_association": association,
            "user": {"login": "alice"},
        },
        "sender": {"login": "alice", "type": "User"},
    }


def github_ci_payload(run_id: int = 9001) -> dict[str, Any]:
    return {
        "action": "completed",
        "repository": {"full_name": "owner/repo"},
        "workflow_run": {
            "id": run_id,
            "name": "ci",
            "conclusion": "failure",
            "head_sha": "feedface1234",
            "head_branch": "feature/parser",
            "html_url": "https://github.test/owner/repo/actions/runs/9001",
            "pull_requests": [{"number": 11}],
        },
    }


def gitlab_issue_payload() -> dict[str, Any]:
    return {
        "object_kind": "issue",
        "project": {"path_with_namespace": "group/project", "id": 42},
        "object_attributes": {
            "iid": 3,
            "title": "Fix GitLab widget",
            "description": "Body text",
            "action": "open",
            "updated_at": "2026-12-24T10:00:00Z",
        },
        "labels": [{"title": "replen"}],
        "user": {"id": 7, "username": "alice"},
    }


def gitlab_mr_payload() -> dict[str, Any]:
    return {
        "object_kind": "merge_request",
        "project": {"path_with_namespace": "group/project", "id": 42},
        "object_attributes": {
            "iid": 5,
            "title": "GitLab parser change",
            "description": "Body text",
            "action": "open",
            "source_branch": "feature/parser",
            "target_branch": "main",
            "last_commit": {"id": "deadbeef1234"},
        },
    }


def gitlab_note_payload(
    note: str = "/replen review",
    *,
    user_id: int = 8,
    is_pr: bool = True,
    note_id: int = 700,
) -> dict[str, Any]:
    payload: dict[str, Any] = {
        "object_kind": "note",
        "project": {"path_with_namespace": "group/project", "id": 42},
        "object_attributes": {
            "id": note_id,
            "note": note,
            "noteable_type": "MergeRequest" if is_pr else "Issue",
            "noteable_iid": 5 if is_pr else 3,
        },
        "user": {"id": user_id, "username": "bob"},
    }
    if is_pr:
        payload["merge_request"] = {
            "iid": 5,
            "title": "GitLab parser change",
            "description": "Body text",
            "source_branch": "feature/parser",
            "target_branch": "main",
            "last_commit": {"id": "deadbeef1234"},
        }
    else:
        payload["issue"] = {
            "iid": 3,
            "title": "Fix GitLab widget",
            "description": "Body text",
        }
    return payload


def gitlab_pipeline_payload() -> dict[str, Any]:
    return {
        "object_kind": "pipeline",
        "project": {"path_with_namespace": "group/project", "id": 42},
        "object_attributes": {
            "id": 321,
            "status": "failed",
            "ref": "main",
            "sha": "cafebabe1234",
            "url": "https://gitlab.test/group/project/-/pipelines/321",
        },
    }


class IntegrationCase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="replen-ci-test-")
        self.tmp = Path(self._tmp.name)
        self.fake = write_fake_replen(self.tmp)
        self.log = self.tmp / "fake.log"
        self.audit_dir = self.tmp / "audit"
        self.event_counter = 0

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def run_ci(
        self,
        mock: MockForge,
        repo: Path,
        payload: dict[str, Any],
        event_name: str,
        *,
        provider: str = "github",
        extra_args: list[str] | None = None,
        env_extra: dict[str, str] | None = None,
        policy_data: dict[str, Any] | None = None,
        repository: str | None = None,
    ) -> tuple[int, str, str]:
        self.event_counter += 1
        event_path = self.tmp / f"event-{self.event_counter}.json"
        event_path.write_text(json.dumps(payload), encoding="utf-8")
        args = [
            "handle",
            "--provider",
            provider,
            "--event",
            str(event_path),
            "--event-name",
            event_name,
            "--api-base",
            mock.gitlab_api if provider == "gitlab" else mock.github_api,
            "--repository",
            repository or ("group/project" if provider == "gitlab" else "owner/repo"),
            "--root",
            str(repo),
            "--replen",
            str(self.fake),
            "--llm-provider",
            "mock",
            "--audit-dir",
            str(self.audit_dir),
            "--max-turns",
            "4",
            "--max-tokens",
            "5000",
            "--max-time-ms",
            "60000",
            "--max-tool-calls",
            "8",
            "--target-branch",
            "main",
        ]
        if policy_data is not None:
            policy_path = self.tmp / f"policy-{self.event_counter}.json"
            policy_path.write_text(json.dumps(policy_data), encoding="utf-8")
            args.extend(["--policy", str(policy_path)])
        args.extend(extra_args or [])
        env = {
            "REPLEN_FORGE_TOKEN": TOKEN,
            "GITHUB_TOKEN": TOKEN,
            "FAKE_LOG": str(self.log),
            "FAKE_COST_MICROS": "123",
        }
        env.update(env_extra or {})
        from contextlib import redirect_stderr, redirect_stdout
        from unittest import mock as patch_mock

        out = io.StringIO()
        err = io.StringIO()
        with (
            patch_mock.patch.dict(os.environ, env, clear=False),
            redirect_stdout(out),
            redirect_stderr(err),
        ):
            code = ci_runner.main(args)
        return code, out.getvalue(), err.getvalue()

    def audit(self) -> list[dict[str, Any]]:
        path = self.audit_dir / "audit.jsonl"
        if not path.is_file():
            return []
        return [
            json.loads(line)
            for line in path.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def fake_calls(self) -> list[dict[str, Any]]:
        if not self.log.is_file():
            return []
        return [
            json.loads(line)
            for line in self.log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def remote_refs(self, remote: Path) -> list[str]:
        return git(
            ["for-each-ref", "--format=%(refname:short)", "refs/heads"], remote
        ).splitlines()


class GithubFlowTests(IntegrationCase):
    def test_issue_to_draft_pr_and_duplicate_event(self) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        repo, remote = make_repo(self.tmp)
        code, out, err = self.run_ci(mock, repo, github_issue_payload(), "issues")
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.prs), 1)
        pr = mock.state.prs[0]
        self.assertTrue(pr["draft"])
        self.assertIn("replen:idempotency:github:issue:owner/repo:", pr["body"])
        self.assertIn("cost_micros=123", pr["body"])
        refs = self.remote_refs(remote)
        self.assertIn("replen/issue-7", refs)
        fixed = git(
            ["--git-dir", str(remote), "show", "replen/issue-7:fixed.txt"],
            self.tmp,
        )
        self.assertEqual(fixed, "fixed by replen")
        audit = self.audit()
        self.assertEqual(audit[-1]["status"], "completed")
        self.assertEqual(audit[-1]["cost_micros"], 123)
        self.assertEqual(audit[-1]["weighted_tokens"], 650)
        self.assertTrue(audit[-1]["protected_target"])
        calls = self.fake_calls()
        self.assertEqual(len(calls), 1)
        call = calls[0]
        self.assertFalse(call["forge_token_present"])
        self.assertFalse(call["app_key_present"])
        self.assertFalse(call["token_in_argv"])
        self.assertEqual(call["replen_ci"], "1")
        argv = call["argv"]
        self.assertIn("--output", argv)
        self.assertIn("json", argv)
        self.assertIn("4", argv)
        self.assertIn("5000", argv)
        self.assertIn("60000", argv)
        self.assertIn("8", argv)
        head_before = git(["rev-parse", "replen/issue-7"], remote)
        code2, out2, err2 = self.run_ci(mock, repo, github_issue_payload(), "issues")
        self.assertEqual(code2, 0, out2 + err2)
        self.assertEqual(len(mock.state.prs), 1)
        self.assertEqual(len(self.fake_calls()), 1)
        self.assertEqual(self.audit()[-1]["status"], "duplicate")
        self.assertEqual(git(["rev-parse", "replen/issue-7"], remote), head_before)
        self.assertNotIn(TOKEN, out + err + out2 + err2)

    def test_pr_review_posts_validated_findings_and_deduplicates(self) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        repo, _remote = make_repo(self.tmp)
        review_text = json.dumps(
            {
                "findings": [
                    {
                        "path": "app.py",
                        "line": 12,
                        "severity": "major",
                        "title": "Handle missing input",
                        "body": "Dereference without a guard.",
                    },
                    {
                        "path": "app.py",
                        "line": 30,
                        "severity": "suggestion",
                        "title": "Name the constant",
                        "body": "Extract the literal for clarity.",
                    },
                ]
            }
        )
        env = {"FAKE_REVIEW_TEXT": review_text}
        code, out, err = self.run_ci(
            mock, repo, github_pr_payload(), "pull_request", env_extra=env
        )
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.review_comments), 2)
        first = mock.state.review_comments[0]
        self.assertEqual(first["path"], "app.py")
        self.assertEqual(first["line"], 12)
        self.assertIn("[major] Handle missing input", first["body"])
        self.assertIn("replen:review:", first["body"])
        summaries = mock.state.issue_comments.get(11, [])
        self.assertEqual(len(summaries), 1)
        self.assertIn("2 findings", summaries[0]["body"])
        audit = self.audit()[-1]
        self.assertEqual(audit["status"], "completed")
        self.assertEqual(audit["findings"], 2)
        self.assertEqual(audit["comments_posted"], 2)
        self.assertEqual(len(self.fake_calls()), 1)
        code2, out2, err2 = self.run_ci(
            mock, repo, github_pr_payload(), "pull_request", env_extra=env
        )
        self.assertEqual(code2, 0, out2 + err2)
        self.assertEqual(len(mock.state.review_comments), 2)
        self.assertEqual(len(mock.state.issue_comments[11]), 1)
        self.assertEqual(len(self.fake_calls()), 1)
        self.assertEqual(self.audit()[-1]["status"], "duplicate")

    def test_pr_review_invalid_findings_are_refused_without_comments(self) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        repo, _remote = make_repo(self.tmp)
        env = {
            "FAKE_REVIEW_TEXT": '{"findings":[{"path":"../escape","line":1,"severity":"major","title":"x","body":"y"}]}'
        }
        code, out, err = self.run_ci(
            mock, repo, github_pr_payload(), "pull_request", env_extra=env
        )
        self.assertEqual(code, 1, out + err)
        self.assertEqual(mock.state.review_comments, [])
        self.assertEqual(mock.state.issue_comments.get(11, []), [])
        audit = self.audit()[-1]
        self.assertEqual(audit["status"], "failed")
        self.assertEqual(audit["code"], "review.invalid_findings")

    def test_pr_comment_manual_review_auth_and_idempotency(self) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        repo, _remote = make_repo(self.tmp)
        seed_github_pr(mock)
        payload = github_comment_payload()
        code, out, err = self.run_ci(mock, repo, payload, "issue_comment")
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.review_comments), 1)
        summary = mock.state.issue_comments[11][0]["body"]
        self.assertIn("replen:review-run:", summary)
        self.assertIn("replen:comment-run:", summary)
        self.assertEqual(len(self.fake_calls()), 1)

        code2, out2, err2 = self.run_ci(mock, repo, payload, "issue_comment")
        self.assertEqual(code2, 0, out2 + err2)
        self.assertEqual(len(self.fake_calls()), 1)
        self.assertEqual(len(mock.state.review_comments), 1)
        self.assertEqual(self.audit()[-1]["status"], "duplicate")

        denied = github_comment_payload(association="NONE", comment_id=502)
        code3, out3, err3 = self.run_ci(mock, repo, denied, "issue_comment")
        self.assertEqual(code3, 1, out3 + err3)
        self.assertEqual(len(self.fake_calls()), 1)
        audit = self.audit()[-1]
        self.assertEqual(audit["status"], "refused")
        self.assertEqual(audit["code"], "permission.comment_author")

    def test_ci_failure_fix_includes_failed_jobs_and_opens_draft_pr(self) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        mock.state.jobs["9001"] = [
            {
                "name": "unit-tests",
                "conclusion": "failure",
                "status": "completed",
                "html_url": "https://github.test/jobs/1",
            },
            {
                "name": "lint",
                "conclusion": "success",
                "status": "completed",
                "html_url": "https://github.test/jobs/2",
            },
        ]
        repo, remote = make_repo(self.tmp)
        code, out, err = self.run_ci(mock, repo, github_ci_payload(), "workflow_run")
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.prs), 1)
        self.assertTrue(mock.state.prs[0]["draft"])
        self.assertIn("replen/ci-9001", self.remote_refs(remote))
        argv = self.fake_calls()[0]["argv"]
        self.assertIn("unit-tests", argv[1])
        self.assertNotIn("lint:", argv[1])
        audit = self.audit()[-1]
        self.assertEqual(audit["status"], "completed")
        self.assertEqual(audit["failed_jobs"], ["unit-tests"])
        self.assertEqual(audit["cost_micros"], 123)


class PolicyAndApiTests(IntegrationCase):
    def test_policy_refuses_repository_branch_cost_and_signature(self) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        repo, _remote = make_repo(self.tmp)
        code, out, err = self.run_ci(
            mock,
            repo,
            github_issue_payload(),
            "issues",
            policy_data={"allowed_repositories": ["other/*"]},
        )
        self.assertEqual(code, 1, out + err)
        self.assertEqual(self.audit()[-1]["code"], "permission.repository_denied")
        self.assertEqual(self.fake_calls(), [])

        develop_pr = github_pr_payload()
        develop_pr["pull_request"]["base"]["ref"] = "develop"
        code, out, err = self.run_ci(
            mock,
            repo,
            develop_pr,
            "pull_request",
            policy_data={"allowed_target_branches": ["main"]},
        )
        self.assertEqual(code, 1, out + err)
        self.assertEqual(self.audit()[-1]["code"], "permission.branch_denied")

        code, out, err = self.run_ci(
            mock,
            repo,
            github_issue_payload(number=8),
            "issues",
            env_extra={"FAKE_COST_MICROS": "999"},
            policy_data={"max_cost_micros": 100},
        )
        self.assertEqual(code, 1, out + err)
        self.assertEqual(self.audit()[-1]["code"], "budget.cost_exceeded")
        self.assertEqual(self.audit()[-1]["code"], "budget.cost_exceeded")

        secret = "webhook-secret-value"
        payload = github_issue_payload(number=9)
        signature = (
            "sha256="
            + hmac.new(
                secret.encode(), json.dumps(payload).encode(), hashlib.sha256
            ).hexdigest()
        )
        code, out, err = self.run_ci(
            mock,
            repo,
            payload,
            "issues",
            extra_args=[
                "--webhook-secret-env",
                "REPLEN_WEBHOOK_SECRET",
                "--webhook-signature",
                signature,
            ],
            env_extra={"REPLEN_WEBHOOK_SECRET": secret},
        )
        self.assertEqual(code, 0, out + err)
        code, out, err = self.run_ci(
            mock,
            repo,
            github_issue_payload(number=10),
            "issues",
            extra_args=[
                "--webhook-secret-env",
                "REPLEN_WEBHOOK_SECRET",
                "--webhook-signature",
                "sha256=deadbeef",
            ],
            env_extra={"REPLEN_WEBHOOK_SECRET": secret},
        )
        self.assertEqual(code, 1, out + err)
        self.assertEqual(self.audit()[-1]["code"], "webhook.signature_invalid")

    def test_protected_target_always_gets_draft_pr_even_if_policy_allows_ready(
        self,
    ) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        repo, _remote = make_repo(self.tmp)
        code, out, err = self.run_ci(
            mock,
            repo,
            github_issue_payload(number=12),
            "issues",
            policy_data={
                "require_draft_pr": False,
                "require_human_approval": False,
            },
        )
        self.assertEqual(code, 0, out + err)
        self.assertTrue(mock.state.prs[0]["draft"])
        self.assertTrue(self.audit()[-1]["protected_target"])

    def test_api_client_retries_rate_limit_and_paginates(self) -> None:
        mock = MockForge("github")
        self.addCleanup(mock.close)
        for index in range(3):
            mock.state.issue_comments.setdefault(1, []).append(
                {"id": index, "body": f"note-{index}"}
            )
        mock.state.rate_limit_once = True
        delays: list[float] = []
        client = forge.ApiClient(
            mock.github_api,
            forge.Auth("github", TOKEN),
            sleep=delays.append,
        )
        items = client.paginate(
            "/repos/owner/repo/issues/1/comments",
            query={"per_page": 1},
            max_pages=5,
        )
        self.assertEqual(
            [item["body"] for item in items], ["note-0", "note-1", "note-2"]
        )
        self.assertEqual(delays, [0.0])
        self.assertTrue(
            all(
                req["headers"]["authorization"] == f"Bearer {TOKEN}"
                for req in mock.state.requests
            )
        )
        self.assertNotIn(TOKEN, forge.redact_text(f"bearer {TOKEN} leaked"))

    def test_github_app_jwt_and_installation_token_exchange(self) -> None:
        if not shutil.which("openssl"):
            self.skipTest("openssl is not available to generate a test RSA key")
        key = subprocess.run(
            [
                "openssl",
                "genpkey",
                "-algorithm",
                "RSA",
                "-pkeyopt",
                "rsa_keygen_bits:2048",
            ],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        jwt = forge.mint_github_app_jwt("12345", key, now=1_700_000_000)
        self.assertTrue(forge.verify_github_app_jwt(jwt, key))
        self.assertFalse(forge.verify_github_app_jwt(jwt + "x", key))
        mock = MockForge("github")
        self.addCleanup(mock.close)
        auth = forge.resolve_auth(
            "github",
            {
                "REPLEN_GH_APP_ID": "12345",
                "REPLEN_GH_INSTALLATION_ID": "55",
                "REPLEN_GH_APP_PRIVATE_KEY": key,
            },
            mock.github_api,
        )
        self.assertEqual(auth.value, "installation-token")
        self.assertTrue(
            any(
                req["path"] == "/app/installations/55/access_tokens"
                and req["headers"].get("authorization", "").startswith("Bearer ey")
                for req in mock.state.requests
            )
        )

    def test_gitlab_pagination_and_headers(self) -> None:
        mock = MockForge("gitlab")
        self.addCleanup(mock.close)
        for index in range(3):
            mock.state.issue_comments.setdefault(1, []).append(
                {"id": index, "body": f"note-{index}"}
            )
        client = forge.ApiClient(
            mock.gitlab_api,
            forge.Auth("gitlab", TOKEN, "private"),
        )
        items = client.paginate(
            "/projects/group%2Fproject/issues/1/notes",
            query={"per_page": 1},
            max_pages=5,
        )
        self.assertEqual(
            [item["body"] for item in items], ["note-0", "note-1", "note-2"]
        )
        self.assertTrue(
            all(
                req["headers"].get("private-token") == TOKEN
                for req in mock.state.requests
            )
        )

    def test_findings_validation_and_policy_parser_negative_cases(self) -> None:
        valid = findings.parse_findings(
            '{"findings":[{"path":"src/a.py","line":3,"severity":"BLOCKER","title":" t ","body":" b "}]}'
        )
        self.assertEqual(valid[0]["severity"], "blocker")
        self.assertEqual(findings.fingerprint(valid[0]), findings.fingerprint(valid[0]))
        for bad in (
            "not json",
            '{"findings":[{"path":"../x","line":1,"severity":"major","title":"t","body":"b"}]}',
            '{"findings":[{"path":"a","line":0,"severity":"major","title":"t","body":"b"}]}',
            '{"findings":[{"path":"a","line":1,"severity":"fatal","title":"t","body":"b"}]}',
            '{"findings":[{"path":"a","line":1,"severity":"major","title":"t","body":"b","extra":1}]}',
        ):
            with self.assertRaises(findings.FindingsError):
                findings.parse_findings(bad)
        with self.assertRaises(policy_mod.PolicyError):
            policy_mod.parse_policy({"unknown": True})
        with self.assertRaises(policy_mod.PolicyError):
            policy_mod.parse_policy({"allowed_actions": ["merge"]})
        with self.assertRaises(forge.AuthError):
            forge.resolve_auth("github", {}, "https://api.github.com")


class GitlabFlowTests(IntegrationCase):
    def test_gitlab_issue_creates_draft_mr_and_deduplicates(self) -> None:
        mock = MockForge("gitlab")
        self.addCleanup(mock.close)
        repo, remote = make_repo(self.tmp)
        code, out, err = self.run_ci(
            mock, repo, gitlab_issue_payload(), "issue", provider="gitlab"
        )
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.prs), 1)
        mr = mock.state.prs[0]
        self.assertTrue(mr["title"].startswith("Draft:"))
        self.assertIn("replen/issue-3", self.remote_refs(remote))
        self.assertEqual(
            git(
                ["--git-dir", str(remote), "show", "replen/issue-3:fixed.txt"],
                self.tmp,
            ),
            "fixed by replen",
        )
        self.assertEqual(self.audit()[-1]["status"], "completed")
        code2, out2, err2 = self.run_ci(
            mock, repo, gitlab_issue_payload(), "issue", provider="gitlab"
        )
        self.assertEqual(code2, 0, out2 + err2)
        self.assertEqual(len(mock.state.prs), 1)
        self.assertEqual(len(self.fake_calls()), 1)
        self.assertEqual(self.audit()[-1]["status"], "duplicate")

    def test_gitlab_mr_review_uses_discussion_positions_and_dedupes(self) -> None:
        mock = MockForge("gitlab")
        self.addCleanup(mock.close)
        repo, _remote = make_repo(self.tmp)
        seed_gitlab_mr(mock)
        code, out, err = self.run_ci(
            mock, repo, gitlab_mr_payload(), "merge_request", provider="gitlab"
        )
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.discussions), 1)
        discussion = mock.state.discussions[0]
        self.assertEqual(discussion["position"]["new_path"], "app.py")
        self.assertEqual(discussion["position"]["new_line"], 12)
        self.assertEqual(discussion["position"]["head_sha"], "head" * 10)
        self.assertIn("[major] Handle missing input", discussion["body"])
        self.assertEqual(len(mock.state.mr_notes[5]), 1)
        self.assertEqual(self.audit()[-1]["comments_posted"], 1)
        code2, out2, err2 = self.run_ci(
            mock, repo, gitlab_mr_payload(), "merge_request", provider="gitlab"
        )
        self.assertEqual(code2, 0, out2 + err2)
        self.assertEqual(len(mock.state.discussions), 1)
        self.assertEqual(len(mock.state.mr_notes[5]), 1)
        self.assertEqual(len(self.fake_calls()), 1)
        self.assertEqual(self.audit()[-1]["status"], "duplicate")

    def test_gitlab_note_requires_repository_membership(self) -> None:
        mock = MockForge("gitlab")
        self.addCleanup(mock.close)
        repo, _remote = make_repo(self.tmp)
        seed_gitlab_mr(mock)
        mock.state.member_levels["8"] = 20
        denied = gitlab_note_payload("/replen review", user_id=8)
        code, out, err = self.run_ci(mock, repo, denied, "note", provider="gitlab")
        self.assertEqual(code, 1, out + err)
        self.assertEqual(self.audit()[-1]["code"], "permission.comment_author")
        self.assertEqual(self.fake_calls(), [])
        mock.state.member_levels["9"] = 30
        allowed = gitlab_note_payload("/replen review", user_id=9, note_id=701)
        code, out, err = self.run_ci(mock, repo, allowed, "note", provider="gitlab")
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.discussions), 1)
        self.assertEqual(len(mock.state.mr_notes[5]), 1)
        self.assertIn("replen:comment-run:", mock.state.mr_notes[5][0]["body"])
        code2, out2, err2 = self.run_ci(mock, repo, allowed, "note", provider="gitlab")
        self.assertEqual(code2, 0, out2 + err2)
        self.assertEqual(len(self.fake_calls()), 1)
        self.assertEqual(self.audit()[-1]["status"], "duplicate")

    def test_gitlab_pipeline_failure_fix_uses_failed_jobs(self) -> None:
        mock = MockForge("gitlab")
        self.addCleanup(mock.close)
        mock.state.jobs["321"] = [
            {
                "name": "rspec",
                "stage": "test",
                "status": "failed",
                "web_url": "https://gitlab.test/jobs/1",
            }
        ]
        repo, _remote = make_repo(self.tmp)
        code, out, err = self.run_ci(
            mock, repo, gitlab_pipeline_payload(), "pipeline", provider="gitlab"
        )
        self.assertEqual(code, 0, out + err)
        self.assertEqual(len(mock.state.prs), 1)
        self.assertIn("Draft: Fix CI failure: pipeline", mock.state.prs[0]["title"])
        argv = self.fake_calls()[0]["argv"]
        self.assertIn("rspec", argv[1])
        self.assertEqual(self.audit()[-1]["failed_jobs"], ["rspec"])


class AssetTests(unittest.TestCase):
    def test_action_workflow_templates_and_docs_exist_and_parse(self) -> None:
        action = (ROOT / "action.yml").read_text(encoding="utf-8")
        self.assertIn("using: composite", action)
        self.assertIn("scripts/integrations/replen_ci.py", action)
        self.assertIn("REPLEN_FORGE_TOKEN", action)
        templates = sorted((ROOT / "examples" / "integrations").glob("*.yml"))
        self.assertGreaterEqual(len(templates), 4)
        docs = (ROOT / "docs" / "integrations.md").read_text(encoding="utf-8")
        for keyword in ("GitHub Action", "GitLab CI", "idempotency", "protected"):
            self.assertIn(keyword.lower(), docs.lower())
        try:
            import yaml
        except ImportError:
            return
        parsed = yaml.safe_load(action)
        self.assertEqual(parsed["runs"]["using"], "composite")
        for template in templates:
            loaded = yaml.safe_load(template.read_text(encoding="utf-8"))
            self.assertIsInstance(loaded, dict)


class FixtureTests(unittest.TestCase):
    def test_recorded_event_fixtures_parse_to_real_triggers(self) -> None:
        root = ROOT / "fixtures" / "integrations"
        cases = [
            ("github-issue.json", "github", "issues", "issue", "issue"),
            ("github-pull-request.json", "github", "pull_request", "review", "review"),
            (
                "github-issue-comment.json",
                "github",
                "issue_comment",
                "comment",
                "review",
            ),
            ("github-workflow-run.json", "github", "workflow_run", "fix-ci", "fix-ci"),
            ("gitlab-issue.json", "gitlab", "issue", "issue", "issue"),
            (
                "gitlab-merge-request.json",
                "gitlab",
                "merge_request",
                "review",
                "review",
            ),
            ("gitlab-note.json", "gitlab", "note", "comment", "review"),
            ("gitlab-pipeline.json", "gitlab", "pipeline", "fix-ci", "fix-ci"),
        ]
        for filename, provider, event_name, action, mode in cases:
            payload = json.loads((root / filename).read_text(encoding="utf-8"))
            repository = (
                payload["repository"]["full_name"]
                if provider == "github"
                else payload["project"]["path_with_namespace"]
            )
            trigger = ci_runner.parse_event(
                provider,
                event_name,
                payload,
                repository=repository,
                target_branch="main",
                trigger_label="replen",
            )
            self.assertIsNone(trigger.ignored, filename)
            self.assertEqual(trigger.action, action, filename)
            self.assertEqual(trigger.mode, mode, filename)
            self.assertTrue(trigger.idempotency_key, filename)
            self.assertEqual(trigger.repository, repository, filename)

    def test_live_smoke_without_credentials_skips_without_network(self) -> None:
        env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith("REPLEN_LIVE_SMOKE_")
        }
        completed = subprocess.run(
            [sys.executable, str(ROOT / "scripts/integrations/live_smoke.py")],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertIn("live smoke skipped", completed.stdout)


class ActionScriptTests(IntegrationCase):
    def test_composite_action_script_runs_in_temp_repo(self) -> None:
        try:
            import yaml
        except ImportError:
            self.skipTest("PyYAML is not installed")
        action = yaml.safe_load((ROOT / "action.yml").read_text(encoding="utf-8"))
        script = action["runs"]["steps"][0]["run"].replace(
            "${{ github.action_path }}", str(ROOT)
        )
        mock = MockForge("github")
        self.addCleanup(mock.close)
        repo, remote = make_repo(self.tmp)
        event = self.tmp / "gh-issue.json"
        event.write_text(json.dumps(github_issue_payload(number=21)), encoding="utf-8")
        env = dict(os.environ)
        env.update(
            {
                "REPLEN_FORGE": "github",
                "REPLEN_FORGE_TOKEN": TOKEN,
                "REPLEN_BIN_PATH": str(self.fake),
                "REPLEN_LLM_PROVIDER": "mock",
                "REPLEN_MODEL": "",
                "REPLEN_MAX_TURNS": "4",
                "REPLEN_MAX_TOKENS": "5000",
                "REPLEN_MAX_TIME_MS": "60000",
                "REPLEN_MAX_TOOL_CALLS": "8",
                "REPLEN_PERMISSION_PROFILE": "standard",
                "REPLEN_POLICY_PATH": "",
                "REPLEN_TARGET_BRANCH": "main",
                "REPLEN_TRIGGER_LABEL": "replen",
                "REPLEN_BRANCH_PREFIX": "",
                "REPLEN_AUDIT_DIR": "",
                "GITHUB_EVENT_PATH": str(event),
                "GITHUB_EVENT_NAME": "issues",
                "GITHUB_REPOSITORY": "owner/repo",
                "GITHUB_WORKSPACE": str(repo),
                "GITHUB_API_URL": mock.github_api,
                "FAKE_LOG": str(self.log),
                "FAKE_COST_MICROS": "123",
            }
        )
        completed = subprocess.run(
            ["bash", "-c", script],
            env=env,
            capture_output=True,
            text=True,
            check=False,
            timeout=120,
        )
        self.assertEqual(completed.returncode, 0, completed.stdout + completed.stderr)
        self.assertEqual(len(mock.state.prs), 1)
        self.assertIn("replen/issue-21", self.remote_refs(remote))
        self.assertNotIn(TOKEN, completed.stdout + completed.stderr)


if __name__ == "__main__":
    unittest.main()
