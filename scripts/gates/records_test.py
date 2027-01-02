#!/usr/bin/env python3
"""The controls for `scripts/gates/records.py`, run as a step of the gate.

A rule nobody has watched refuse is a rule that may be refusing nothing. The
duplicate that filed this check - two `0015` records, both well formed, both
accepted by the whole gate - is the case the first control below builds on
purpose, and the second builds the dangling citation `ADR-0086` was.

Each control writes a whole small tree under the fixture root - `REPLEN_TEST_TMPDIR`
when set, `/tmp/opencode` by default - and runs the real `records.py` against it
with that tree as the working directory. Nothing is mocked: the script under
test is the one the gate runs, and the only thing a control chooses is the tree
it reads.

The narrowing is a control too, not only a comment. A citation in test code -
a `///` item doc, a comment body, a string literal - is a fixture the crate's
own `records check` tests spell to prove a dangling `supersedes` link is
refused, and `ADR-0099` is what they spell. Control 7 requires the tree to stay
green with exactly that spelling present, so a scan that widened to the whole
file would red this control rather than the real gate.

Cases, and each one can fail:

1. a clean tree is 0, and the digest names the range and the citation count;
2. two files claiming the same number are 1, and the line names both files;
3. a number past a hole is 1, and the line names the file and the missing
   number;
4. a set that does not start at `0001` is 1: `0002` is not `0001`;
5. a `docs/` citation with no record is 1, and the line names the document and
   the line it is on;
6. a module doc's citation with no record is 1, and the line names the source;
7. a citation in test code with no record is 0: `///` docs, comment bodies and
   string literals are not module docs;
8. a tree with no records directory is 2, because nothing was read;
9. a records directory holding no record is 2, because nothing was judged;
10. a tree with no `docs/` is 2: the citation scan cannot run;
11. a tree with no `crates/` is 2: the module-doc scan cannot run;
12. a tree with documents but no citation at all is 2, because a scan that
    found nothing has proven nothing;
13. a duplicate and a dangling citation in one tree are both reported: one
    defect does not hide the other.

Usage
    python3 scripts/gates/records_test.py [-v]

Exit codes
    0  every control behaves as it says
    1  a control did not
    2  the controls could not run
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TypedDict

HERE = Path(__file__).resolve().parent
GATE = HERE / "records.py"

VERBOSE = "-v" in sys.argv[1:]

# A record `replen records check` would accept. This check reads none of it: the
# front matter is the crate's question, and a fixture that carried a broken one
# would prove this check ignores it rather than that it judges the set.
RECORD = """---
id: ADR-{number}
title: Record {number}
status: accepted
date: 2026-11-28
supersedes: []
superseded_by: []
---

# ADR-{number}: Record {number}

## Context

The control's tree.

## Decision

This.

## Consequences

That.

## Alternatives considered

None.
"""

DOC = """# Architecture

The decision is ADR-0001, and it holds.

## More

Nothing else is cited here.
"""

MODULE = """//! The crate's module doc, which cites ADR-0001.
//!
//! Nothing else here is a claim.

pub fn nothing() {}
"""

# A source file whose citations are all in places a module doc is not: an item
# doc, a comment body and a string literal. `ADR-0099` is what the crate's own
# tests spell, and none of it is a claim about this tree's records.
TEST_CODE = """//! A crate whose module doc cites nothing.

/// An item doc that mentions ADR-0099, which is not a module doc.
pub fn documented() {}

pub fn spelled() {
    // A comment body mentioning ADR-0099 is prose, not a citation.
    let _ = "supersedes: [ADR-0099]";
}
"""


def build(
    root: Path,
    *,
    records: tuple[str, ...] = ("0001-first.md", "0002-second.md"),
    records_dir: bool = True,
    docs: tuple[tuple[str, str], ...] = (("architecture.md", DOC),),
    docs_dir: bool = True,
    crates: tuple[tuple[str, str], ...] = (("replen-control/src/lib.rs", MODULE),),
    crates_dir: bool = True,
) -> None:
    """Write one small tree the check can be run against."""
    if records_dir:
        directory = root / ".replen" / "records" / "adr"
        directory.mkdir(parents=True)
        for name in records:
            number = name.split("-", 1)[0]
            (directory / name).write_text(
                RECORD.format(number=number), encoding="utf-8"
            )

    if docs_dir:
        for relative, content in docs:
            path = root / "docs" / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

    if crates_dir:
        for relative, content in crates:
            path = root / "crates" / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")


def scratch_root() -> Path:
    """Return the fixture root: `REPLEN_TEST_TMPDIR`, or `/tmp/opencode` by default.

    The default is fixed rather than the process temporary directory, which
    honours `TMPDIR`: a lane that points `TMPDIR` at its checkout would put the
    fixtures inside a git repository.
    """
    base = Path(os.environ.get("REPLEN_TEST_TMPDIR") or "/tmp/opencode")
    base.mkdir(parents=True, exist_ok=True)
    return base


def judge(
    name: str,
    code: int,
    expected: int,
    output: str,
    *,
    carried: tuple[str, ...] = (),
    absent: tuple[str, ...] = (),
) -> bool:
    """Print one control's result, and say whether it behaved as written."""
    ok = (
        code == expected
        and all(phrase in output for phrase in carried)
        and not any(phrase in output for phrase in absent)
    )
    if VERBOSE or not ok:
        print(f"{'ok  ' if ok else 'FAIL'} {name}: exit {code}, expected {expected}")
        for line in output.strip().splitlines():
            print(f"       {line}")
    return ok


# (name, keyword arguments for build, expected exit code, phrases the output
# must carry, phrases it must not)


class BuildArgs(TypedDict, total=False):
    """The keyword arguments one `build` call may set."""

    records: tuple[str, ...]
    records_dir: bool
    docs: tuple[tuple[str, str], ...]
    docs_dir: bool
    crates: tuple[tuple[str, str], ...]
    crates_dir: bool


CASES: list[tuple[str, BuildArgs, int, tuple[str, ...], tuple[str, ...]]] = [
    (
        "a clean tree",
        {},
        0,
        (
            "2 records, ADR-0001..ADR-0002 contiguous and unique",
            "2 citations in docs/ and module docs, every one has a record",
        ),
        (),
    ),
    (
        "two files, one number",
        {"records": ("0001-first.md", "0002-second.md", "0002-other.md")},
        1,
        (
            "duplicate ADR-0002",
            "0002-other.md",
            "0002-second.md",
        ),
        (),
    ),
    (
        "a number past a hole",
        {"records": ("0001-first.md", "0002-second.md", "0004-fourth.md")},
        1,
        ("0004-fourth.md: number: ADR-0004 is not 0003", "ADR-0003 is missing"),
        (),
    ),
    (
        "a set that does not start at 0001",
        {"records": ("0002-second.md", "0003-third.md")},
        1,
        ("0002-second.md: number: ADR-0002 is not 0001", "ADR-0001 is missing"),
        (),
    ),
    (
        "a docs citation with no record",
        {
            "docs": (
                ("architecture.md", DOC),
                ("dangling.md", "# Note\n\nSee ADR-0086.\n"),
            )
        },
        1,
        ("docs/dangling.md:3: citation: ADR-0086 has no record",),
        (),
    ),
    (
        "a module doc's citation with no record",
        {
            "crates": (
                (
                    "replen-control/src/lib.rs",
                    "//! ADR-0086 is cited by a module doc.\n",
                ),
            )
        },
        1,
        ("crates/replen-control/src/lib.rs:1: citation: ADR-0086 has no record",),
        (),
    ),
    (
        "a citation in test code is not a module doc",
        {"crates": (("replen-control/src/lib.rs", TEST_CODE),)},
        0,
        ("every one has a record",),
        ("ADR-0099",),
    ),
    (
        "a tree with no records directory",
        {"records_dir": False},
        2,
        ("does not exist",),
        (),
    ),
    (
        "a records directory holding no record",
        {"records": ()},
        2,
        ("holds no record",),
        (),
    ),
    (
        "a tree with no docs",
        {"docs": (), "docs_dir": False},
        2,
        ("docs does not exist",),
        (),
    ),
    (
        "a tree with no crates",
        {"crates": (), "crates_dir": False},
        2,
        ("crates does not exist",),
        (),
    ),
    (
        "documents with no citation at all",
        {
            "docs": (("architecture.md", "# Architecture\n\nNo record is cited.\n"),),
            "crates": (
                (
                    "replen-control/src/lib.rs",
                    "//! A module doc that cites nothing.\n",
                ),
            ),
        },
        2,
        ("no ADR citation was found",),
        (),
    ),
    (
        "a duplicate and a dangling citation",
        {
            "records": ("0001-first.md", "0002-second.md", "0002-other.md"),
            "docs": (("architecture.md", DOC + "\nSee ADR-0086.\n"),),
        },
        1,
        ("duplicate ADR-0002", "ADR-0086 has no record", "2 defect(s)"),
        (),
    ),
]


def main() -> int:
    if not GATE.is_file():
        print(f"records_test: no {GATE}", file=sys.stderr)
        return 2

    total = 0
    failures = 0
    for name, arguments, expected, carried, absent in CASES:
        total += 1
        with tempfile.TemporaryDirectory(
            prefix="records-gate-", dir=scratch_root()
        ) as scratch:
            root = Path(scratch)
            build(root, **arguments)
            finished = subprocess.run(
                [sys.executable, str(GATE)],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
            )
        if not judge(
            name,
            finished.returncode,
            expected,
            finished.stdout + finished.stderr,
            carried=carried,
            absent=absent,
        ):
            failures += 1

    if failures:
        print(f"records_test: {failures} of {total} controls did not behave as written")
        return 1
    print(f"ok: {total} controls on scripts/gates/records.py")
    return 0


if __name__ == "__main__":
    sys.exit(main())
