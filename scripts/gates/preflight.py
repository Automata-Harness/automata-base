#!/usr/bin/env python3
"""The merge preflight: format and lint the tree before the gate starts.

`scoped.sh`'s lint step denies clippy and rustc warnings, but it runs after the
merge is staged and the gate has already started building. A warning found there
throws the landing away for a one-line fix, and the coordinator learns it only
after a full gate run. This command asks the same questions of the same merged
tree first, names the failing crates, and writes a `fix` item skeleton under
`target/evidence/` for the coordinator to file.

It is deliberately workspace-wide even though the gate's test step is targeted.
A warning planted in a crate the diff does not touch is invisible to the
dependency closure, and a merge that lands it makes the next landing pay for
it. The lint is cheap on a warm target; the test suite is not, which is why only
the tests are scoped.

It never files the item itself and never starts the gate: a red preflight is a
refusal that names the skeleton, and the coordinator decides what to do with it.
`dispatch.py merge` runs this before its gate; a lane can run it directly after
a fix.

Usage
    python3 scripts/gates/preflight.py [--root DIR]

Exit codes follow the gate contract:
    0  formatting and the workspace lint are clean
    1  a finding: the diagnostics are printed and the skeleton is written
    2  the preflight could not run (no cargo, or the skeleton cannot be written)
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

PREFLIGHT_FMT = ("cargo", "fmt", "--all", "--check")
PREFLIGHT_CLIPPY = (
    "cargo",
    "clippy",
    "--workspace",
    "--all-targets",
    "--locked",
    "--",
    "-D",
    "warnings",
)
# The command's first lines are the ones a reader acts on; the rest is in the
# streamed output and the step log. A clippy failure over one crate can print
# hundreds of lines, and a refusal nobody can read is a refusal nobody fixes.
PREFLIGHT_DIAGNOSTIC_LINES = 200
# A crate a diagnostic names, as it appears in cargo's path output:
# `crates/replen-core/src/lib.rs` or `/checkout/benches/replen-bench/src/main.rs`.
# Cargo also prints the package directory alone inside parentheses -
# `Checking replen-delegates v0.1.0 (/checkout/crates/replen-delegates)` - so the
# name stops at `)`, `,` and a quote as well as a path separator. The first
# version of this pattern captured the closing `)` and wrote a scope glob that
# named no path.
PREFLIGHT_CRATE = re.compile(r"(?:^|[\s(/])((?:crates|benches)/[^/\s:,)\"']+)")


class CannotRunError(Exception):
    """The preflight could not ask its question, which is exit 2."""


@dataclass
class PreflightResult:
    """What the preflight found on one tree."""

    failures: list[tuple[tuple[str, ...], subprocess.CompletedProcess[str]]]
    failing_crates: list[str]
    skeleton: Path | None

    @property
    def ok(self) -> bool:
        """Whether every preflight check the tree could answer is green."""
        return not self.failures


def preflight_scope(crates: list[str]) -> list[str]:
    """Return the scope globs a fix item for these diagnostics needs."""
    if not crates:
        return ["crates/**"]
    return [f"{crate}/**" for crate in crates]


def write_skeleton(
    root: Path,
    crates: list[str],
    failures: list[tuple[tuple[str, ...], subprocess.CompletedProcess[str]]],
) -> Path:
    """Write the fix item skeleton under `target/evidence/` and return it.

    The skeleton is a starting point, not a filed item: it is outside the board
    and this command never adds a row. The coordinator fills in the id and
    milestone and files it, which is a human decision the board must not make
    silently.
    """
    directory = root / "target" / "evidence"
    path = directory / "preflight-fix.md"
    names = ", ".join(crates) if crates else "the workspace"
    scope = json.dumps(preflight_scope(crates))
    evidence = [" ".join(PREFLIGHT_FMT), " ".join(PREFLIGHT_CLIPPY)]
    lines = [
        "---",
        "id: TBD",
        f"title: {json.dumps(f'Fix the preflight findings in {names}')}",
        "kind: fix",
        "size: S",
        "effort: medium",
        "milestone: TBD",
        "deps: []",
        f"scope: {scope}",
        "exclusive: []",
        "skills: [deterministic-testing]",
        "evidence:",
    ]
    lines.extend(f'  - cmd: "{command}"' for command in evidence)
    lines.extend(
        [
            "state: open",
            "---",
            "# Fix the preflight findings",
            "",
            "The merge preflight failed on the staged tree. Fill in the id and",
            "milestone, file this on the board, and run the evidence commands",
            "above before reporting. The diagnostics that produced this skeleton",
            "are in the merge output and in the coordinator's gate log.",
            "",
            "Failing commands:",
        ]
    )
    lines.extend(
        f"- `{' '.join(command)}` exited {proc.returncode}"
        for command, proc in failures
    )
    lines.append("")
    try:
        directory.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines), encoding="utf-8")
    except OSError as error:
        message = f"cannot write the preflight skeleton {path}: {error}"
        raise CannotRunError(message) from error
    return path


def run_preflight(root: Path) -> PreflightResult:
    """Run formatting and the workspace lint on `root`, and name what failed.

    A tree with no `Cargo.toml` has nothing for this check to ask about - a
    board fixture is one - so it says so and returns clean rather than failing
    over a workspace that is not there.
    """
    if not (root / "Cargo.toml").is_file():
        print(f"preflight: {root} has no Cargo.toml; skipping the lint")
        return PreflightResult(failures=[], failing_crates=[], skeleton=None)
    if shutil.which("cargo") is None:
        message = "cargo is not installed: the merge preflight cannot run"
        raise CannotRunError(message)
    failures: list[tuple[tuple[str, ...], subprocess.CompletedProcess[str]]] = []
    for command in (PREFLIGHT_FMT, PREFLIGHT_CLIPPY):
        try:
            proc = subprocess.run(
                list(command),
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
            )
        except OSError as error:
            message = f"the preflight could not run {' '.join(command)}: {error}"
            raise CannotRunError(message) from error
        if proc.returncode != 0:
            failures.append((command, proc))
    if not failures:
        print("preflight: formatting and clippy are clean")
        return PreflightResult(failures=[], failing_crates=[], skeleton=None)
    failing_crates = sorted(
        {
            match.group(1)
            for _command, proc in failures
            for match in PREFLIGHT_CRATE.finditer(proc.stdout + "\n" + proc.stderr)
        }
    )
    for command, proc in failures:
        print(f"preflight: {' '.join(command)} exited {proc.returncode}")
        combined = (proc.stdout + proc.stderr).splitlines()
        for line in combined[:PREFLIGHT_DIAGNOSTIC_LINES]:
            print(line)
        if len(combined) > PREFLIGHT_DIAGNOSTIC_LINES:
            print(
                f"preflight: ... {len(combined) - PREFLIGHT_DIAGNOSTIC_LINES} "
                "more line(s) in the command's output"
            )
    print(
        "preflight: failing crates: "
        + (", ".join(failing_crates) if failing_crates else "unknown")
    )
    skeleton = write_skeleton(root, failing_crates, failures)
    print(f"preflight: fix item skeleton: {skeleton}")
    return PreflightResult(
        failures=failures,
        failing_crates=failing_crates,
        skeleton=skeleton,
    )


def main(argv: list[str]) -> int:
    """Run the preflight on `--root`, and return the gate's three codes."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        default=".",
        help="the checkout to lint (default: the working directory)",
    )
    args = parser.parse_args(argv)
    root = Path(args.root).resolve()
    try:
        result = run_preflight(root)
    except CannotRunError as error:
        print(f"preflight: {error}", file=sys.stderr)
        return 2
    return 0 if result.ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
