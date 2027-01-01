#!/usr/bin/env python3
"""Every workspace `*.toml` has one owner, and `FOREIGN` agrees with the census.

`replen-config` reads those files as settings layers and refuses an unknown key.
That default is right - a mistyped setting must fail loudly - but it means a
file another crate owns is parsed as settings and refused for keys that are
correct in its own schema.

`FOREIGN` in `crates/replen-config/src/resolve.rs` names the files to skip. It is a
hand-maintained list, and that is the hole this check closes: a new settings
file lands, the gate goes red with `unknown key '<something>'`, and the person
who reads it has no reason to guess that the fix is one line in a different
crate. That happened to K3.11 for `labels.toml` and was about to happen to X7.1
for `addons.toml`.

Three assertions, and each can fail:

1. every workspace `*.toml` on disk is declared in `scaffold.WORKSPACE_FILES`;
2. every file the census assigns to a crate other than `replen-config` is named in
   `FOREIGN`, because otherwise it is parsed as settings;
3. every name in `FOREIGN` is in the census and is not owned by `replen-config`,
   because a settings file skipped as foreign is a settings file that silently
   stops applying.

One source of truth: the census table. `FOREIGN` must agree with it rather than
duplicate it, and the list is read out of the Rust source rather than restated
here, because a copy would drift and a check that agrees with a stale copy is
worse than no check. The directory the files live in is read from the census
too: `scaffold.WORKSPACE_DIR` is the one spelling of the workspace name.

Exit codes follow the gate convention: 0 clean, 1 a violation, 2 could not run.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

RESOLVE = Path("crates/replen-config/src/resolve.rs")
SETTINGS_OWNER = "replen-config"

COORD = Path(__file__).resolve().parent.parent / "coord"
if str(COORD) not in sys.path:
    sys.path.insert(0, str(COORD))

from workspace import workspace_dir  # noqa: E402 (the import needs COORD on sys.path)


def census() -> dict[str, str] | None:
    """Read the ownership table from the census rather than copying it."""
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    try:
        import scaffold  # noqa: PLC0415 (inside the try that reports it missing)
    except ImportError as error:
        print(f"ownership: cannot import scripts/scaffold.py: {error}", file=sys.stderr)
        return None
    table: object = getattr(scaffold, "WORKSPACE_FILES", None)
    if not isinstance(table, dict):
        print(
            "ownership: scripts/scaffold.py declares no WORKSPACE_FILES table, "
            "so this check cannot know who owns a workspace *.toml file",
            file=sys.stderr,
        )
        return None
    return {str(name): str(owner) for name, owner in table.items()}


def read_foreign() -> list[str] | None:
    """Read the `FOREIGN` list as written in the Rust source."""
    try:
        text = RESOLVE.read_text(encoding="utf-8")
    except OSError as error:
        print(f"ownership: cannot read {RESOLVE}: {error}", file=sys.stderr)
        return None
    match = re.search(
        r"pub\s+const\s+FOREIGN\s*:\s*&\[&str\]\s*=\s*&\[(.*?)\]\s*;",
        text,
        re.DOTALL,
    )
    if match is None:
        print(
            f"ownership: no `pub const FOREIGN` in {RESOLVE}; "
            "this check cannot know which files are skipped",
            file=sys.stderr,
        )
        return None
    return [str(found) for found in re.findall(r'"([^"]+)"', match.group(1))]


def main() -> int:
    """Check that every workspace `*.toml` has one owner; return the code."""
    table = census()
    if table is None:
        return 2
    foreign = read_foreign()
    if foreign is None:
        return 2

    # The workspace name is resolved by `workspace.py`, the one implementation
    # of it. An absent workspace is a cannot-run, not an empty glob that
    # reports a clean tree.
    workspace = workspace_dir(Path.cwd())
    if workspace is None:
        print(
            "ownership: no workspace directory under the current checkout; "
            ".replen does not exist, so no settings file was read",
            file=sys.stderr,
        )
        return 2
    try:
        present = sorted(p.name for p in workspace.glob("*.toml") if p.is_file())
    except OSError as error:
        print(f"ownership: cannot list {workspace}: {error}", file=sys.stderr)
        return 2
    workspace_name = workspace.name

    problems: list[str] = []

    problems.extend(
        f"{workspace_name}/{name} exists and is not in "
        "scaffold.WORKSPACE_FILES: record which crate owns it, or it "
        "will be parsed as settings and refused for keys that are "
        "correct in its own schema"
        for name in present
        if name not in table
    )

    expected_foreign = sorted(
        name for name, owner in table.items() if owner != SETTINGS_OWNER
    )
    problems.extend(
        f"{workspace_name}/{name} is owned by {table[name]} and must "
        "be in FOREIGN, or replen-config will parse it as settings"
        for name in expected_foreign
        if name not in foreign
    )
    for name in foreign:
        if name not in table:
            problems.append(
                f"FOREIGN names {name}, which scaffold.WORKSPACE_FILES does not: "
                "a skipped file with no recorded owner is a file nobody is "
                "responsible for"
            )
        elif table[name] == SETTINGS_OWNER:
            problems.append(
                f"FOREIGN names {name}, which the census assigns to "
                f"{SETTINGS_OWNER}: skipping it would silently stop those "
                "settings applying"
            )

    if problems:
        for problem in problems:
            print(f"OWNERSHIP {problem}", file=sys.stderr)
        print(
            "\nexpected FOREIGN: pub const FOREIGN: &[&str] = &["
            + ", ".join(f'"{name}"' for name in expected_foreign)
            + "];",
            file=sys.stderr,
        )
        return 1

    print(
        f"ok: {len(present)} {workspace_name}/*.toml accounted for, "
        f"{len(foreign)} foreign"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
