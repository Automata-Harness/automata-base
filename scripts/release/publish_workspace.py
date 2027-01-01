#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Paced crates.io publisher for the two public Replen libraries.

Reads Cargo metadata from replen-base and replen-daemon, orders the publishable
crates topologically (replen-base first, then replen-daemon), and publishes one
crate at a time with `cargo publish -p <crate> --locked`. The JSON checkpoint is written atomically
after each success, HTTP 429 responses are retried after the advertised
Retry-After or a bounded exponential backoff, and an already-existing crate
version is recorded as an idempotent success.

Exit codes follow the gate contract: 0 complete (including dry-run and skipped
crates), 1 publishing failed, 2 could not run (missing token, workspace or
metadata, or invalid arguments).
"""

from __future__ import annotations

import argparse
import heapq
import json
import os
import re
import subprocess
import sys
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

SCHEMA = "replen.publish-checkpoint.v1"
EXCLUDED = frozenset()
CLIENT_CRATES = frozenset()
CANARY_CRATE = "replen-base"
DEFAULT_WORKSPACES = (
    (".", "replen-base"),
    ("components/replen-daemon", "replen-daemon"),
)
DEFAULT_MAX_ATTEMPTS = 5
DEFAULT_BACKOFF_SECONDS = 60.0

RATE_LIMIT_RE = re.compile(
    r"(?i)(?:"
    r"\bhttp(?:/\d(?:\.\d)?)?\s+429\b"
    r"|\bstatus(?:\s+code)?\s*[:=]?\s*429\b"
    r"|\b429\s+too\s+many\s+requests\b"
    r"|\btoo\s+many\s+requests\b"
    r")"
)
RETRY_AFTER_RE = re.compile(
    r"""(?i)\bretry[-_ ]?after["']?\s*[:=]?\s*["']?(\d+(?:\.\d+)?)"""
)
ALREADY_EXISTS_RE = re.compile(
    r"(?i)(?:"
    r"\bcrate\s+`?[A-Za-z0-9_.@+-]+`?(?:\s+version\s+`?[^`\s]+`?)?\s+already\s+exists"
    r"|\balready\s+exists\s+on\s+crates\.io"
    r"|\bcrates\.io\b[^\n]*\balready\s+exists"
    r"|\balready\s+uploaded\b"
    r")"
)


class PublishError(Exception):
    """A publication step could not complete."""

    def __init__(self, message: str, code: int = 1) -> None:
        super().__init__(message)
        self.code = code


@dataclass(frozen=True)
class Package:
    """One publishable crate and the workspace root that owns it."""

    name: str
    version: str
    workspace: Path


def default_checkpoint() -> Path:
    """Return the default checkpoint path under the user's cache directory."""
    cache = os.environ.get("XDG_CACHE_HOME")
    base = Path(cache) if cache else Path.home() / ".cache"
    return base / "replen" / "publish-checkpoint.json"


def default_workspaces(repo_root: Path) -> list[Path]:
    """Locate replen-base and replen-daemon, preferring submodule checkouts."""
    found: list[Path] = []
    for component, sibling in DEFAULT_WORKSPACES:
        local = repo_root if component == "." else repo_root / component
        if (local / "Cargo.toml").is_file():
            found.append(local)
            continue
        neighbor = repo_root.parent / sibling
        if (neighbor / "Cargo.toml").is_file():
            found.append(neighbor)
            continue
        raise PublishError(
            f"workspace {component} not found at {local} or {neighbor}; "
            "pass --workspace PATH",
            2,
        )
    return found


def read_metadata(workspace: Path) -> dict[str, Any]:
    """Run offline Cargo metadata for one workspace."""
    command = [
        "cargo",
        "metadata",
        "--format-version",
        "1",
        "--locked",
        "--no-deps",
        "--offline",
    ]
    try:
        result = subprocess.run(
            command,
            cwd=workspace,
            capture_output=True,
            text=True,
            check=False,
        )
    except FileNotFoundError as error:
        raise PublishError("cargo is not on PATH", 2) from error
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        raise PublishError(
            f"cargo metadata failed in {workspace} (exit {result.returncode}):\n{detail}",
            2,
        )
    try:
        data = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise PublishError(
            f"cargo metadata in {workspace} returned invalid JSON", 2
        ) from error
    if not isinstance(data, dict) or not isinstance(data.get("packages"), list):
        raise PublishError(f"cargo metadata in {workspace} has no packages list", 2)
    return data


def is_path_only_dev_dependency(dependency: dict[str, Any]) -> bool:
    """Return whether Cargo strips this dev dependency when packaging."""
    return (
        dependency.get("kind") == "dev"
        and dependency.get("req") == "*"
        and dependency.get("path") is not None
    )


def collect_packages(
    workspaces: Sequence[Path],
) -> tuple[dict[str, Package], dict[str, set[str]]]:
    """Load publishable packages and dependencies retained in their manifests."""
    packages: dict[str, Package] = {}
    dependencies: dict[str, set[str]] = {}
    internal_paths: list[tuple[str, str]] = []
    for workspace in workspaces:
        data = read_metadata(workspace)
        for raw in data["packages"]:
            if not isinstance(raw, dict):
                raise PublishError(
                    f"cargo metadata in {workspace} has a malformed package", 2
                )
            name = raw.get("name")
            version = raw.get("version")
            if not isinstance(name, str) or not isinstance(version, str):
                raise PublishError(
                    f"cargo metadata in {workspace} has a package without name/version",
                    2,
                )
            if name in EXCLUDED:
                continue
            publish = raw.get("publish")
            if isinstance(publish, list) and not publish:
                continue
            if name in packages:
                raise PublishError(
                    f"crate {name} appears in more than one workspace", 2
                )
            packages[name] = Package(name=name, version=version, workspace=workspace)
            needed: set[str] = set()
            raw_dependencies = raw.get("dependencies", [])
            if not isinstance(raw_dependencies, list):
                raise PublishError(
                    f"cargo metadata for {name} has malformed dependencies", 2
                )
            for dependency in raw_dependencies:
                if not isinstance(dependency, dict):
                    continue
                if is_path_only_dev_dependency(dependency):
                    continue
                dependency_name = dependency.get("name")
                if not isinstance(dependency_name, str):
                    continue
                if dependency_name in EXCLUDED:
                    raise PublishError(
                        f"publishable crate {name} depends on unpublished {dependency_name}",
                        2,
                    )
                if dependency.get("path") is not None:
                    internal_paths.append((name, dependency_name))
                needed.add(dependency_name)
            dependencies[name] = needed
    for name, dependency_name in internal_paths:
        if dependency_name.startswith("replen-") and dependency_name not in packages:
            raise PublishError(
                f"publishable crate {name} has unresolved internal path dependency "
                f"{dependency_name}",
                2,
            )
    if not packages:
        raise PublishError("no publishable crates found in the provided workspaces", 2)
    return packages, dependencies


def topological_order(
    packages: dict[str, Package], dependencies: dict[str, set[str]]
) -> list[Package]:
    """Return a deterministic dependency order with base crates first."""
    selected = set(packages)
    edges = {
        name: {dependency for dependency in needed if dependency in selected}
        for name, needed in dependencies.items()
    }
    dependents: dict[str, list[str]] = {name: [] for name in selected}
    indegree: dict[str, int] = {}
    for name, needed in edges.items():
        indegree[name] = len(needed)
        for dependency in needed:
            dependents[dependency].append(name)

    def sort_key(name: str) -> tuple[int, int, str]:
        group = 1 if name in CLIENT_CRATES else 0
        preferred = 0 if name == CANARY_CRATE else 1
        return (group, preferred, name)

    ready = [(sort_key(name), name) for name in selected if indegree[name] == 0]
    heapq.heapify(ready)
    ordered: list[str] = []
    while ready:
        _, name = heapq.heappop(ready)
        ordered.append(name)
        for child in sorted(dependents[name]):
            indegree[child] -= 1
            if indegree[child] == 0:
                heapq.heappush(ready, (sort_key(child), child))
    if len(ordered) != len(selected):
        remaining = ", ".join(sorted(selected - set(ordered)))
        raise PublishError(f"dependency cycle among crates: {remaining}", 2)
    return [packages[name] for name in ordered]


def build_plan(workspaces: Sequence[Path]) -> list[Package]:
    """Build the full publish plan from workspace metadata."""
    packages, dependencies = collect_packages(workspaces)
    return topological_order(packages, dependencies)


def select_plan(
    plan: Sequence[Package], canary: bool, from_crate: str | None
) -> list[Package]:
    """Apply --canary and --from to the full plan."""
    selected = list(plan)
    if canary:
        selected = [package for package in selected if package.name == CANARY_CRATE]
        if not selected:
            raise PublishError(
                f"canary crate {CANARY_CRATE} is not in the workspace plan", 2
            )
    if from_crate is not None:
        names = [package.name for package in selected]
        if from_crate not in names:
            raise PublishError(
                f"--from crate {from_crate!r} is not in the selected plan", 2
            )
        selected = selected[names.index(from_crate) :]
    if not selected:
        raise PublishError("no crates selected for publication", 2)
    return selected


def load_checkpoint(path: Path) -> dict[str, Any]:
    """Read a checkpoint, accepting a missing file as an empty checkpoint."""
    if not path.exists():
        return {"schema": SCHEMA, "crates": {}}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise PublishError(f"cannot read checkpoint {path}: {error}", 2) from error
    if (
        not isinstance(data, dict)
        or data.get("schema") != SCHEMA
        or not isinstance(data.get("crates"), dict)
    ):
        raise PublishError(f"checkpoint {path} has an unexpected format", 2)
    for name, record in data["crates"].items():
        if (
            not isinstance(name, str)
            or not isinstance(record, dict)
            or record.get("status") not in {"published", "already-exists"}
            or not isinstance(record.get("version"), str)
        ):
            raise PublishError(
                f"checkpoint {path} has a malformed record for {name!r}", 2
            )
    return data


def write_checkpoint(path: Path, data: dict[str, Any]) -> None:
    """Write the checkpoint atomically next to its final path."""
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        raise PublishError(
            f"cannot create checkpoint directory {path.parent}: {error}", 2
        ) from error
    temporary = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    payload = json.dumps(data, indent=2, sort_keys=True) + "\n"
    try:
        with temporary.open("w", encoding="utf-8") as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, path)
    except OSError as error:
        try:
            temporary.unlink()
        except OSError:
            pass
        raise PublishError(f"cannot write checkpoint {path}: {error}", 2) from error


def is_rate_limited(output: str) -> bool:
    """Return whether cargo publish reported an HTTP 429 rate limit."""
    return RATE_LIMIT_RE.search(output) is not None


def parse_retry_after(output: str) -> float | None:
    """Return the advertised Retry-After delay in seconds, if present."""
    match = RETRY_AFTER_RE.search(output)
    if match is None:
        return None
    return max(0.0, float(match.group(1)))


def retry_delay(output: str, attempt_index: int, backoff_seconds: float) -> float:
    """Use Retry-After when present, otherwise exponential backoff."""
    advertised = parse_retry_after(output)
    if advertised is not None:
        return advertised
    return max(0.0, backoff_seconds * (2**attempt_index))


def is_already_exists(output: str) -> bool:
    """Return whether cargo publish refused because the version exists."""
    return ALREADY_EXISTS_RE.search(output) is not None


def run_publish(package: Package) -> tuple[int, str]:
    """Run one cargo publish command in the package's workspace."""
    try:
        result = subprocess.run(
            ["cargo", "publish", "-p", package.name, "--locked"],
            cwd=package.workspace,
            capture_output=True,
            text=True,
            check=False,
        )
    except FileNotFoundError as error:
        raise PublishError("cargo is not on PATH", 2) from error
    output = "\n".join(
        part for part in (result.stdout.strip(), result.stderr.strip()) if part
    )
    return result.returncode, output


def publish_crate(
    package: Package,
    max_attempts: int,
    backoff_seconds: float,
    sleep_fn: Callable[[float], None] = time.sleep,
) -> str:
    """Publish one crate with bounded 429 retries; return the checkpoint status."""
    for attempt in range(1, max_attempts + 1):
        code, output = run_publish(package)
        if code == 0:
            return "published"
        if is_rate_limited(output):
            if attempt >= max_attempts:
                raise PublishError(
                    f"{package.name}: rate limited (HTTP 429) after {attempt} attempt(s)\n{output}"
                )
            delay = retry_delay(output, attempt - 1, backoff_seconds)
            print(
                f"{package.name}: HTTP 429, waiting {delay:g}s before attempt "
                f"{attempt + 1}/{max_attempts}",
                flush=True,
            )
            sleep_fn(delay)
            continue
        if is_already_exists(output):
            print(
                f"{package.name}@{package.version}: already exists on crates.io; "
                "recording as published",
                flush=True,
            )
            return "already-exists"
        raise PublishError(
            f"{package.name}: cargo publish failed (exit {code})\n{output}"
        )
    raise AssertionError("publish_crate loop must return or raise")


def build_parser() -> argparse.ArgumentParser:
    """Build the command-line parser with full --help text."""
    parser = argparse.ArgumentParser(
        prog="publish-workspace.sh",
        description=(
            "Publish the two public Replen libraries to crates.io one at a time "
            "in Cargo dependency order: replen-base first, then replen-daemon. "
            "HTTP 429 responses are retried after Retry-After or bounded "
            "exponential backoff; an existing crate version is recorded as an "
            "idempotent success; any other publish failure stops the run. No "
            "crate is published unless --dry-run is absent and "
            "CARGO_REGISTRY_TOKEN is set."
        ),
        epilog=(
            "examples:\n"
            "  publish-workspace.sh --dry-run\n"
            "  CARGO_REGISTRY_TOKEN=... publish-workspace.sh --canary\n"
            "  CARGO_REGISTRY_TOKEN=... publish-workspace.sh\n"
            "  CARGO_REGISTRY_TOKEN=... publish-workspace.sh --from replen-daemon\n"
            "\n"
            "The token is read from CARGO_REGISTRY_TOKEN and never accepted as an "
            "argument. The default checkpoint is "
            "~/.cache/replen/publish-checkpoint.json (or XDG_CACHE_HOME)."
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--canary",
        action="store_true",
        help="select only replen-base (the canary crate)",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="print the selected plan without publishing or touching the checkpoint",
    )
    parser.add_argument(
        "--from",
        dest="from_crate",
        metavar="CRATE",
        help="start the plan at CRATE instead of the first selected crate",
    )
    parser.add_argument(
        "--checkpoint",
        metavar="PATH",
        help="checkpoint JSON path (default: ~/.cache/replen/publish-checkpoint.json)",
    )
    parser.add_argument(
        "--workspace",
        action="append",
        metavar="PATH",
        help=(
            "workspace or package checkout to read metadata from; repeatable "
            "(default: root replen-base and components/replen-daemon, falling "
            "back to sibling replen-* checkouts)"
        ),
    )
    parser.add_argument(
        "--max-attempts",
        type=int,
        default=DEFAULT_MAX_ATTEMPTS,
        metavar="N",
        help=f"attempts per crate on HTTP 429 (default: {DEFAULT_MAX_ATTEMPTS})",
    )
    parser.add_argument(
        "--backoff-seconds",
        type=float,
        default=DEFAULT_BACKOFF_SECONDS,
        metavar="SECONDS",
        help=(
            "fallback exponential backoff base when no Retry-After header is "
            f"present (default: {DEFAULT_BACKOFF_SECONDS:g})"
        ),
    )
    return parser


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    """Parse and validate command-line arguments."""
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.max_attempts < 1:
        parser.error("--max-attempts must be at least 1")
    if args.backoff_seconds < 0:
        parser.error("--backoff-seconds must not be negative")
    return args


def main(argv: Sequence[str] | None = None) -> int:
    """Run the publisher; return the process exit code."""
    args = parse_args(argv)
    repo_root = Path(__file__).resolve().parents[2]
    if args.workspace:
        workspaces = [Path(path).expanduser().resolve() for path in args.workspace]
    else:
        workspaces = default_workspaces(repo_root)
    for workspace in workspaces:
        if not (workspace / "Cargo.toml").is_file():
            raise PublishError(f"workspace {workspace} has no Cargo.toml", 2)

    plan = build_plan(workspaces)
    selected = select_plan(plan, args.canary, args.from_crate)
    total = len(selected)

    if args.dry_run:
        print(f"publish plan: {total} crate(s) (dry-run)")
        for index, package in enumerate(selected, start=1):
            print(f"{index:3d}. {package.name} {package.version} ({package.workspace})")
        print("dry-run: no crates were published")
        return 0

    if not os.environ.get("CARGO_REGISTRY_TOKEN"):
        raise PublishError(
            "CARGO_REGISTRY_TOKEN is not set; export the scoped crates.io token",
            2,
        )

    checkpoint_path = (
        Path(args.checkpoint).expanduser() if args.checkpoint else default_checkpoint()
    )
    checkpoint = load_checkpoint(checkpoint_path)
    records = checkpoint["crates"]
    for index, package in enumerate(selected, start=1):
        existing = records.get(package.name)
        if existing is not None and existing.get("version") == package.version:
            print(
                f"[{index}/{total}] skip {package.name} "
                f"(checkpoint: {existing['status']})",
                flush=True,
            )
            continue
        print(
            f"[{index}/{total}] publishing {package.name}@{package.version}", flush=True
        )
        status = publish_crate(package, args.max_attempts, args.backoff_seconds)
        records[package.name] = {"status": status, "version": package.version}
        write_checkpoint(checkpoint_path, checkpoint)
        print(
            f"[{index}/{total}] {status} {package.name}@{package.version}", flush=True
        )
    print(f"publish plan complete; checkpoint: {checkpoint_path}")
    return 0


def entrypoint(argv: Sequence[str] | None = None) -> int:
    """Translate PublishError into the script exit code."""
    try:
        return main(argv)
    except PublishError as error:
        print(f"publish-workspace: {error}", file=sys.stderr)
        return error.code
    except KeyboardInterrupt:
        print(
            "publish-workspace: interrupted; completed crates remain checkpointed",
            file=sys.stderr,
        )
        return 1


if __name__ == "__main__":
    sys.exit(entrypoint())
