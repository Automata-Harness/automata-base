# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-05 canonical automata module parity tests against migrated REPL-Tools."""

from __future__ import annotations

import json
import pathlib
import shutil
import subprocess
from collections.abc import Callable
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.repl_tools import ReplToolError, install
from automata_runtime.terminal_host import TerminalHost

ROOT = pathlib.Path(__file__).resolve().parents[2]
BUNDLED = ROOT / "extensions" / "repl-tools"
GIT = shutil.which("git") or "/usr/bin/git"

Caller = Callable[[str, str, dict[str, object]], object]


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed for checks."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    """Assert one JSON array and return it typed for iteration."""
    assert isinstance(value, list)
    return cast("list[object]", value)


def descriptor(
    package: str,
    module: str,
    tools: list[str],
    roots: list[tuple[str, pathlib.Path]],
    *,
    subprocess: bool = False,
) -> list[dict[str, object]]:
    """Build the host/legacy package descriptor for one bundled REPL-Tool."""
    return [
        {
            "name": package,
            "namespace": package,
            "description": package,
            "directory": str(BUNDLED / package),
            "permissions": {
                "filesystem": [
                    {"access": access, "path": str(path)} for access, path in roots
                ],
                "network": False,
                "subprocess": subprocess,
            },
            "tools": [
                {
                    "name": name,
                    "module": module,
                    "attribute": name,
                    "description": name,
                }
                for name in tools
            ],
        }
    ]


def normalize_paths(value: object, root: pathlib.Path) -> object:
    """Replace absolute fixture roots so two workspaces compare equal."""
    if isinstance(value, str):
        return value.replace(str(root), "<WS>")
    if isinstance(value, dict):
        return {
            key: normalize_paths(item, root)
            for key, item in value.items()
            if key != "refreshed_at"
        }
    if isinstance(value, list):
        return [normalize_paths(item, root) for item in value]
    return value


def legacy_root(
    monkeypatch: pytest.MonkeyPatch,
    packages: list[dict[str, object]],
    cwd: pathlib.Path,
) -> object:
    """Install the legacy tools namespace over the same descriptors."""
    monkeypatch.chdir(cwd)
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", json.dumps(packages))
    return install()


def legacy_call(
    tools: object, namespace: str, tool: str, args: dict[str, object]
) -> object:
    """Call one legacy tools.<namespace>.<tool> entry."""
    return getattr(getattr(tools, namespace), tool)(**args)


def canonical_call(
    host: TerminalHost,
    namespace: str,
    tool: str,
    args: dict[str, object],
) -> object:
    """Call one canonical automata.<namespace>.<tool> entry through the host."""
    return host.dispatch("chat_1", "main", f"automata.{namespace}.{tool}", args)


def error_message(error: BaseException) -> str:
    """Return the contract detail message shared by both bindings."""
    message = getattr(error, "message", None)
    if isinstance(message, str):
        return message
    return str(error)


def _git(repo: pathlib.Path, *args: str) -> str:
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
            "GIT_AUTHOR_DATE": "2000-01-01T00:00:00Z",
            "GIT_COMMITTER_DATE": "2000-01-01T00:00:00Z",
        },
    )
    return completed.stdout.strip()


def make_git_workspace(root: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
    """Create a workspace with one small git repository."""
    ws = root / "ws"
    repo = ws / "repo"
    repo.mkdir(parents=True)
    _git(repo, "init", "-q", "-b", "main")
    _git(repo, "config", "user.name", "Test")
    _git(repo, "config", "user.email", "test@example.com")
    _git(repo, "config", "commit.gpgsign", "false")
    (repo / "a.txt").write_text("one\n", encoding="utf-8")
    _git(repo, "add", "a.txt")
    _git(repo, "commit", "-q", "-m", "initial")
    (ws / ".automata" / "worktrees").mkdir(parents=True)
    return ws, repo


def _git_sequence(
    call: Callable[[str, str, dict[str, object]], object], ws: pathlib.Path
) -> list[object]:
    repo = ws / "repo"
    results: list[object] = []
    results.append(call("git", "repo_info", {"path": "repo"}))
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    (repo / "b.txt").write_text("new\n", encoding="utf-8")
    results.append(call("git", "status", {"path": "repo", "limit": 50}))
    results.append(
        call(
            "git",
            "stage",
            {"path": "repo", "paths": ["repo/a.txt", "repo/b.txt"]},
        )
    )
    results.append(call("git", "commit", {"path": "repo", "message": "second"}))
    results.append(call("git", "log", {"path": "repo", "limit": 5}))
    results.append(
        call(
            "git",
            "diff",
            {"path": "repo", "from_rev": "HEAD~1", "to_rev": "HEAD"},
        )
    )
    results.append(call("git", "show", {"path": "repo", "rev": "HEAD"}))
    results.append(call("git", "branch_list", {"path": "repo"}))
    results.append(
        call(
            "git",
            "branch_create",
            {"path": "repo", "name": "feature", "start": "HEAD"},
        )
    )
    results.append(call("git", "branch_delete", {"path": "repo", "name": "feature"}))
    results.append(
        call(
            "git",
            "worktree_create",
            {"name": "task", "path": "repo", "base": "HEAD"},
        )
    )
    worktree = ws / ".automata" / "worktrees" / "task"
    (worktree / "a.txt").write_text("worktree change\n", encoding="utf-8")
    results.append(
        call(
            "git",
            "stage",
            {
                "path": ".automata/worktrees/task",
                "paths": [".automata/worktrees/task/a.txt"],
            },
        )
    )
    results.append(
        call(
            "git",
            "commit",
            {"path": ".automata/worktrees/task", "message": "task change"},
        )
    )
    results.append(call("git", "worktree_list", {"path": "repo"}))
    results.append(
        call(
            "git",
            "merge",
            {
                "path": "repo",
                "branch": "worktree-task",
                "message": "merge task",
                "no_ff": True,
            },
        )
    )
    results.append(
        call(
            "git",
            "worktree_remove",
            {"name": "task", "path": "repo", "delete_branch": True},
        )
    )
    return results


def test_git_all_fourteen_tools_match_legacy_contract(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
    monkeypatch.setenv("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
    monkeypatch.setenv("GIT_AUTHOR_NAME", "Test")
    monkeypatch.setenv("GIT_AUTHOR_EMAIL", "test@example.com")
    monkeypatch.setenv("GIT_COMMITTER_NAME", "Test")
    monkeypatch.setenv("GIT_COMMITTER_EMAIL", "test@example.com")
    tools = [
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
    ]
    legacy_ws, _ = make_git_workspace(tmp_path / "legacy")
    canonical_ws, _ = make_git_workspace(tmp_path / "canonical")
    session_legacy = tmp_path / "session_legacy"
    session_canonical = tmp_path / "session_canonical"
    session_legacy.mkdir()
    session_canonical.mkdir()
    legacy_packages = descriptor(
        "git", "git_tool", tools, [("write", legacy_ws)], subprocess=True
    )
    canonical_packages = descriptor(
        "git", "git_tool", tools, [("write", canonical_ws)], subprocess=True
    )
    legacy = legacy_root(monkeypatch, legacy_packages, legacy_ws)
    monkeypatch.setenv("AUTOMATA_SESSION_DIR", str(session_legacy))
    legacy_results = _git_sequence(
        lambda ns, name, args: legacy_call(legacy, ns, name, args), legacy_ws
    )
    monkeypatch.setenv("AUTOMATA_SESSION_DIR", str(session_canonical))
    host = TerminalHost(
        canonical_ws, session_dir=session_canonical, packages=canonical_packages
    )
    canonical_results = _git_sequence(
        lambda ns, name, args: canonical_call(host, ns, name, args),
        canonical_ws,
    )
    assert normalize_paths(canonical_results, canonical_ws) == normalize_paths(
        legacy_results, legacy_ws
    )
    assert len(canonical_results) == 16


def make_knowledge_workspace(root: pathlib.Path) -> pathlib.Path:
    """Create a tiny indexed-workspace fixture."""
    ws = root / "ws"
    (ws / ".automata" / "knowledge").mkdir(parents=True)
    (ws / "a.py").write_text(
        "def foo(x: int) -> int:\n    return x + 1\n", encoding="utf-8"
    )
    return ws


def _knowledge_sequence(
    call: Callable[[str, str, dict[str, object]], object],
) -> list[object]:
    results: list[object] = []
    results.append(call("knowledge", "refresh", {}))
    results.append(call("knowledge", "status", {}))
    results.append(call("knowledge", "outline", {}))
    results.append(call("knowledge", "search", {"aspects": "foo"}))
    results.append(call("knowledge", "resolve_many", {"symbols": ["foo"]}))
    results.append(call("knowledge", "node", {"target_id": "symbol:a.py:1:foo"}))
    return results


def test_knowledge_all_six_tools_match_legacy_contract(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("AUTOMATA_WORKSPACE_ROOT", raising=False)
    tools = ["status", "search", "resolve_many", "node", "outline", "refresh"]
    legacy_ws = make_knowledge_workspace(tmp_path / "legacy")
    canonical_ws = make_knowledge_workspace(tmp_path / "canonical")
    legacy_packages = descriptor(
        "knowledge",
        "knowledge",
        tools,
        [
            ("read", legacy_ws),
            ("write", legacy_ws / ".automata" / "knowledge"),
        ],
    )
    canonical_packages = descriptor(
        "knowledge",
        "knowledge",
        tools,
        [
            ("read", canonical_ws),
            ("write", canonical_ws / ".automata" / "knowledge"),
        ],
    )
    legacy = legacy_root(monkeypatch, legacy_packages, legacy_ws)
    legacy_results = _knowledge_sequence(
        lambda ns, name, args: legacy_call(legacy, ns, name, args)
    )
    host = TerminalHost(
        canonical_ws,
        session_dir=tmp_path / "session",
        packages=canonical_packages,
    )
    canonical_results = _knowledge_sequence(
        lambda ns, name, args: canonical_call(host, ns, name, args)
    )
    assert normalize_paths(canonical_results, canonical_ws) == normalize_paths(
        legacy_results, legacy_ws
    )
    with pytest.raises(ReplToolError) as legacy_error:
        legacy_call(legacy, "knowledge", "search", {"aspects": ""})
    with pytest.raises(AutomataToolError) as canonical_error:
        canonical_call(host, "knowledge", "search", {"aspects": ""})
    assert error_message(canonical_error.value) == error_message(legacy_error.value)


def _todo_sequence(
    call: Callable[[str, str, dict[str, object]], object],
) -> list[object]:
    results: list[object] = []
    results.append(call("todo", "list_items", {}))
    results.append(
        call(
            "todo",
            "add_item",
            {
                "title": "Write store",
                "kind": "implement",
                "description": "Persist state.",
                "skills": ["rust-strict"],
            },
        )
    )
    results.append(call("todo", "show_item", {"item_id": "t1"}))
    results.append(
        call(
            "todo",
            "update_item",
            {"item_id": "t1", "title": "Write store v2", "description": "Persist."},
        )
    )
    results.append(call("todo", "start_item", {"item_id": "t1"}))
    results.append(call("todo", "block_item", {"item_id": "t1", "reason": "waiting"}))
    results.append(call("todo", "unblock_item", {"item_id": "t1"}))
    results.append(call("todo", "start_item", {"item_id": "t1"}))
    results.append(
        call(
            "todo",
            "complete_item",
            {"item_id": "t1", "judgement": "verified by reading"},
        )
    )
    results.append(call("todo", "add_item", {"title": "second"}))
    results.append(call("todo", "cancel_item", {"item_id": "t2"}))
    results.append(call("todo", "list_items", {}))
    return results


def test_todo_all_nine_tools_match_legacy_contract(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    tools = [
        "list_items",
        "show_item",
        "add_item",
        "update_item",
        "start_item",
        "block_item",
        "unblock_item",
        "complete_item",
        "cancel_item",
    ]
    legacy_session = tmp_path / "session_legacy"
    canonical_session = tmp_path / "session_canonical"
    legacy_session.mkdir()
    canonical_session.mkdir()
    legacy_packages = descriptor(
        "todo",
        "todo",
        tools,
        [("read", legacy_session), ("write", legacy_session)],
        subprocess=True,
    )
    canonical_packages = descriptor(
        "todo",
        "todo",
        tools,
        [("read", canonical_session), ("write", canonical_session)],
        subprocess=True,
    )
    legacy = legacy_root(monkeypatch, legacy_packages, tmp_path)
    monkeypatch.setenv("AUTOMATA_SESSION_DIR", str(legacy_session))
    legacy_results = _todo_sequence(
        lambda ns, name, args: legacy_call(legacy, ns, name, args)
    )
    host = TerminalHost(
        tmp_path,
        session_dir=canonical_session,
        packages=canonical_packages,
    )
    canonical_results = _todo_sequence(
        lambda ns, name, args: canonical_call(host, ns, name, args)
    )
    assert canonical_results == legacy_results
    with pytest.raises(ReplToolError) as legacy_error:
        legacy_call(legacy, "todo", "complete_item", {"item_id": "t1"})
    with pytest.raises(AutomataToolError) as canonical_error:
        canonical_call(host, "todo", "complete_item", {"item_id": "t1"})
    assert error_message(canonical_error.value) == error_message(legacy_error.value)


def make_workspace_fixture(root: pathlib.Path) -> pathlib.Path:
    """Create a workspace with a nested project directory tree."""
    ws = root / "ws"
    (ws / "alpha" / "inner").mkdir(parents=True)
    return ws


def _workspace_sequence(
    call: Callable[[str, str, dict[str, object]], object],
) -> list[object]:
    results: list[object] = []
    results.append(call("workspace", "info", {}))
    results.append(call("workspace", "init", {}))
    results.append(call("workspace", "info", {}))
    results.append(call("workspace", "validate", {}))
    results.append(
        call(
            "workspace",
            "add_project",
            {
                "project_id": "alpha",
                "name": "Alpha",
                "root": "alpha",
                "languages": ["rust", "python"],
                "ignore": ["target/**"],
            },
        )
    )
    results.append(
        call(
            "workspace",
            "add_project",
            {
                "project_id": "inner",
                "name": "Inner",
                "root": "alpha/inner",
                "languages": ["rust"],
                "parent": "alpha",
            },
        )
    )
    results.append(call("workspace", "list_projects", {}))
    results.append(call("workspace", "show_project", {"project_id": "inner"}))
    results.append(
        call(
            "workspace",
            "resolve_path",
            {"path": "alpha/inner/src/lib.rs"},
        )
    )
    results.append(
        call(
            "workspace",
            "update_project",
            {
                "project_id": "alpha",
                "name": "Alpha Two",
                "default_branch": "main",
                "ignore": ["target/**", "dist/**"],
            },
        )
    )
    results.append(call("workspace", "remove_project", {"project_id": "inner"}))
    results.append(call("workspace", "validate", {}))
    return results


def test_workspace_all_nine_tools_match_legacy_contract(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    tools = [
        "info",
        "validate",
        "list_projects",
        "show_project",
        "resolve_path",
        "init",
        "add_project",
        "update_project",
        "remove_project",
    ]
    legacy_ws = make_workspace_fixture(tmp_path / "legacy")
    canonical_ws = make_workspace_fixture(tmp_path / "canonical")
    legacy_packages = descriptor(
        "workspace",
        "workspace_tool",
        tools,
        [("read", legacy_ws), ("write", legacy_ws)],
    )
    canonical_packages = descriptor(
        "workspace",
        "workspace_tool",
        tools,
        [("read", canonical_ws), ("write", canonical_ws)],
    )
    legacy = legacy_root(monkeypatch, legacy_packages, legacy_ws)
    legacy_results = _workspace_sequence(
        lambda ns, name, args: legacy_call(legacy, ns, name, args)
    )
    host = TerminalHost(
        canonical_ws,
        session_dir=tmp_path / "session",
        packages=canonical_packages,
    )
    canonical_results = _workspace_sequence(
        lambda ns, name, args: canonical_call(host, ns, name, args)
    )
    assert normalize_paths(canonical_results, canonical_ws) == normalize_paths(
        legacy_results, legacy_ws
    )
    with pytest.raises(ReplToolError) as legacy_error:
        legacy_call(
            legacy,
            "workspace",
            "update_project",
            {"project_id": "alpha", "depends_on": ["missing"]},
        )
    with pytest.raises(AutomataToolError) as canonical_error:
        canonical_call(
            host,
            "workspace",
            "update_project",
            {"project_id": "alpha", "depends_on": ["missing"]},
        )
    assert error_message(canonical_error.value) == error_message(legacy_error.value)


def test_fs_all_seven_tools_follow_canonical_contract(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws)

    def call(tool: str, args: dict[str, object]) -> object:
        return canonical_call(host, "fs", tool, args)

    written = as_dict(call("write", {"path": "a.txt", "content": "one\ntwo\nthree\n"}))
    assert written["path"] == "a.txt"
    assert written["bytes"] == 14
    assert written["created"] is True
    assert isinstance(written["hash"], str)
    listed = as_list(call("list", {"path": "."}))
    assert [as_dict(entry)["name"] for entry in listed] == ["a.txt"]
    assert as_dict(listed[0])["kind"] == "file"
    assert call("read", {"path": "a.txt", "offset": 0, "limit": 2000}) == (
        "one\ntwo\nthree\n"
    )
    assert call("read", {"path": "a.txt", "offset": 1, "limit": 1}) == "two\n"
    stat = as_dict(call("stat", {"path": "a.txt"}))
    assert stat["kind"] == "file"
    assert stat["bytes"] == 14
    assert isinstance(stat["readonly"], bool)
    assert isinstance(stat["modified_ms"], int)
    edited = as_dict(
        call("edit", {"path": "a.txt", "old": "two", "new": "TWO", "count": 1})
    )
    assert edited["replacements"] == 1
    assert call("read", {"path": "a.txt", "offset": 0, "limit": 2000}) == (
        "one\nTWO\nthree\n"
    )
    moved = as_dict(call("move", {"source": "a.txt", "destination": "b.txt"}))
    assert moved["destination"] == "b.txt"
    assert not (ws / "a.txt").exists()
    assert (ws / "b.txt").exists()
    deleted = as_dict(call("delete", {"path": "b.txt", "recursive": False}))
    assert deleted["deleted"] is True
    (ws / "dir" / "sub").mkdir(parents=True)
    (ws / "dir" / "sub" / "x.txt").write_text("x", encoding="utf-8")
    with pytest.raises(AutomataToolError) as non_recursive:
        call("delete", {"path": "dir", "recursive": False})
    assert non_recursive.value.code == "tool.failed"
    assert (
        as_dict(call("delete", {"path": "dir", "recursive": True}))["deleted"] is True
    )
    with pytest.raises(AutomataToolError) as outside:
        call("read", {"path": "../outside.txt", "offset": 0, "limit": 10})
    assert outside.value.code == "path.outside_workspace"
    with pytest.raises(AutomataToolError) as absolute:
        call("write", {"path": "/etc/passwd", "content": "x"})
    assert absolute.value.code == "path.invalid"
    with pytest.raises(AutomataToolError) as missing:
        call("stat", {"path": "missing.txt"})
    assert missing.value.code == "path.not_found"
    with pytest.raises(AutomataToolError) as edit_missing:
        call("edit", {"path": "missing.txt", "old": "a", "new": "b"})
    assert edit_missing.value.code == "path.not_found"
