#!/usr/bin/env python3
"""Cross-component contract checks for plugins and REPL-Tools."""

from __future__ import annotations

import ast
import pathlib
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]
SURFACES = {"tui", "web", "gui"}
# Bundled plugins carry their canonical runtime names, which differ from the
# legacy submodule directory names kept for pin compatibility.
CANONICAL_PLUGIN_NAMES = {
    "goal": "replen-goal",
    "todo": "replen-todo",
    "ui-panels": "replen-ui",
}


def parse_targets(value: object) -> list[str] | None:
    """Return the manifest target list, or None when malformed."""
    if value == "all":
        return sorted(SURFACES)
    if not isinstance(value, list) or not value:
        return None
    if any(not isinstance(item, str) or item not in SURFACES for item in value):
        return None
    if len(set(value)) != len(value):
        return None
    return list(value)


def resolve_entry(package: pathlib.Path, entry: str) -> str | None:
    """Resolve module:attribute in a REPL-Tool package, returning an error."""
    module, _, attribute = entry.partition(":")
    if not module or not attribute:
        return f"entry {entry!r} is not module:attribute"
    source = package / f"{module}.py"
    if not source.is_file():
        source = package / module / "__init__.py"
    if not source.is_file():
        return f"entry module {module!r} does not resolve in {package.name}"
    try:
        tree = ast.parse(source.read_text(encoding="utf-8"))
    except SyntaxError as error:
        return f"entry module {source.name} is not valid Python: {error}"
    names = {
        node.name
        for node in tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
    }
    if attribute not in names:
        return f"entry {attribute!r} is not defined in {source.name}"
    return None


def expected_plugin_name(directory_name: str) -> str:
    """Return the manifest name a pinned plugin directory must declare."""
    return CANONICAL_PLUGIN_NAMES.get(directory_name, directory_name)


def check_plugin(path: pathlib.Path, directory_name: str) -> list[str]:
    """Validate one plugin.toml contract."""
    problems: list[str] = []
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    expected = expected_plugin_name(directory_name)
    if data.get("name") != expected:
        problems.append(f"{path.parent.name}: name must be {expected!r}")
    for key in ("version", "entry"):
        if not isinstance(data.get(key), str) or not data[key].strip():
            problems.append(f"{path.parent.name}: missing non-empty {key}")
    targets = parse_targets(data.get("targets", "all"))
    if targets is None:
        problems.append(f"{path.parent.name}: invalid targets")
    if not isinstance(data.get("capabilities", []), list):
        problems.append(f"{path.parent.name}: capabilities must be an array")
    return problems


def check_tool(path: pathlib.Path, directory_name: str) -> list[str]:
    """Validate one tool.toml package contract."""
    problems: list[str] = []
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    package = data.get("package", {})
    if package.get("name") != directory_name:
        problems.append(f"{directory_name}: package name must match directory")
    tools = data.get("tools", {})
    if not isinstance(tools, dict) or not tools:
        problems.append(f"{directory_name}: tools table is empty")
        return problems
    for tool_name, tool in tools.items():
        if not isinstance(tool, dict):
            problems.append(f"{directory_name}: tool {tool_name} is not a table")
            continue
        error = resolve_entry(path.parent, str(tool.get("entry", "")))
        if error:
            problems.append(f"{directory_name}: {tool_name}: {error}")
        if not str(tool.get("description", "")).strip():
            problems.append(f"{directory_name}: {tool_name}: description required")
    permissions = data.get("permissions", {})
    for grant in permissions.get("filesystem", []):
        if (
            not isinstance(grant, str)
            or not grant.startswith(("read:", "write:"))
            or ".." in grant
        ):
            problems.append(f"{directory_name}: invalid filesystem need {grant!r}")
    return problems


def check_root(root: pathlib.Path) -> list[str]:
    """Check all pinned plugin and REPL-Tool submodules."""
    problems: list[str] = []
    for directory in sorted((root / "plugins").iterdir()):
        manifest = directory / "plugin.toml"
        if manifest.is_file():
            problems.extend(check_plugin(manifest, directory.name))
    for directory in sorted((root / "repl-tools").iterdir()):
        manifest = directory / "tool.toml"
        if manifest.is_file():
            problems.extend(check_tool(manifest, directory.name))
    return problems


def main() -> int:
    """Run the cross-component contract checks."""
    problems = check_root(ROOT)
    if problems:
        for problem in problems:
            print(f"contracts: {problem}", file=sys.stderr)
        return 1
    print("contracts: plugin and REPL-Tool manifests resolve")
    return 0


if __name__ == "__main__":
    sys.exit(main())
