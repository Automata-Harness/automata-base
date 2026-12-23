"""Git REPL-Tool: safe reads, local writes and managed worktrees."""

from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path
from typing import cast

import pytest
from automata_runtime.namespace import new_namespace
from automata_runtime.repl_tools import ReplToolError, ToolsRoot, install

GIT = shutil.which("git") or "/usr/bin/git"

TOOLS = (
    "repo_info",
    "status",
    "log",
    "diff",
    "show",
    "branch_list",
    "worktree_list",
    "stage",
    "commit",
    "branch_create",
    "branch_delete",
    "merge",
    "worktree_create",
    "worktree_remove",
)
PACKAGE = Path(__file__).resolve().parents[2] / "extensions" / "repl-tools" / "git"


def _descriptor() -> str:
    return json.dumps(
        [
            {
                "name": "git",
                "namespace": "git",
                "description": "safe local git",
                "directory": str(PACKAGE),
                "permissions": {
                    "filesystem": [{"access": "write", "path": "."}],
                    "network": False,
                    "subprocess": True,
                },
                "tools": [
                    {
                        "name": name,
                        "module": "git_tool",
                        "attribute": name,
                        "description": name,
                    }
                    for name in TOOLS
                ],
            }
        ]
    )


def _git(repo: Path, *args: str) -> str:
    completed = subprocess.run(
        [GIT, "-C", str(repo), *args],
        check=True,
        capture_output=True,
        text=True,
        env={
            "PATH": "/usr/bin:/bin",
            "HOME": str(repo.parent),
            "LC_ALL": "C",
            "GIT_AUTHOR_NAME": "Test",
            "GIT_AUTHOR_EMAIL": "test@example.com",
            "GIT_COMMITTER_NAME": "Test",
            "GIT_COMMITTER_EMAIL": "test@example.com",
        },
    )
    return completed.stdout.strip()


@pytest.fixture
def git_repo(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> tuple[ToolsRoot, Path]:
    root = tmp_path / "ws"
    repo = root / "repo"
    repo.mkdir(parents=True)
    _git(repo, "init", "-q", "-b", "main")
    _git(repo, "config", "user.name", "Test")
    _git(repo, "config", "user.email", "test@example.com")
    (repo / "a.txt").write_text("one\n", encoding="utf-8")
    _git(repo, "add", "a.txt")
    _git(repo, "commit", "-q", "-m", "initial")
    monkeypatch.chdir(root)
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", _descriptor())
    (root / ".automata/worktrees").mkdir(parents=True, exist_ok=True)
    return cast("ToolsRoot", new_namespace()["tools"]), repo


def test_status_stage_commit_log_diff_show_and_branches(
    git_repo: tuple[ToolsRoot, Path],
) -> None:
    tools, repo = git_repo
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    (repo / "b.txt").write_text("new\n", encoding="utf-8")
    st = tools.git.status(path="repo")
    assert st["clean"] is False
    by_path = {entry["path"]: entry for entry in st["entries"]}
    assert by_path["a.txt"]["worktree"] == "M"
    assert by_path["b.txt"]["kind"] == "untracked"
    tools.git.stage(path="repo", paths=["repo/a.txt", "repo/b.txt"])
    assert tools.git.status(path="repo")["entries"][0]["index"] in ("M", "A")
    created = tools.git.commit(path="repo", message="second")
    assert len(created["commit"]) == 40
    assert created["branch"] == "main"
    log = tools.git.log(path="repo", limit=5)
    assert log["commits"][0]["summary"] == "second"
    assert log["commits"][1]["summary"] == "initial"
    diff = tools.git.diff(path="repo", from_rev="HEAD~1", to_rev="HEAD")
    assert [entry["path"] for entry in diff["entries"]] == ["a.txt", "b.txt"]
    assert "two" in diff["patch"] or "new" in diff["patch"] or "+1" in diff["patch"]
    shown = tools.git.show(path="repo", rev="HEAD")
    assert shown["summary"] == "second"
    assert "a.txt" in shown["message"] or shown["changes"]
    branch = tools.git.branch_create(path="repo", name="feature", start="HEAD")
    assert branch["branch"] == "feature"
    branches = {
        item["name"]: item for item in tools.git.branch_list(path="repo")["branches"]
    }
    assert branches["main"]["current"] is True
    assert branches["feature"]["current"] is False
    assert tools.git.branch_delete(path="repo", name="feature")["deleted"] is True
    with pytest.raises(Exception, match="currently checked out"):
        tools.git.branch_delete(path="repo", name="main")
    with pytest.raises(Exception, match="already exists"):
        tools.git.branch_create(path="repo", name="main", start="HEAD")


def test_worktree_create_dirty_remove_merge_and_delete_branch(
    git_repo: tuple[ToolsRoot, Path],
) -> None:
    tools, repo = git_repo
    created = tools.git.worktree_create(name="task", path="repo", base="HEAD")
    assert created["path"] == ".automata/worktrees/task"
    assert created["branch"] == "worktree-task"
    worktree = repo.parent / created["path"]
    listed = {
        item["path"]: item for item in tools.git.worktree_list(path="repo")["worktrees"]
    }
    assert listed[".automata/worktrees/task"]["branch"] == "worktree-task"
    assert listed[".automata/worktrees/task"]["managed"] is True
    assert listed["repo"]["is_main"] is True
    (worktree / "a.txt").write_text("worktree change\n", encoding="utf-8")
    with pytest.raises(Exception, match="uncommitted"):
        tools.git.worktree_remove(name="task", path="repo")
    tools.git.stage(
        path=".automata/worktrees/task", paths=[".automata/worktrees/task/a.txt"]
    )
    tools.git.commit(path=".automata/worktrees/task", message="task change")
    with pytest.raises(Exception, match="not merged"):
        tools.git.worktree_remove(name="task", path="repo", delete_branch=True)
    merged = tools.git.merge(
        path="repo", branch="worktree-task", message="merge task", no_ff=True
    )
    assert merged["merged"] is True
    assert merged["fast_forward"] is False
    removed = tools.git.worktree_remove(name="task", path="repo", delete_branch=True)
    assert removed["removed"] == ".automata/worktrees/task"
    assert removed["branch_deleted"] is True
    assert not worktree.exists()
    detached = tools.git.worktree_create(name="probe", path="repo", detach=True)
    assert detached["detached"] is True
    assert detached["branch"] is None
    tools.git.worktree_remove(name="probe", path="repo")
    with pytest.raises(Exception, match="cannot be combined"):
        tools.git.worktree_create(
            name="bad", path="repo", detach=True, branch="feature"
        )
    tools.git.worktree_create(name="task", path="repo")
    with pytest.raises(Exception, match="already checked out"):
        tools.git.worktree_create(name="other", path="repo", branch="worktree-task")


def test_refuses_option_injection_escapes_and_bad_names(
    git_repo: tuple[ToolsRoot, Path],
) -> None:
    tools, _repo = git_repo
    for bad_name in ("../escape", "-bad", "Bad", "a..b", "x.lock"):
        with pytest.raises(ReplToolError, match="worktree name"):
            tools.git.worktree_create(name=bad_name, path="repo")
    with pytest.raises(ReplToolError, match="branch name"):
        tools.git.branch_create(path="repo", name="--force")
    with pytest.raises(ReplToolError, match="revision"):
        tools.git.log(path="repo", rev="--help")
    with pytest.raises(Exception, match="outside"):
        tools.git.status(path="../")
    with pytest.raises(Exception, match="outside"):
        tools.git.stage(path="repo", paths=["../outside.txt"])
    with pytest.raises(Exception, match="non-empty"):
        tools.git.stage(path="repo", paths=[])
    with pytest.raises(Exception, match="not a git repository"):
        tools.git.repo_info(path=".")
    with pytest.raises(Exception, match="limit"):
        tools.git.status(path="repo", limit=0)


def test_bundled_discovery_finds_git(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    monkeypatch.setenv("AUTOMATA_BUNDLED_TOOLS", str(PACKAGE.parent))
    monkeypatch.chdir(tmp_path)
    root = install()
    assert "git" in root.namespaces
    assert callable(root.git.repo_info)
