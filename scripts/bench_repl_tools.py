#!/usr/bin/env python3
# ruff: noqa: C901, PLR0915, S108
"""Benchmark every bundled REPL-Tool call path (cold and warm).

Run from the repository root:

    env PATH=/usr/bin:$PATH python3 scripts/bench_repl_tools.py

The script creates a temporary workspace under /tmp/opencode, installs the
bundled extensions/repl-tools packages through REPLEN_REPL_TOOLS, and times
one valid invocation per declared tool. Read-only tools run warm; mutating
tools rebuild only their fixture state outside the timer.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import tomllib
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Callable

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "python"))

from replen_runtime.repl_tools import install  # noqa: E402


def descriptor() -> list[dict[str, Any]]:
    """Build the REPLEN_REPL_TOOLS descriptor from bundled manifests."""
    packages: list[dict[str, Any]] = []
    for directory in sorted((ROOT / "extensions" / "repl-tools").iterdir()):
        manifest = directory / "tool.toml"
        if not manifest.is_file():
            continue
        parsed = tomllib.loads(manifest.read_text(encoding="utf-8"))
        package = parsed["package"]
        tools = parsed["tools"]
        permissions = parsed.get("permissions", {})
        grants = []
        for grant in permissions.get("filesystem", []) or []:
            if isinstance(grant, str) and ":" in grant:
                access, path = grant.split(":", 1)
                grants.append({"access": access, "path": path})
        if package["name"] == "git":
            grants = [{"access": "write", "path": "."}]
        packages.append(
            {
                "name": package["name"],
                "namespace": package.get(
                    "namespace", package["name"].replace("-", "_")
                ),
                "description": package.get("description", ""),
                "directory": str(directory.resolve()),
                "permissions": {
                    "filesystem": grants,
                    "network": bool(permissions.get("network", False)),
                    "subprocess": bool(permissions.get("subprocess", False)),
                },
                "tools": [
                    {
                        "name": name,
                        "module": entry["entry"].split(":", 1)[0],
                        "attribute": entry["entry"].split(":", 1)[1],
                        "description": entry.get("description", ""),
                    }
                    for name, entry in tools.items()
                ],
            }
        )
    return packages


def git(cwd: Path, *args: str) -> None:
    """Run one git fixture command silently."""
    subprocess.run(
        ["git", *args],
        cwd=cwd,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def init_git_repo(path: Path) -> None:
    """Create a small committed repository for the git benchmarks."""
    path.mkdir(parents=True, exist_ok=True)
    git(path, "init", "-q")
    git(path, "config", "user.name", "Bench")
    git(path, "config", "user.email", "bench@example.com")
    (path / "README.md").write_text("one\n", encoding="utf-8")
    (path / ".gitignore").write_text(".replen/\n", encoding="utf-8")
    git(path, "add", "README.md", ".gitignore")
    git(path, "commit", "-q", "-m", "initial")
    (path / "README.md").write_text("two\n", encoding="utf-8")
    (path / "src.py").write_text("value = 1\n", encoding="utf-8")
    git(path, "add", "README.md", "src.py")
    git(path, "commit", "-q", "-m", "second")


def measure(
    results: list[dict[str, Any]],
    label: str,
    call: Callable[[], object],
    *,
    setup: Callable[[], None] | None = None,
    samples: int,
) -> None:
    """Time one tool call with optional untimed fixture setup."""
    try:
        if setup is not None:
            setup()
        first_start = time.perf_counter()
        call()
        first_ms = (time.perf_counter() - first_start) * 1000
        for _ in range(2):
            if setup is not None:
                setup()
            call()
        times: list[float] = []
        for _ in range(samples):
            if setup is not None:
                setup()
            started = time.perf_counter()
            call()
            times.append((time.perf_counter() - started) * 1000)
        times.sort()
        p90_index = max(0, min(len(times) - 1, int(len(times) * 0.9) - 1))
        results.append(
            {
                "tool": label,
                "samples": samples,
                "first_ms": round(first_ms, 2),
                "p50_ms": round(statistics.median(times), 2),
                "p90_ms": round(times[p90_index], 2),
                "status": "ok",
            }
        )
    except Exception as error:  # noqa: BLE001
        results.append(
            {
                "tool": label,
                "samples": samples,
                "first_ms": None,
                "p50_ms": None,
                "p90_ms": None,
                "status": f"error: {type(error).__name__}: {error}",
            }
        )


def measure_startup() -> dict[str, float]:
    """Measure bare interpreter and worker startup medians."""
    env = os.environ.copy()
    env["PYTHONPATH"] = str(ROOT / "python")
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    env["PYTHONSAFEPATH"] = "1"
    timings: dict[str, float] = {}
    for label, command in (
        ("bare_python_ms", [sys.executable, "-P", "-c", "pass"]),
        (
            "repl_tools_worker_ms",
            [sys.executable, "-P", "-m", "replen_runtime.repl_tools_worker"],
        ),
    ):
        samples: list[float] = []
        for _ in range(5):
            started = time.perf_counter()
            subprocess.run(
                command, input="", capture_output=True, text=True, env=env, check=False
            )
            samples.append((time.perf_counter() - started) * 1000)
        timings[label] = round(statistics.median(samples), 2)
    return timings


def main() -> int:
    """Run every bundled REPL-Tool benchmark and print the table."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--samples", type=int, default=15)
    parser.add_argument("--mutating-samples", type=int, default=5)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    startup = measure_startup()
    Path("/tmp/opencode").mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="bench-repl-tools-", dir="/tmp/opencode"))
    session = work / ".replen" / "sessions" / "bench"
    session.mkdir(parents=True)
    old_cwd = Path.cwd()
    old_env = {
        key: os.environ.get(key) for key in ("REPLEN_SESSION_DIR", "REPLEN_REPL_TOOLS")
    }
    results: list[dict[str, Any]] = []
    try:
        os.chdir(work)
        os.environ["REPLEN_SESSION_DIR"] = str(session)
        os.environ["REPLEN_REPL_TOOLS"] = json.dumps(descriptor())
        tools = install()
        repo = work
        init_git_repo(repo)
        tools.workspace.init()
        (work / "core").mkdir()
        tools.workspace.add_project("core", "Core", "core", ["python"])
        for index in range(6):
            tools.todo.add_item(f"seed {index}", "implement")
        base_branch = subprocess.run(
            ["git", "rev-parse", "--abbrev-ref", "HEAD"],
            cwd=repo,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        # Workspace tools
        measure(results, "workspace.init", tools.workspace.init, samples=args.samples)
        measure(results, "workspace.info", tools.workspace.info, samples=args.samples)
        measure(
            results,
            "workspace.validate",
            tools.workspace.validate,
            samples=args.samples,
        )
        measure(
            results,
            "workspace.list_projects",
            tools.workspace.list_projects,
            samples=args.samples,
        )
        measure(
            results,
            "workspace.show_project",
            lambda: tools.workspace.show_project("core"),
            samples=args.samples,
        )
        measure(
            results,
            "workspace.resolve_path",
            lambda: tools.workspace.resolve_path("."),
            samples=args.samples,
        )
        ws_counter = {"n": 0}

        def ws_add_setup() -> None:
            ws_counter["n"] += 1
            (work / f"p{ws_counter['n']}").mkdir(exist_ok=True)

        def ws_add_call() -> None:
            name = f"p{ws_counter['n']}"
            tools.workspace.add_project(name, "Project", name, ["python"])

        measure(
            results,
            "workspace.add_project",
            ws_add_call,
            setup=ws_add_setup,
            samples=args.mutating_samples,
        )
        update_state: dict[str, str] = {}

        def ws_update_setup() -> None:
            ws_counter["n"] += 1
            project = f"u{ws_counter['n']}"
            (work / project).mkdir(exist_ok=True)
            tools.workspace.add_project(project, "Update", project, ["python"])
            update_state["id"] = project

        measure(
            results,
            "workspace.update_project",
            lambda: tools.workspace.update_project(update_state["id"], name="Updated"),
            setup=ws_update_setup,
            samples=args.mutating_samples,
        )
        remove_state: dict[str, str] = {}

        def ws_remove_setup() -> None:
            ws_counter["n"] += 1
            project = f"r{ws_counter['n']}"
            (work / project).mkdir(exist_ok=True)
            tools.workspace.add_project(project, "Remove", project, ["python"])
            remove_state["id"] = project

        measure(
            results,
            "workspace.remove_project",
            lambda: tools.workspace.remove_project(remove_state["id"]),
            setup=ws_remove_setup,
            samples=args.mutating_samples,
        )

        # Session todo tools
        def reset_todo() -> None:
            (session / "todo.json").unlink(missing_ok=True)

        measure(results, "todo.list_items", tools.todo.list_items, samples=args.samples)

        def todo_show_setup() -> None:
            reset_todo()
            tools.todo.add_item("show me", "implement")

        measure(
            results,
            "todo.show_item",
            lambda: tools.todo.show_item("t1"),
            setup=todo_show_setup,
            samples=args.samples,
        )
        measure(
            results,
            "todo.add_item",
            lambda: tools.todo.add_item("new item", "implement"),
            setup=reset_todo,
            samples=args.mutating_samples,
        )

        def todo_update_setup() -> None:
            reset_todo()
            tools.todo.add_item("old", "implement")

        measure(
            results,
            "todo.update_item",
            lambda: tools.todo.update_item("t1", title="new"),
            setup=todo_update_setup,
            samples=args.mutating_samples,
        )

        def todo_start_setup() -> None:
            reset_todo()
            tools.todo.add_item("start me", "implement")

        measure(
            results,
            "todo.start_item",
            lambda: tools.todo.start_item("t1"),
            setup=todo_start_setup,
            samples=args.mutating_samples,
        )

        def todo_block_setup() -> None:
            reset_todo()
            tools.todo.add_item("block me", "implement")

        measure(
            results,
            "todo.block_item",
            lambda: tools.todo.block_item("t1", "waiting"),
            setup=todo_block_setup,
            samples=args.mutating_samples,
        )

        def todo_unblock_setup() -> None:
            reset_todo()
            tools.todo.add_item("unblock me", "implement")
            tools.todo.block_item("t1", "waiting")

        measure(
            results,
            "todo.unblock_item",
            lambda: tools.todo.unblock_item("t1"),
            setup=todo_unblock_setup,
            samples=args.mutating_samples,
        )

        def todo_complete_setup() -> None:
            reset_todo()
            tools.todo.add_item("complete me", "implement")
            tools.todo.start_item("t1")

        measure(
            results,
            "todo.complete_item",
            lambda: tools.todo.complete_item("t1", "checked by benchmark"),
            setup=todo_complete_setup,
            samples=args.mutating_samples,
        )

        def todo_cancel_setup() -> None:
            reset_todo()
            tools.todo.add_item("cancel me", "implement")

        measure(
            results,
            "todo.cancel_item",
            lambda: tools.todo.cancel_item("t1"),
            setup=todo_cancel_setup,
            samples=args.mutating_samples,
        )
        # Git tools
        measure(
            results,
            "git.repo_info",
            lambda: tools.git.repo_info(path="."),
            samples=args.samples,
        )
        measure(
            results,
            "git.status",
            lambda: tools.git.status(path="."),
            samples=args.samples,
        )
        measure(
            results,
            "git.log",
            lambda: tools.git.log(path=".", limit=20),
            samples=args.samples,
        )
        measure(
            results,
            "git.diff",
            lambda: tools.git.diff(path=".", from_rev="HEAD~1", to_rev="HEAD"),
            samples=args.samples,
        )
        measure(
            results,
            "git.show",
            lambda: tools.git.show(path=".", rev="HEAD"),
            samples=args.samples,
        )
        measure(
            results,
            "git.branch_list",
            lambda: tools.git.branch_list(path="."),
            samples=args.samples,
        )
        measure(
            results,
            "git.worktree_list",
            lambda: tools.git.worktree_list(path="."),
            samples=args.samples,
        )
        git_counter = {"n": 0}

        def git_stage_setup() -> None:
            git_counter["n"] += 1
            (repo / "stage.txt").write_text(
                f"stage {git_counter['n']}\n", encoding="utf-8"
            )

        measure(
            results,
            "git.stage",
            lambda: tools.git.stage(path=".", paths=["stage.txt"]),
            setup=git_stage_setup,
            samples=args.mutating_samples,
        )

        def git_commit_setup() -> None:
            git_counter["n"] += 1
            (repo / "commit.txt").write_text(
                f"commit {git_counter['n']}\n", encoding="utf-8"
            )
            git(repo, "add", "commit.txt")

        measure(
            results,
            "git.commit",
            lambda: tools.git.commit(path=".", message=f"bench {git_counter['n']}"),
            setup=git_commit_setup,
            samples=args.mutating_samples,
        )
        branch_state: dict[str, str] = {}

        def git_branch_create_setup() -> None:
            git_counter["n"] += 1
            branch_state["name"] = f"bench-branch-{git_counter['n']}"

        measure(
            results,
            "git.branch_create",
            lambda: tools.git.branch_create(path=".", name=branch_state["name"]),
            setup=git_branch_create_setup,
            samples=args.mutating_samples,
        )

        def git_branch_delete_setup() -> None:
            git_counter["n"] += 1
            branch_state["name"] = f"bench-delete-{git_counter['n']}"
            git(repo, "branch", branch_state["name"])

        measure(
            results,
            "git.branch_delete",
            lambda: tools.git.branch_delete(path=".", name=branch_state["name"]),
            setup=git_branch_delete_setup,
            samples=args.mutating_samples,
        )

        def git_merge_setup() -> None:
            git_counter["n"] += 1
            branch_state["name"] = f"bench-merge-{git_counter['n']}"
            git(repo, "checkout", "-q", "-b", branch_state["name"])
            (repo / "merge.txt").write_text(
                f"merge {git_counter['n']}\n", encoding="utf-8"
            )
            git(repo, "add", "merge.txt")
            git(repo, "commit", "-q", "-m", f"merge source {git_counter['n']}")
            git(repo, "checkout", "-q", base_branch)

        measure(
            results,
            "git.merge",
            lambda: tools.git.merge(path=".", branch=branch_state["name"]),
            setup=git_merge_setup,
            samples=args.mutating_samples,
        )

        def git_worktree_create_setup() -> None:
            git_counter["n"] += 1
            branch_state["name"] = f"bench-wt-{git_counter['n']}"

        measure(
            results,
            "git.worktree_create",
            lambda: tools.git.worktree_create(
                path=".",
                name=branch_state["name"],
                branch=f"{branch_state['name']}-branch",
            ),
            setup=git_worktree_create_setup,
            samples=args.mutating_samples,
        )

        def git_worktree_remove_setup() -> None:
            git_counter["n"] += 1
            name = f"bench-wtr-{git_counter['n']}"
            branch_state["name"] = name
            tools.git.worktree_create(path=".", name=name, branch=f"{name}-branch")

        measure(
            results,
            "git.worktree_remove",
            lambda: tools.git.worktree_remove(path=".", name=branch_state["name"]),
            setup=git_worktree_remove_setup,
            samples=args.mutating_samples,
        )
    finally:
        os.chdir(old_cwd)
        for key, value in old_env.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        shutil.rmtree(work)

    if args.json:
        print(json.dumps({"startup": startup, "tools": results}, indent=2))
    else:
        print("| tool | samples | first_ms | p50_ms | p90_ms | status |")
        print("|---|---:|---:|---:|---:|---|")
        for row in results:
            print(
                "| {tool} | {samples} | {first_ms} | {p50_ms} | {p90_ms} | {status} |".format(
                    **row
                )
            )
        print()
        print(
            f"startup: bare_python_ms={startup['bare_python_ms']:.2f} "
            f"repl_tools_worker_ms={startup['repl_tools_worker_ms']:.2f}"
        )
    return 0 if all(row["status"] == "ok" for row in results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
