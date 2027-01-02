# SPDX-License-Identifier: MIT OR Apache-2.0
"""Harness scenarios: git.changes -> knowledge.affected_tests through runtime."""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

import pytest

WORKSPACE = Path(__file__).resolve().parents[3]
GIT_PACKAGE = WORKSPACE / "replen-tool-git"
KNOWLEDGE_PACKAGE = WORKSPACE / "replen-tool-knowledge"

CALC = """def parse(value):
    return _normalize(value)

def _normalize(value):
    return value.strip()

def wrapper(value):
    return parse(value)

def other():
    return 1
"""

TEST_CALC = """from pkg.calc import other, parse, wrapper

def helper(value):
    return wrapper(value)

def test_direct():
    assert parse("x")

def test_transitive():
    assert helper("x")

def test_unrelated():
    assert other() == 1
"""

TEST_PLAIN = """def test_plain():
    pass
"""


def _git(repo: Path, *args: str) -> str:
    env = os.environ.copy()
    env.update(
        {
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_CONFIG_SYSTEM": "/dev/null",
            "GIT_AUTHOR_NAME": "Harness",
            "GIT_AUTHOR_EMAIL": "harness@example.invalid",
            "GIT_COMMITTER_NAME": "Harness",
            "GIT_COMMITTER_EMAIL": "harness@example.invalid",
        }
    )
    result = subprocess.run(
        ["git", *args],
        cwd=repo,
        env=env,
        check=True,
        capture_output=True,
        text=True,
    )
    return result.stdout


def _write(repo: Path, rel: str, text: str) -> None:
    path = repo / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _commit(repo: Path, message: str) -> None:
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", message)


def _descriptor() -> str:
    return json.dumps(
        [
            {
                "name": "git",
                "namespace": "git",
                "directory": str(GIT_PACKAGE),
                "permissions": {
                    # The runtime audit treats subprocess pipe FDs as workspace
                    # relative paths, so this harness descriptor grants write ".";
                    # the git tool manifest itself grants only .git and worktrees.
                    "filesystem": [
                        {"access": "read", "path": "."},
                        {"access": "write", "path": "."},
                    ],
                    "network": False,
                    "subprocess": True,
                },
                "tools": [
                    {
                        "name": "changes",
                        "module": "git_tool",
                        "attribute": "changes",
                        "description": "structured diff changes",
                    }
                ],
            },
            {
                "name": "knowledge",
                "namespace": "knowledge",
                "directory": str(KNOWLEDGE_PACKAGE),
                "permissions": {
                    "filesystem": [
                        {"access": "read", "path": "."},
                        {"access": "write", "path": ".replen/knowledge"},
                    ],
                    "network": False,
                    "subprocess": False,
                },
                "tools": [
                    {
                        "name": "refresh",
                        "module": "knowledge",
                        "attribute": "refresh",
                        "description": "refresh index",
                    },
                    {
                        "name": "affected_tests",
                        "module": "knowledge",
                        "attribute": "affected_tests",
                        "description": "select affected tests",
                    },
                ],
            },
        ]
    )


def _make_repo(tmp_path: Path) -> Path:
    repo = tmp_path / "workspace"
    repo.mkdir()
    _git(repo, "init", "-q", "-b", "main")
    _git(repo, "config", "user.name", "Harness")
    _git(repo, "config", "user.email", "harness@example.invalid")
    _write(repo, "pkg/__init__.py", "")
    _write(repo, "pkg/calc.py", CALC)
    _write(repo, "tests/test_calc.py", TEST_CALC)
    _write(repo, "tests/test_plain.py", TEST_PLAIN)
    _write(repo, "settings.toml", "value = 1\n")
    _commit(repo, "base")
    return repo


def test_harness_selects_changed_added_and_unattributed_tests(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from replen_runtime.repl_tools import install

    repo = _make_repo(tmp_path)
    _git(repo, "checkout", "-q", "-b", "feature")
    modified = CALC.replace(
        "return _normalize(value)", "return _normalize(value).strip()"
    )
    _write(repo, "pkg/calc.py", modified)
    _write(repo, "tests/test_new.py", "def test_new():\n    assert True\n")
    _commit(repo, "feature change")
    (repo / ".replen" / "knowledge").mkdir(parents=True, exist_ok=True)
    monkeypatch.chdir(repo)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    monkeypatch.setenv("REPLEN_REPL_TOOLS", _descriptor())
    root = install()
    changes = root.git.changes(from_rev="main", to_rev="feature")
    assert changes["merge_base"] is not None
    assert any(item["path"] == "pkg/calc.py" for item in changes["changes"])
    refreshed = root.knowledge.refresh()
    assert refreshed["ok"] is True
    answer = root.knowledge.affected_tests(changes=changes["changes"])
    assert answer["ok"] is True
    assert (
        answer["claim"] == "A subset for iteration; the merge gate runs the full suite."
    )
    assert answer["fallback"]["full_suite"] is False
    changed_names = [row["name"] for row in answer["changed_symbols"]]
    assert changed_names == ["parse", "test_new"]
    assert [row["name"] for row in answer["direct"]] == ["test_direct"]
    assert [row["name"] for row in answer["transitive"]] == ["test_transitive"]
    assert [row["name"] for row in answer["added_tests"]] == ["test_new"]
    assert [row["name"] for row in answer["unattributed"]] == ["test_plain"]
    assert answer["envelope"]["suite"] == 5
    assert answer["envelope"]["selected"] == 4


def test_harness_falls_back_for_config_changes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from replen_runtime.repl_tools import install

    repo = _make_repo(tmp_path)
    _git(repo, "checkout", "-q", "-b", "config-change")
    _write(repo, "settings.toml", "value = 2\n")
    _commit(repo, "config change")
    (repo / ".replen" / "knowledge").mkdir(parents=True, exist_ok=True)
    monkeypatch.chdir(repo)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    monkeypatch.setenv("REPLEN_REPL_TOOLS", _descriptor())
    root = install()
    changes = root.git.changes(from_rev="main", to_rev="config-change")
    assert [item["path"] for item in changes["changes"]] == ["settings.toml"]
    root.knowledge.refresh()
    answer = root.knowledge.affected_tests(changes=changes["changes"])
    assert answer["fallback"]["full_suite"] is True
    assert "data_file" in answer["fallback"]["reasons"]
    assert any(row["kind"] == "data_file" for row in answer["unknown"])
