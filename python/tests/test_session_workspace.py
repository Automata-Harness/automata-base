"""Workspace REPL-Tool: registry validation, init and path attribution."""

from __future__ import annotations

import json
from pathlib import Path
from typing import cast

import pytest
from automata_runtime.namespace import new_namespace
from automata_runtime.repl_tools import ToolsRoot, install

TOOLS = (
    "info",
    "validate",
    "list_projects",
    "show_project",
    "resolve_path",
    "init",
    "add_project",
    "update_project",
    "remove_project",
)
PACKAGE = (
    Path(__file__).resolve().parents[2] / "extensions" / "repl-tools" / "workspace"
)


def _descriptor() -> str:
    return json.dumps(
        [
            {
                "name": "workspace",
                "namespace": "workspace",
                "description": "workspace management",
                "directory": str(PACKAGE),
                "permissions": {
                    "filesystem": [{"access": "write", "path": "."}],
                    "network": False,
                    "subprocess": False,
                },
                "tools": [
                    {
                        "name": name,
                        "module": "workspace_tool",
                        "attribute": name,
                        "description": name,
                    }
                    for name in TOOLS
                ],
            }
        ]
    )


@pytest.fixture
def ws(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> tuple[ToolsRoot, Path]:
    root = tmp_path / "ws"
    root.mkdir()
    (root / "alpha").mkdir()
    (root / "alpha" / "inner").mkdir()
    monkeypatch.chdir(root)
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", _descriptor())
    return cast("ToolsRoot", new_namespace()["tools"]), root


def test_init_is_idempotent_and_add_update_remove_projects(
    ws: tuple[ToolsRoot, Path],
) -> None:
    tools, root = ws
    first = tools.workspace.init()
    assert first["created"]
    assert (root / ".automata/vault/public").is_dir()
    second = tools.workspace.init()
    assert second["created"] == []
    added = tools.workspace.add_project(
        "alpha",
        "Alpha",
        "alpha",
        ["rust", "python"],
        ignore=["target/**"],
    )
    assert added["source"] == ".automata/projects/alpha.toml"
    inner = tools.workspace.add_project(
        "inner", "Inner", "alpha/inner", ["rust"], parent="alpha"
    )
    assert inner["parent"] == "alpha"
    shown = tools.workspace.show_project("inner")
    assert shown["languages"] == ["rust"]
    assert tools.workspace.resolve_path("alpha/inner/src/lib.rs")["project"] == "inner"
    assert tools.workspace.resolve_path("alpha/top.txt")["project"] == "alpha"
    assert tools.workspace.resolve_path("other.txt")["project"] is None
    updated = tools.workspace.update_project(
        "alpha",
        name="Alpha Two",
        default_branch="main",
        ignore=["target/**", "dist/**"],
    )
    assert updated["name"] == "Alpha Two"
    assert "dist/**" in updated["ignore"]
    with pytest.raises(Exception, match="unknown project"):
        tools.workspace.update_project("alpha", depends_on=["missing"])
    with pytest.raises(Exception, match="cannot depend on itself"):
        tools.workspace.update_project("alpha", depends_on=["alpha"])
    removed = tools.workspace.remove_project("inner")
    assert removed["removed"] == "inner"
    assert not (root / ".automata/projects/inner.toml").exists()
    listing = tools.workspace.list_projects()
    assert [project["id"] for project in listing["projects"]] == ["alpha"]
    report = tools.workspace.validate()
    assert report["valid"] is True
    assert tools.workspace.info()["registry"]["project_count"] == 1


def test_inline_manifest_update_and_remove_preserve_other_text(
    ws: tuple[ToolsRoot, Path],
) -> None:
    tools, root = ws
    manifest = root / ".automata/projects.toml"
    manifest.parent.mkdir(parents=True)
    manifest.write_text(
        '# keep this header\nversion = "1.0"\n\n'
        '[[project]]\nid = "alpha"\nname = "Alpha"\nroot = "alpha"\n'
        'languages = ["rust"]\n\n'
        '[[project]]\nid = "beta"\nname = "Beta"\nroot = "alpha/inner"\n'
        'parent = "alpha"\nlanguages = ["python"]\n\n# tail comment\n',
        encoding="utf-8",
    )
    updated = tools.workspace.update_project("beta", name="Beta Two")
    assert updated["name"] == "Beta Two"
    text = manifest.read_text(encoding="utf-8")
    assert text.startswith("# keep this header")
    assert "# tail comment" in text
    assert 'name = "Beta Two"' in text
    tools.workspace.remove_project("beta")
    text = manifest.read_text(encoding="utf-8")
    assert "# keep this header" in text
    assert "# tail comment" in text
    assert "Beta Two" not in text
    assert tools.workspace.validate()["valid"] is True


def test_validation_reports_unknown_keys_duplicates_cycles_and_escape(
    ws: tuple[ToolsRoot, Path],
) -> None:
    tools, root = ws
    manifest = root / ".automata/projects.toml"
    manifest.parent.mkdir(parents=True)
    manifest.write_text(
        'version = "1.0"\n\n[[project]]\nid = "alpha"\nname = "Alpha"\n'
        'root = "alpha"\nlanguages = ["rust"]\n'
        "unknown = true\n",
        encoding="utf-8",
    )
    report = tools.workspace.validate()
    assert report["valid"] is False
    assert "unknown key" in report["errors"][0]["message"]
    with pytest.raises(Exception, match="unknown key"):
        tools.workspace.list_projects()
    manifest.write_text(
        'version = "1.0"\n\n[[project]]\nid = "alpha"\nname = "Alpha"\n'
        'root = "alpha"\nlanguages = ["rust"]\n\n[[project]]\nid = "alpha"\n'
        'name = "Again"\nroot = "alpha/inner"\nparent = "alpha"\n'
        'languages = ["rust"]\n',
        encoding="utf-8",
    )
    assert "declared twice" in tools.workspace.validate()["errors"][0]["message"]
    manifest.write_text(
        'version = "1.0"\n\n[[project]]\nid = "alpha"\nname = "Alpha"\n'
        'root = "alpha"\nlanguages = ["rust"]\ndepends_on = ["alpha"]\n',
        encoding="utf-8",
    )
    assert (
        "cannot depend on itself" in tools.workspace.validate()["errors"][0]["message"]
    )
    manifest.write_text(
        'version = "1.0"\n\n[[project]]\nid = "alpha"\nname = "Alpha"\n'
        'root = "alpha"\nlanguages = ["rust"]\n',
        encoding="utf-8",
    )
    with pytest.raises(Exception, match="outside the workspace"):
        tools.workspace.add_project("escape", "Escape", "../outside", ["rust"])
    with pytest.raises(Exception, match="does not exist"):
        tools.workspace.add_project("missing", "Missing", "missing-dir", ["rust"])
    with pytest.raises(Exception, match="unknown parent"):
        tools.workspace.add_project(
            "kid", "Kid", "alpha/inner", ["rust"], parent="nope"
        )


def test_bundled_discovery_finds_workspace(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    monkeypatch.setenv("AUTOMATA_BUNDLED_TOOLS", str(PACKAGE.parent))
    monkeypatch.chdir(tmp_path)
    root = install()
    assert "workspace" in root.namespaces
    assert callable(root.workspace.info)
