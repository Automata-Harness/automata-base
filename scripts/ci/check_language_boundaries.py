#!/usr/bin/env python3
"""Audit the 14 single-package repository layout and dependency boundaries."""

from __future__ import annotations

import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]
CARGO_REPOS = [
    "replen-daemon",
    "replen-ui-web",
    "replen-tui-lib",
    "replen-gui-lib",
    "replen-cli",
    "replend",
    "replen-web",
    "replen-tui",
    "replen-tui-mcp",
    "replen-gui",
    "replen-coord",
    "replen-bench",
    "replen-sandbox-exec",
]
OTHER_SUBMODULES = [
    "plugins/sdk",
    "plugins/goal",
    "plugins/todo",
    "plugins/ui-panels",
    "repl-tools/git",
    "repl-tools/knowledge",
    "repl-tools/todo",
    "repl-tools/workspace",
]
SUBMODULE_PATHS = [f"components/{name}" for name in CARGO_REPOS] + OTHER_SUBMODULES
LIBRARIES = {
    "replen-base",
    "replen-daemon",
    "replen-ui-web",
    "replen-tui-lib",
    "replen-gui-lib",
}
BINARIES = {
    "replen-cli",
    "replend",
    "replen-web",
    "replen-tui",
    "replen-tui-mcp",
    "replen-gui",
    "replen-coord",
    "replen-bench",
    "replen-sandbox-exec",
}
PUBLISHED = {"replen-base", "replen-daemon"}
OLD_BASE_CRATES = {
    "replen-core",
    "replen-errors",
    "replen-events",
    "replen-policy",
    "replen-workspace",
    "replen-instructions",
    "replen-plan",
    "replen-config",
    "replen-permissions",
    "replen-secrets",
    "replen-sandbox",
    "replen-net",
    "replen-mcp",
    "replen-repl-mcp",
    "replen-store",
    "replen-session",
    "replen-budget",
    "replen-telemetry",
    "replen-git",
    "replen-merge",
    "replen-scheduler",
    "replen-graph",
    "replen-extract",
    "replen-index",
    "replen-scip",
    "replen-docs",
    "replen-resolve",
    "replen-canvas",
    "replen-labels",
    "replen-vault",
    "replen-embed",
    "replen-knowledge",
    "replen-research",
    "replen-bridge",
    "replen-coverage",
    "replen-kernel",
    "replen-pybindings",
    "replen-agent",
    "replen-context",
    "replen-provider",
    "replen-routing",
    "replen-evals",
    "replen-workflow-host",
    "replen-orchestrator",
    "replen-decide",
    "replen-roles",
    "replen-questions",
    "replen-delegates",
    "replen-tools",
    "replen-shell",
    "replen-lsp",
    "replen-vault-tools",
    "replen-plugins",
    "replen-addons",
    "replen-wasm",
    "replen-repl-tools",
    "replen-skills",
    "replen-agent-skills",
    "replen-proto",
    "replen-client",
    "replen-app",
    "replen-testkit",
    "replen-ui",
}


def dependencies(manifest: pathlib.Path) -> dict[str, object]:
    """Return all dependency declarations from a manifest."""
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    result: dict[str, object] = {}
    for section in ("dependencies", "dev-dependencies", "build-dependencies"):
        result.update(data.get(section, {}))
    return result


def check_submodules(root: pathlib.Path) -> list[str]:
    problems: list[str] = []
    modules = root / ".gitmodules"
    if not modules.is_file():
        return [".gitmodules missing"]
    text = modules.read_text(encoding="utf-8")
    paths = re.findall(r"^\s*path = (.+)$", text, re.MULTILINE)
    if paths != SUBMODULE_PATHS:
        problems.append(f".gitmodules paths differ: {paths}")
    if "branch = dev" not in text:
        problems.append(".gitmodules must set branch = dev")
    if re.search(r"url = (?:https?://|git@)", text):
        problems.append(".gitmodules must use relative URLs")
    nested = [
        path
        for path in root.rglob(".gitmodules")
        if path != modules and ".git" not in path.parts
    ]
    if nested:
        problems.append(f"nested .gitmodules files are forbidden: {nested}")
    for rel in SUBMODULE_PATHS:
        if not (root / rel).exists():
            problems.append(f"submodule missing: {rel}")
    return problems


def check_root_package(root: pathlib.Path) -> list[str]:
    problems: list[str] = []
    manifest = root / "Cargo.toml"
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    package = data.get("package", {})
    if package.get("name") != "replen-base":
        problems.append("root Cargo.toml package must be replen-base")
    if "workspace" in data:
        problems.append("root Cargo.toml must not be a multi-crate workspace")
    if package.get("publish") is not True:
        problems.append("replen-base must have publish = true")
    features = data.get("features", {})
    for feature in ("ui", "mcp", "full"):
        if feature not in features:
            problems.append(f"replen-base feature missing: {feature}")
    targets = data.get("bin", [])
    if targets:
        problems.append("replen-base library package must not declare a binary target")
    for name in ("src/lib.rs",):
        if not (root / name).is_file():
            problems.append(f"missing root package file: {name}")
    old_crates = root / "crates"
    if old_crates.exists():
        problems.append("old multi-crate crates/ directory must not exist in root")
    nested = [
        path.relative_to(root).as_posix()
        for path in root.rglob("Cargo.toml")
        if path != manifest
        and "target" not in path.parts
        and ".git" not in path.parts
        and "components" not in path.relative_to(root).parts
    ]
    if nested:
        problems.append(f"nested Cargo manifests forbidden in root: {nested}")
    for duplicate in (
        "components/base",
        "components/daemon",
        "components/tui",
        "components/gui",
    ):
        if (root / duplicate).exists():
            problems.append(f"old component workspace path remains: {duplicate}")
    return problems


def check_component(root: pathlib.Path, name: str) -> list[str]:
    problems: list[str] = []
    repo = root / "components" / name
    manifest = repo / "Cargo.toml"
    if not manifest.is_file():
        problems.append(f"{name}: Cargo.toml missing")
        return problems
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    package = data.get("package", {})
    if package.get("name") != name:
        problems.append(f"{name}: package name is {package.get('name')!r}")
    expected = name in PUBLISHED
    if package.get("publish") is not expected:
        problems.append(f"{name}: publish must be {expected}")
    if "workspace" in data:
        problems.append(f"{name}: component manifest must not declare a workspace")
    nested = [
        path.relative_to(repo).as_posix()
        for path in repo.rglob("Cargo.toml")
        if path != manifest and "target" not in path.parts and ".git" not in path.parts
    ]
    if nested:
        problems.append(f"{name}: nested Cargo manifests forbidden: {nested}")
    bins = data.get("bin", [])
    if name in LIBRARIES:
        if bins:
            problems.append(f"{name}: library package must not declare bin targets")
        if not any(
            target == "lib" or name == target for target in []
        ) and "[lib]" not in manifest.read_text(encoding="utf-8"):
            # A library crate may rely on src/lib.rs without [lib]; still require it.
            if not (repo / "src/lib.rs").is_file():
                problems.append(f"{name}: library package has no src/lib.rs")
    if name in BINARIES:
        if len(bins) != 1:
            problems.append(f"{name}: binary package must declare exactly one [[bin]]")
        if (repo / "src/lib.rs").is_file():
            problems.append(f"{name}: binary package must not contain src/lib.rs")
        if "[lib]" in manifest.read_text(encoding="utf-8"):
            problems.append(f"{name}: binary package must not declare [lib]")
    deps = dependencies(manifest)
    for dep, spec in deps.items():
        if dep in OLD_BASE_CRATES:
            problems.append(f"{name}: depends on superseded base crate {dep}")
        allowed_internal = {
            "replen-base",
            "replen-daemon",
        }
        if name in {"replen-tui", "replen-tui-mcp"}:
            allowed_internal.add("replen-tui-lib")
        if name == "replen-gui":
            allowed_internal.add("replen-gui-lib")
        if dep in allowed_internal and dep != name:
            if not isinstance(spec, dict):
                problems.append(f"{name}: {dep} dependency must use path and version")
                continue
            if "git" in spec:
                problems.append(f"{name}: {dep} must not use a git dependency")
            path = spec.get("path")
            if not isinstance(path, str) or not path.startswith("../replen-"):
                problems.append(
                    f"{name}: {dep} path dependency must be sibling ../replen-*"
                )
            if "version" not in spec:
                problems.append(f"{name}: {dep} path dependency needs a version")
        elif dep.startswith("replen-") and dep != name:
            problems.append(f"{name}: unexpected internal dependency {dep}")
        if isinstance(spec, dict) and "git" in spec:
            problems.append(f"{name}: git dependency forbidden: {dep}")
    if name == "replen-sandbox-exec":
        data2 = tomllib.loads(manifest.read_text(encoding="utf-8"))
        if data2.get("dependencies"):
            problems.append("replen-sandbox-exec must have zero runtime dependencies")
    return problems


def check_root(root: pathlib.Path) -> list[str]:
    """Check the 14-repository layout, submodules and dependency boundaries."""
    problems = check_submodules(root) + check_root_package(root)
    cargo_dirs = {
        path.name for path in (root / "components").glob("replen-*") if path.is_dir()
    }
    expected_dirs = set(CARGO_REPOS) | {"replen-base"}
    # components/replen-base may be a symlink to the root package for sibling path deps.
    if cargo_dirs - expected_dirs:
        problems.append(
            f"unexpected component repositories: {sorted(cargo_dirs - expected_dirs)}"
        )
    for name in CARGO_REPOS:
        problems.extend(check_component(root, name))
    link = root / "components" / "replen-base"
    if link.exists() and link.resolve() != root.resolve():
        problems.append("components/replen-base symlink must point to the root package")
    return problems


def main() -> int:
    """Run the layout and dependency boundary audit."""
    problems = check_root(ROOT)
    if problems:
        for problem in problems:
            print(f"boundaries: {problem}", file=sys.stderr)
        return 1
    print("boundaries: 14 single-package repositories and boundaries are clean")
    return 0


if __name__ == "__main__":
    sys.exit(main())
