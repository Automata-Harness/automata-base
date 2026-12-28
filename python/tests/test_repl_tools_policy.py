# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: TC002, TC003
"""Declarative REPL-Tool bash replacements and generated gitignore entries."""

from __future__ import annotations

from pathlib import Path

import pytest
from automata_runtime.repl_tools_generation import _parse_manifest
from automata_runtime.repl_tools_ignore import sync_repl_tool_gitignore
from automata_runtime.shell_policy import (
    bash_replacements,
    replacement_refusal,
)
from automata_runtime.terminal_host import TerminalHost

MANIFEST = """[package]
name = "demo"
namespace = "demo"
version = "0.1.0"
description = "Demo declarations."
gitignore = [".automata/cache/demo", ".automata/state.json"]

[tools.status]
entry = "demo:status"
description = "Status through Python."
deny_bash = [["git", "status"], ["tool", "show"]]
"""

MODULE = """def status() -> str:
    return "ok"
"""


def write_package(root: Path, manifest: str = MANIFEST) -> Path:
    directory = root / ".automata" / "tools" / "demo"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "tool.toml").write_text(manifest, encoding="utf-8")
    (directory / "demo.py").write_text(MODULE, encoding="utf-8")
    return directory


def test_manifest_parses_tool_commands_and_package_paths(tmp_path: Path) -> None:
    directory = write_package(tmp_path)
    descriptor = _parse_manifest(directory)
    assert descriptor["gitignore"] == [
        ".automata/cache/demo",
        ".automata/state.json",
    ]
    tools = descriptor["tools"]
    assert isinstance(tools, list)
    assert tools[0]["deny_bash"] == [
        ["git", "status"],
        ["tool", "show"],
    ]


def test_bash_replacement_names_exact_tool_and_requires_it_active() -> None:
    descriptor = {
        "namespace": "demo",
        "tools": [
            {
                "name": "status",
                "deny_bash": [["git", "status"], ["tool", "show", "one"]],
            },
            {"name": "other", "deny_bash": [["git", "status"]]},
        ],
    }
    active = {"automata.demo.status"}
    rules = bash_replacements([descriptor], active)
    refusal = replacement_refusal(["/usr/bin/git", "status", "--short"], rules)
    assert refusal is not None
    assert "automata.demo.status(...)" in refusal
    assert "automata.demo" not in refusal.replace("automata.demo.status", "")
    assert replacement_refusal(["git", "log"], rules) is None
    assert replacement_refusal(["git", "status"], ()) is None


def test_gitignore_includes_all_manifests_and_removes_stale_entries(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("AUTOMATA_HOME", str(home))
    bundled = tmp_path / "bundled"
    bundled.mkdir()
    workspace = tmp_path / "workspace"
    write_package(workspace)
    target = workspace / ".automata" / ".gitignore"
    target.write_text("# custom\n/keep\n", encoding="utf-8")

    assert sync_repl_tool_gitignore(workspace, bundled)
    content = target.read_text(encoding="utf-8")
    assert "/cache/demo" in content
    assert "/state.json" in content
    assert "# custom\n/keep" in content
    assert "BEGIN automata generated" in content

    directory = write_package(
        workspace,
        MANIFEST.replace(
            'gitignore = [".automata/cache/demo", ".automata/state.json"]',
            'gitignore = [".automata/next"]',
        ),
    )
    assert directory.is_dir()
    assert sync_repl_tool_gitignore(workspace, bundled)
    changed = target.read_text(encoding="utf-8")
    assert "/next" in changed
    assert "/cache/demo" not in changed
    assert "/state.json" not in changed
    assert "# custom\n/keep" in changed
    assert not sync_repl_tool_gitignore(workspace, bundled)


def test_host_refuses_banned_argv_and_keeps_ignore_when_tool_disabled(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("AUTOMATA_HOME", str(home))
    bundled = tmp_path / "bundled"
    bundled.mkdir()
    workspace = tmp_path / "workspace"
    write_package(workspace)
    host = TerminalHost(
        workspace,
        state_dir=tmp_path / "state",
        bundled_tools=bundled,
        yield_ms=0,
    )
    refusal = host._repl_tool_bash_refusal(["git", "status"])
    assert refusal is not None
    assert "automata.demo.status(...)" in refusal
    assert "/cache/demo" in (workspace / ".automata" / ".gitignore").read_text(
        encoding="utf-8"
    )

    host.set_repl_tools_allowed({"automata.demo.other"})
    assert host._repl_tool_bash_refusal(["git", "status"]) is None
    assert "/cache/demo" in (workspace / ".automata" / ".gitignore").read_text(
        encoding="utf-8"
    )
