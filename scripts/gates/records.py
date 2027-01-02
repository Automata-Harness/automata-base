#!/usr/bin/env python3
"""The decision records' numbering and their citations, as a gate step.

`replen records check` reads one record at a time: its front matter, its sections
and its `supersedes` links. It cannot see the questions that are about the
*directory* rather than a file in it, and it cannot see the tree that cites it.
Two lanes wrote `0015` on the same day - `0015-a-detached-workflow-child-is-
reported-not-reaped.md` and `0015-language-server-launch-is-config.md` - and the
whole gate passed for both, because each file was well formed. A reader
following `ADR-0015` would then find two decisions, which is the one thing a
record is not allowed to be.

So this check owns the set and the references:

1. **A number is unique.** Two files whose leading number matches are refused,
   and the line names both files: the reader has to know which two.
2. **A number is `previous + 1`.** The accepted set runs `0001..NNNN` without a
   hole. A file numbered past a gap is refused, naming the file, its number and
   the number that is missing. A record is never deleted (a record is
   superseded, and both sides say so), so a hole means a record was lost, or a
   number was written twice and one of them renamed by hand.
3. **A citation has a record.** Every `ADR-NNNN` cited in a `docs/**/*.md`
   document or in a Rust module doc (`//!`) must name a file in the records
   directory. `ADR-0086` was cited for a record that did not exist here; a
   citation without a record is the same lie as a duplicate number, one hop
   further out.

Why here and not in the crate: `replen records check` is given a root and reads
`.replen/records/adr`; the citation half has to read `docs/` and `crates/`, which is
the tree the gate judges and not the records command's business. Keeping the
two halves in one place - the set is checked where the tree is - is what stops
the numbering rule from being written twice and drifting.

The citation rule is deliberately narrow, and the narrowing is the rule:

- `docs/` holds the prose a reader follows, so a citation there is a pointer
  somebody will click.
- `crates/**/*.rs` is read for inner doc comments only (`//!`), which is what a
  module doc is. A citation in test code is a fixture, not a claim: the crate's
  own `records check` tests spell `ADR-0099` to prove a dangling `supersedes`
  link is refused, and those spellings must not make this check red. That is
  why the scan does not read `///` item docs, comment bodies or string
  literals.

Exit codes follow the gate contract:

  0  the numbering is contiguous and unique, and every citation resolves
  1  a duplicate number, a gap, or a citation with no record
  2  the check could not run: the records directory or a tree it reads is
     absent, a file it cannot read, or a scan that found nothing to judge
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

# The three roots this check reads, relative to the workspace root.
RECORDS = Path(".replen/records/adr")
DOCS = Path("docs")
CRATES = Path("crates")

# `NNNN-<slug>.md`. A file outside this shape is `replen records check`'s defect,
# not this check's: it is refused there, by name, and refusing it twice would
# report one mistake as two.
NAME = re.compile(r"^(?P<number>\d{4})-(?P<slug>.+)\.md$")

# `ADR-NNNN`, and also `ADR-NN`: the second is not a record id, so it is looked
# up as the number it says and refused when that record does not exist. Reading
# only the four-digit spelling would let a short citation pass unseen.
CITATION = re.compile(r"ADR-(\d+)")


def fail(message: str) -> int:
    """Say the check could not run, and return the gate's cannot-run code."""
    print(f"records set check: {message}", file=sys.stderr)
    return 2


def records() -> tuple[list[Path], list[str]] | int:
    """Every record file, or the cannot-run code.

    A missing directory, an empty one, and an unreadable entry are all
    inability rather than a verdict: nothing was proven about a tree this check
    could not read.
    """
    if not RECORDS.is_dir():
        return fail(f"{RECORDS} does not exist: run from a workspace root")
    try:
        entries = sorted(RECORDS.iterdir())
    except OSError as error:
        return fail(f"cannot read {RECORDS}: {error}")
    files = [entry for entry in entries if entry.suffix == ".md" and entry.is_file()]
    if not files:
        return fail(
            f"{RECORDS} holds no record: a check that found nothing to judge has "
            "proven nothing"
        )
    return files, [file.name for file in files]


def numbered(files: list[Path]) -> tuple[dict[int, list[str]], list[str]]:
    """Read the number each record claims, and the defects that claim produces.

    A name outside `NNNN-<slug>.md` is skipped here: `replen records check` refuses
    it by name, and this check is about the numbers the rest of the set runs
    through.
    """
    claims: dict[int, list[str]] = {}
    for file in files:
        match = NAME.match(file.name)
        if match is None:
            continue
        claims.setdefault(int(match.group("number")), []).append(file.name)

    defects: list[str] = []
    for number in sorted(claims):
        names = sorted(claims[number])
        if len(names) > 1:
            first, *rest = names
            defects.append(
                f"{RECORDS / first}: number: duplicate ADR-{number:04d}, also "
                f"claimed by {', '.join(rest)}: one number is one decision, so "
                "the later record takes the next free number"
            )
    return claims, defects


def contiguous(claims: dict[int, list[str]]) -> list[str]:
    """Every number that is not its predecessor plus one.

    Duplicates are judged above and do not reach here twice: the walk is over
    the numbers, so a number written twice is one step. The first number is
    `0001`; a set that starts later, or skips one in the middle, is refused at
    the first file that lands past the hole, because that file is the one whose
    number is wrong.
    """
    defects: list[str] = []
    expected = 1
    for number in sorted(claims):
        if number != expected:
            defects.append(
                f"{RECORDS / min(claims[number])}: number: ADR-{number:04d} "
                f"is not {expected:04d}: the accepted set runs without a hole, "
                f"so ADR-{expected:04d} is missing"
            )
        expected = number + 1
    return defects


def markdown(root: Path) -> list[Path]:
    """Every `docs/**/*.md` document."""
    return sorted(root.rglob("*.md"))


def module_docs(root: Path) -> list[Path]:
    """Every Rust source under `crates/`, which is where a module doc lives."""
    return sorted(root.rglob("*.rs"))


def cited(lines: list[tuple[Path, int, str]]) -> list[tuple[str, str]]:
    """Every citation in `lines`, as (its line, the id it names)."""
    return [
        (
            f"{path}:{number}: citation: ADR-{int(found):04d} has no record in {RECORDS}",
            f"ADR-{int(found):04d}",
        )
        for path, number, text in lines
        for found in CITATION.findall(text)
    ]


def citations(records_present: set[str]) -> tuple[int, list[str]] | int:
    """Count the citations and name every dangling one, or the cannot-run code.

    `records_present` is the set of `ADR-NNNN` ids the directory holds. A
    citation whose number has no file is refused; the count is what the digest
    prints, so a scan that read nothing is visible rather than clean.
    """
    for root in (DOCS, CRATES):
        if not root.is_dir():
            return fail(f"{root} does not exist: the citation scan cannot run")

    scanned: list[tuple[Path, int, str]] = []
    try:
        for path in markdown(DOCS):
            for number, text in enumerate(
                path.read_text(encoding="utf-8").splitlines(), start=1
            ):
                scanned.append((path, number, text))
        for path in module_docs(CRATES):
            for number, text in enumerate(
                path.read_text(encoding="utf-8").splitlines(), start=1
            ):
                if text.lstrip().startswith("//!"):
                    scanned.append((path, number, text))
    except OSError as error:
        return fail(f"cannot read a document the citation scan walks: {error}")
    except UnicodeDecodeError as error:
        return fail(f"cannot decode a document the citation scan walks: {error}")

    found = [
        (path, number, text)
        for path, number, text in scanned
        if CITATION.search(text) is not None
    ]
    if not found:
        return fail(
            "no ADR citation was found in docs/ or in any module doc: a scan "
            "that found nothing has proven nothing"
        )
    defects = [
        line for line, identifier in cited(found) if identifier not in records_present
    ]
    occurrences = sum(len(CITATION.findall(text)) for _, _, text in found)
    return occurrences, defects


def main() -> int:
    """Check the record set and its citations; return the exit code."""
    found = records()
    if isinstance(found, int):
        return found
    files, _ = found
    claims, defects = numbered(files)
    defects += contiguous(claims)
    present = {f"ADR-{number:04d}" for number in claims}

    counted = citations(present)
    if isinstance(counted, int):
        return counted
    citations_found, dangling = counted
    defects += dangling

    if defects:
        for defect in defects:
            print(f"records set check: {defect}", file=sys.stderr)
        print(
            f"records set check: {len(defects)} defect(s) in {len(files)} records",
            file=sys.stderr,
        )
        return 1

    numbers = sorted(claims)
    print(
        f"records set check: {len(files)} records, ADR-{numbers[0]:04d}.."
        f"ADR-{numbers[-1]:04d} contiguous and unique"
    )
    print(
        f"records set check: {citations_found} citations in docs/ and module "
        "docs, every one has a record"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
