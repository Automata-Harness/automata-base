#!/usr/bin/env python3
"""The retirement gate: every retired path is absent, referenced and unread.

Three sibling servers - `knowledge-mcp`, `lsp-mcp`, `research-mcp` - were the
owner's own work, absorbed into this harness as `replen-knowledge`, `replen-lsp` and
`replen-research`. SPEC.md section 8 says the physical directory is removed only
after the archive record exists, and that the check must exist *before* the
deletion so the deletion has something to red against. This is that check.

It asserts three things, and each one can fail on its own:

1. **Absent.** Each retired checkout is gone from the directory the checkouts
   lived in. A directory that is present again is refused, because a retirement
   a stray clone undoes is not a retirement.

2. **Referenced.** Each migration record under `docs/migration/` carries a
   `retired:` line in its front matter, naming where the history was archived.
   "Archive, never delete history" is only true if the record says where the
   archive is; a deletion with no reference is history thrown away.

3. **Unread.** No crate, script or configuration in this tree reads an external
   MCP path. The names still appear - a module doc that says "this crate is the
   `lsp-mcp` absorption" is a maintenance fact, and `AGENTS.md` says so - but a
   *path* to the checkout is a reader, and a reader would make the deletion a
   lie: the tree would keep working only while the directory it claims to have
   retired was still there.

Why a script and not a `grep`: claim 3 is the one a grep gets wrong in both
directions. It reds on the provenance prose that must survive, and it stays
silent on a name that is a path only because of the slash beside it. So the scan
is narrow, and the narrowing is the rule:

- **A comment line is prose, not a read.** A line whose first non-space
  characters begin a comment (`//`, `/*` for Rust; `#` for Python, shell, TOML
  and YAML) is skipped. This is the same narrowing `scripts/gates/records.py`
  makes for `///` item docs and `scripts/gates/unsafe.py` makes for string
  literals: what a fixture or a module doc spells is not what the code does. The
  bound is stated rather than hidden - a block comment's continuation line
  carries no `*` prefix in this tree, and one that did would be read as code and
  named by `file:line` for a reader to see.
- **A name is a path when it is a path segment.** A hit is the sibling name
  preceded by `/` or `~`, or followed by `/`. So
  `/home/x/experimental/lsp-mcp`, `~/workspace/experimental/lsp-mcp` and
  `lsp-mcp/src/tools.rs` are readers, and `support::workspace("lsp-mcp")` - a
  temporary fixture directory that happens to share the name - is not.
- **A configuration file names a server as a value.** `.toml`, `.json`,
  `.yaml` and `.yml` are where a backend is bound to a capability, so a bare
  sibling name there is a reader even without a slash: a config that spawns
  `lsp-mcp` is exactly the external process SPEC.md section 8 retires.
- **This file is not a reader of itself.** A checker that spells the paths it
  refuses is a fixture, so the scan skips its own source by identity - and only
  its own: the same text planted in any other file reds.

What is scanned: `crates/`, `scripts/` and `.replen/` (the item's own list), for
code and configuration by suffix. Markdown is prose and is not scanned - the
migration records and the board are where a retired path is *named* - and
`.replen/worktrees/` is skipped because it holds other checkouts of other branches,
not this tree.

Where the retired paths are looked for: beside the checkout that holds this
script, which is the directory the three siblings lived in. The checkout is
found by walking up to the nearest `.git` entry, so a run from a lane worktree
under `.replen/worktrees/<id>` judges the same directory the main checkout would
rather than the worktree's own parent. A tree with no `.git` above it - a
fixture - falls back to its own parent, and `--siblings` overrides both.

Exit codes follow the gate contract:

  0  every retired path is absent, every record carries its reference, and
     nothing in the tree reads an external MCP path
  1  a path is present again, a reference is missing, or a reader was found
  2  the check could not run: a scanned root is absent, the siblings directory
     cannot be resolved, a record is missing, or a scan found nothing to judge.
     A skip is not a pass.

`--self-test` builds one small tree per case under `REPLEN_TEST_TMPDIR` (or
`/tmp/opencode`) and drives this script's own `check` against it, because a
guard nobody has watched refuse may be refusing nothing.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path
from typing import TypedDict, cast

EXIT_CLEAN = 0
EXIT_VIOLATION = 1
EXIT_CANNOT_RUN = 2

# The three retired checkouts, by area, and the record that must name each
# archive. The area is the name `parity.sh` takes and the record's `area:` field,
# so the three lists cannot drift apart without one of them reddening.
RETIRED: dict[str, str] = {
    "knowledge": "knowledge-mcp",
    "lsp": "lsp-mcp",
    "research": "research-mcp",
}
RECORDS = Path("docs/migration")

# The item's own scan list, and the one directory under it that is another tree.
SCANNED = (Path("crates"), Path("scripts"), Path(".replen"))
OTHER_TREES = (".replen/worktrees/",)

# Code and configuration, by suffix. Markdown is prose: a record, a note or a
# board item names a path on purpose, and naming it is not reading it.
CODE_SUFFIXES = frozenset(
    {
        ".rs",
        ".py",
        ".sh",
        ".toml",
        ".json",
        ".yml",
        ".yaml",
        ".luau",
        ".wit",
        ".js",
        ".ts",
        ".html",
        ".css",
    }
)
# Where a bare name is a reader: the files that bind a capability to a backend.
CONFIG_SUFFIXES = frozenset({".toml", ".json", ".yml", ".yaml"})

# The leading characters that make a line a comment rather than a read. `*` is
# deliberately absent: `*ptr = 5;` is a statement, and a guard that skipped it
# would be blind in the one direction that matters.
COMMENT_LEAD = {".rs": ("//", "/*")}
HASH_LEAD = frozenset({".py", ".sh", ".toml", ".yml", ".yaml"})

# `retired: <reference>`, with a value. A bare `retired:` names nothing.
RETIRED_FIELD = re.compile(r"^retired:\s*(?P<value>\S.*)$")


def bare_name(name: str) -> re.Pattern[str]:
    """Match `name` where it is not part of a longer word or path."""
    return re.compile(rf"(?<![\w./-]){re.escape(name)}(?![\w./-])")


def path_name(name: str) -> re.Pattern[str]:
    """Match `name` where a path separator makes it a path."""
    return re.compile(rf"(?:[/~]{re.escape(name)}|{re.escape(name)}/)")


def fail(message: str) -> int:
    """Say the check could not run, and return the gate's cannot-run code."""
    print(f"mcp retired: {message}", file=sys.stderr)
    return EXIT_CANNOT_RUN


def checkout_root(root: Path) -> Path:
    """Return the checkout that holds `root`, by walking up to its `.git`.

    A lane works in `.replen/worktrees/<id>`, which is a *linked worktree*: its
    `.git` is a file holding `gitdir: <main>/.git/worktrees/<id>`, not a
    directory. Judging the worktree's own parent would ask about
    `.replen/worktrees` - a directory that never held the siblings - and the
    absent-path claim would be true by accident in the one place every
    implementer runs it. So a `.git` file is resolved to the checkout its
    `gitdir:` line names, and only a `.git` directory is the root itself.

    A tree with no `.git` above it is a fixture, and answers for itself.
    """
    for candidate in (root, *root.parents):
        entry = candidate / ".git"
        if entry.is_dir():
            return candidate
        if entry.is_file():
            resolved = worktree_checkout(entry)
            if resolved is not None:
                return resolved
            return candidate
    return root


def worktree_checkout(entry: Path) -> Path | None:
    """Resolve a linked worktree's `.git` file to the checkout that owns it.

    The file's one line is `gitdir: <checkout>/.git/worktrees/<id>`, so the
    checkout is three levels above that path. A file that does not hold that
    line is not a linked worktree, and the caller falls back to the directory
    the file was found in rather than guessing.
    """
    try:
        text = entry.read_text(encoding="utf-8")
    except OSError, UnicodeDecodeError:
        return None
    for line in text.splitlines():
        if not line.startswith("gitdir:"):
            continue
        target = Path(line[len("gitdir:") :].strip())
        if not target.is_absolute():
            target = entry.parent / target
        # <checkout>/.git/worktrees/<id> -> <checkout>
        return target.parent.parent.parent
    return None


def siblings(directory: Path | None) -> tuple[Path, int | None]:
    """Return the directory the retired checkouts lived in, or the cannot-run."""
    resolved = directory if directory is not None else checkout_root(Path.cwd()).parent
    if not resolved.is_dir():
        return resolved, fail(
            f"{resolved} does not exist: the retired paths cannot be asked "
            "about, so their absence is not proven"
        )
    return resolved, None


def present(directory: Path) -> list[str]:
    """Every retired path that is still there, as a defect naming it."""
    return [
        f"{directory / name}:1: absent: the retired checkout {name} is present "
        "again: its history is archived, so a working copy here is a retirement "
        "that was undone"
        for name in RETIRED.values()
        if (directory / name).exists()
    ]


def front_matter(lines: list[str]) -> tuple[int, list[str]] | None:
    """Return the closing `---` line number and the body, or `None`.

    `None` covers both shapes of "no front matter": a file that does not open
    with `---`, and one whose opening `---` is never closed. The two are one
    defect from the reader's side - there is no front matter to carry the
    reference - and the message says which.
    """
    if not lines or lines[0].strip() != "---":
        return None
    for number, line in enumerate(lines[1:], start=2):
        if line.strip() == "---":
            return number, lines[1 : number - 1]
    return None


def referenced(root: Path) -> tuple[int, list[str]] | int:
    """Count the records, and name every one without a `retired:` reference."""
    if not (root / RECORDS).is_dir():
        return fail(
            f"{root / RECORDS} does not exist: there is no record to carry a "
            "retired: reference, so nothing was judged"
        )
    checked = 0
    defects: list[str] = []
    for area in RETIRED:
        path = root / RECORDS / f"{area}.md"
        if not path.is_file():
            return fail(
                f"{path} does not exist: the {area} retirement has no record, "
                "and a deletion with no record is history thrown away"
            )
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except (OSError, UnicodeDecodeError) as error:
            return fail(f"cannot read {path}: {error}")
        checked += 1
        found = front_matter(lines)
        if found is None:
            defects.append(
                f"{path}:1: reference: the record has no closed front matter, "
                "so it cannot carry a retired: line naming the archive"
            )
            continue
        _, body = found
        if not any(RETIRED_FIELD.match(line) for line in body):
            defects.append(
                f"{path}:1: reference: the front matter has no retired: line "
                "naming where this checkout's history is archived: archive "
                "before delete, and record the archive"
            )
    return checked, defects


def is_comment(suffix: str, line: str) -> bool:
    """Whether `line` is a comment in a file with this suffix."""
    stripped = line.lstrip()
    if stripped.startswith(COMMENT_LEAD.get(suffix, ("//", "/*"))):
        return True
    return suffix in HASH_LEAD and stripped.startswith("#")


def scan_files(root: Path, self_path: Path) -> tuple[list[Path], int | None]:
    """Every code or configuration file the reader scan reads, or the cannot-run."""
    paths: list[Path] = []
    for base in SCANNED:
        directory = root / base
        if not directory.is_dir():
            return [], fail(
                f"{directory} does not exist: the reader scan cannot run over a "
                "root this check cannot see"
            )
        try:
            entries = sorted(directory.rglob("*"))
        except OSError as error:
            return [], fail(f"cannot read {directory}: {error}")
        for path in entries:
            if not path.is_file() or path.suffix.lower() not in CODE_SUFFIXES:
                continue
            relative = path.relative_to(root).as_posix()
            if any(relative.startswith(tree) for tree in OTHER_TREES):
                continue
            if path.resolve() == self_path:
                continue
            paths.append(path)
    if not paths:
        return [], fail(
            "no code or configuration was found under crates/, scripts/ or .replen/: "
            "a scan that read nothing has proven nothing"
        )
    return paths, None


def readers(root: Path, self_path: Path) -> tuple[int, list[str]] | int:
    """Count the files scanned, and name every read of an external MCP path."""
    paths, refusal = scan_files(root, self_path)
    if refusal is not None:
        return refusal

    patterns = [(name, path_name(name), bare_name(name)) for name in RETIRED.values()]
    defects: list[str] = []
    for path in paths:
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except (OSError, UnicodeDecodeError) as error:
            return fail(f"cannot read {path}: {error}")
        suffix = path.suffix.lower()
        configuration = suffix in CONFIG_SUFFIXES
        for number, line in enumerate(lines, start=1):
            if is_comment(suffix, line):
                continue
            for name, as_path, as_value in patterns:
                if as_path.search(line) is not None or (
                    configuration and as_value.search(line) is not None
                ):
                    defects.append(
                        f"{path}:{number}: reader: this names the retired "
                        f"checkout {name} as a path, so the tree still reads a "
                        "server SPEC.md section 8 retired: call the in-tree "
                        "capability instead"
                    )
    return len(paths), defects


def check(
    root: Path, sibling_dir: Path | None = None, self_path: Path | None = None
) -> int:
    """Judge the tree under `root`; return the gate's exit code.

    `self_path` is the file the reader scan does not read as a reader of itself.
    It defaults to this module's own source, and the self-test passes a path
    inside its fixture so the narrowing has a case in both directions: the same
    line is green in the checker and red in any other file.
    """
    if not root.is_dir():
        return fail(f"{root} is not a directory: run this from a workspace root")
    self_path = (self_path or Path(__file__)).resolve()

    directory, refusal = siblings(sibling_dir)
    if refusal is not None:
        return refusal
    defects = present(directory)

    counted = referenced(root)
    if isinstance(counted, int):
        return counted
    records_checked, reference_defects = counted
    defects += reference_defects

    scanned = readers(root, self_path)
    if isinstance(scanned, int):
        return scanned
    files_scanned, reader_defects = scanned
    defects += reader_defects

    if defects:
        for defect in defects:
            print(defect)
        print(
            f"mcp retired: {len(defects)} defect(s): {len(RETIRED)} retired "
            f"path(s), {records_checked} record(s), {files_scanned} file(s) "
            "scanned",
            file=sys.stderr,
        )
        return EXIT_VIOLATION

    print(
        f"mcp retired: {len(RETIRED)} retired path(s) absent under {directory}, "
        f"{records_checked} record(s) carry a retired: reference, {files_scanned} "
        "file(s) under crates/, scripts/ and .replen/ read no external MCP path"
    )
    return EXIT_CLEAN


# ------------------------------------------------------------------ self-test

# A record the reference check accepts. Only the front matter is read, and the
# body is carried so a case can prove the check reads the front matter rather
# than any line of the file.
RECORD = """---
area: {area}
parity: checked
retired: {reference}
---

# {area}

The body is prose, and it may name `{name}` as often as it likes.
"""

# A module doc that names the sibling as provenance. `AGENTS.md` requires this
# sentence to survive the retirement, so the clean case carries it: a scan that
# redded here would be red on the tree the item lands in.
PROVENANCE = """//! This crate is the `{name}` absorption.
//!
//! The reference is `~/workspace/experimental/{name}`, read at a commit.

pub fn nothing() {{}}
"""

# A code line that reads the retired checkout. Not a comment, and the name is a
# path segment: this is what a reader looks like.
READER_CODE = """pub fn read() {{
    let _ = std::fs::read_to_string("/srv/{name}/tools.json");
}}
"""

# A temporary fixture directory that happens to share the name. Not a path and
# not a read: the case the narrowing exists for.
FIXTURE_NAME = """pub fn fixture() {{
    let _ = support::workspace("{name}");
}}
"""

# A configuration that binds the capability to the retired server.
READER_CONFIG = """[tools.backends]
lsp = "{name}"
"""

# The three roots every fixture tree carries, so a case that is about a record
# is not also about a missing scan root.
ROOTS = ("crates", "scripts", ".replen")


class CaseArgs(TypedDict, total=False):
    """Everything a case varies: the tree it builds and the run it makes."""

    areas: tuple[str, ...]
    reference: str
    present: tuple[str, ...]
    records_dir: bool
    roots: tuple[str, ...]
    files: tuple[tuple[str, str], ...]
    records: dict[str, str]
    write_module: bool
    sibling_missing: bool
    self_relative: str


def build(root: Path, sibling_dir: Path, options: CaseArgs) -> None:
    """Write one small tree, and the siblings directory, that a case judges."""
    sibling_dir.mkdir(parents=True, exist_ok=True)
    for name in options.get("present", ()):
        (sibling_dir / name).mkdir()

    if options.get("records_dir", True):
        directory = root / RECORDS
        directory.mkdir(parents=True)
        overrides = options.get("records", {})
        for area in options.get("areas", tuple(RETIRED)):
            body = overrides.get(area) or RECORD.format(
                area=area,
                reference=options.get("reference", "archive-2026-12-13"),
                name=RETIRED[area],
            )
            (directory / f"{area}.md").write_text(body, encoding="utf-8")

    for base in options.get("roots", ROOTS):
        (root / base).mkdir(parents=True, exist_ok=True)
    if options.get("write_module", True):
        module = root / "crates" / "replen-fixture" / "src" / "lib.rs"
        module.parent.mkdir(parents=True, exist_ok=True)
        module.write_text(PROVENANCE.format(name=RETIRED["lsp"]), encoding="utf-8")

    for relative, content in options.get("files", ()):
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")


def capture(root: Path, sibling_dir: Path, self_path: Path | None) -> tuple[int, str]:
    """Run `check` over one tree and return its exit code and both streams."""
    out = io.StringIO()
    err = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = check(root, sibling_dir, self_path)
    return code, out.getvalue() + err.getvalue()


def judge(
    name: str, code: int, expected: int, output: str, carried: tuple[str, ...]
) -> bool:
    """Print one case's result, and say whether it behaved as written."""
    ok = code == expected and all(phrase in output for phrase in carried)
    print(f"{'ok  ' if ok else 'FAIL'} {name}: exit {code}, expected {expected}")
    if not ok:
        for line in output.strip().splitlines():
            print(f"       {line}")
    return ok


def case(
    base: Path, name: str, expected: int, carried: tuple[str, ...], **options: object
) -> bool:
    """Build one tree, run the real `check` over it, and judge the answer."""
    root = base / name / "checkout"
    sibling_dir = base / name / "siblings"
    root.mkdir(parents=True)
    build(root, sibling_dir, cast("CaseArgs", options))
    if options.get("sibling_missing", False):
        shutil.rmtree(sibling_dir)
    relative = options.get("self_relative")
    self_path = root / relative if isinstance(relative, str) else None
    code, output = capture(root, sibling_dir, self_path)
    return judge(name, code, expected, output, carried)


def scratch_root() -> Path:
    """Return the approved fixture root: `REPLEN_TEST_TMPDIR`, else `/tmp/opencode`."""
    base = Path(
        os.environ.get("REPLEN_TEST_TMPDIR") or Path(tempfile.gettempdir()) / "opencode"
    )
    base.mkdir(parents=True, exist_ok=True)
    return base


def self_test() -> int:
    """Drive the checker against fixtures; return 0 only if every case holds."""
    base = Path(tempfile.mkdtemp(prefix="mcp_retired-selftest-", dir=scratch_root()))
    status = EXIT_CLEAN
    try:
        cases = (
            # The clean tree: nothing present, every record referenced, and a
            # module doc that names the sibling as provenance without reading it.
            case(base, "clean", EXIT_CLEAN, ("3 retired path(s) absent",)),
            # Guard 1, the absent-path check: a recreated checkout reds, naming
            # the path it found.
            case(
                base,
                "recreated-path",
                EXIT_VIOLATION,
                ("lsp-mcp:1: absent:", "retirement that was undone"),
                present=("lsp-mcp",),
            ),
            # Guard 2, the reference check: a record whose front matter carries
            # no `retired:` line reds, naming the record.
            case(
                base,
                "missing-reference",
                EXIT_VIOLATION,
                ("docs/migration/lsp.md:1: reference:", "no retired: line"),
                records={"lsp": "---\narea: lsp\nparity: checked\n---\n\n# lsp\n"},
            ),
            # The same guard, one shape over: a `retired:` line outside the
            # front matter is prose, not a reference. A check that scanned the
            # whole file would pass this tree.
            case(
                base,
                "reference-in-body",
                EXIT_VIOLATION,
                ("docs/migration/lsp.md:1: reference:",),
                records={
                    "lsp": "---\narea: lsp\nparity: checked\n---\n\n"
                    "retired: archive-2026-12-13\n"
                },
            ),
            # And a `retired:` with no value names nothing.
            case(
                base,
                "reference-without-value",
                EXIT_VIOLATION,
                ("docs/migration/lsp.md:1: reference:",),
                records={"lsp": "---\narea: lsp\nretired:\n---\n"},
            ),
            # Guard 3, the reader check: a code path into the retired checkout
            # reds, naming the file and the line.
            case(
                base,
                "reader-in-code",
                EXIT_VIOLATION,
                ("scripts/fixture.py:3: reader:", "retired checkout lsp-mcp"),
                files=(
                    (
                        "scripts/fixture.py",
                        (
                            "# a comment names lsp-mcp and is prose\n\n"
                            'path = "/srv/lsp-mcp/tools.json"\n'
                        ),
                    ),
                ),
            ),
            # And a configuration binding the capability to the retired server
            # is a reader even without a slash: this is the process SPEC.md
            # section 8 retires.
            case(
                base,
                "reader-in-config",
                EXIT_VIOLATION,
                (".replen/tools.toml:2: reader:",),
                files=(
                    (".replen/tools.toml", READER_CONFIG.format(name=RETIRED["lsp"])),
                ),
            ),
            # The narrowing is a control too: a comment and a fixture directory
            # that share the name are not reads, so a scan that widened would
            # red the clean tree the item lands in.
            case(
                base,
                "name-is-not-a-path",
                EXIT_CLEAN,
                (),
                files=(
                    (
                        "crates/replen-fixture/src/fixture.rs",
                        FIXTURE_NAME.format(name=RETIRED["lsp"]),
                    ),
                    (
                        "scripts/prose.py",
                        "# the reference is ~/workspace/experimental/lsp-mcp\n",
                    ),
                ),
            ),
            # The absent-path guard's own positive: all three at once, so a
            # check that only ever tested one name cannot pass this.
            case(
                base,
                "all-three-recreated",
                EXIT_VIOLATION,
                tuple(f"{name}:1: absent:" for name in RETIRED.values()),
                present=tuple(RETIRED.values()),
            ),
            # The self-skip, in both directions. This checker's own source spells
            # every path it refuses - the constants, the docstring - so a scan
            # that read it would red on itself. Named as the self file it is
            # green; the same bytes in any other file are a reader, which is what
            # makes the skip a narrowing rather than a hole.
            case(
                base,
                "self-is-not-a-reader",
                EXIT_CLEAN,
                (),
                files=(
                    (
                        "scripts/gates/mcp_retired.py",
                        READER_CODE.format(name=RETIRED["lsp"]),
                    ),
                ),
                self_relative="scripts/gates/mcp_retired.py",
            ),
            case(
                base,
                "self-skip-is-only-itself",
                EXIT_VIOLATION,
                ("scripts/gates/other.py:2: reader:",),
                files=(
                    (
                        "scripts/gates/other.py",
                        READER_CODE.format(name=RETIRED["lsp"]),
                    ),
                ),
                self_relative="scripts/gates/mcp_retired.py",
            ),
            # The cannot-run arms. A tree with no records directory has nothing
            # to judge, which is 2 and never a green.
            case(
                base,
                "no-records-directory",
                EXIT_CANNOT_RUN,
                ("docs/migration does not exist",),
                records_dir=False,
            ),
            # A record file missing from a present directory is the same
            # inability: the retirement has no record at all.
            case(
                base,
                "record-missing",
                EXIT_CANNOT_RUN,
                ("docs/migration/lsp.md does not exist",),
                areas=("knowledge", "research"),
            ),
            # A scan root that is absent means the reader scan cannot run.
            case(
                base,
                "no-scan-root",
                EXIT_CANNOT_RUN,
                ("scripts does not exist",),
                roots=("crates", ".replen"),
            ),
            # A tree with no code under the roots is a scan that read nothing,
            # which has proven nothing.
            case(
                base,
                "nothing-to-scan",
                EXIT_CANNOT_RUN,
                ("a scan that read nothing has proven nothing",),
                write_module=False,
            ),
            # A siblings directory that is absent cannot be asked about, so the
            # absence is not proven. The case points the check at a path that
            # does not exist.
            case(
                base,
                "siblings-absent",
                EXIT_CANNOT_RUN,
                ("does not exist: the retired paths cannot be asked about",),
                sibling_missing=True,
            ),
            # One defect does not hide another: a recreated path and a missing
            # reference are both reported in one run.
            case(
                base,
                "two-defects",
                EXIT_VIOLATION,
                ("research-mcp:1: absent:", "docs/migration/lsp.md:1: reference:"),
                present=("research-mcp",),
                records={"lsp": "---\narea: lsp\n---\n"},
            ),
        )
    finally:
        try:
            shutil.rmtree(base)
        except OSError as error:
            print(
                f"FAIL  self-test fixture not removed: {base}: {error}",
                file=sys.stderr,
            )
            status = EXIT_VIOLATION
    if not all(cases):
        return EXIT_VIOLATION
    print(f"mcp retired self-test: {len(cases)} case(s) hold")
    return status


def main(argv: list[str] | None = None) -> int:
    """Check the tree, or drive the self-test; return the gate's exit code."""
    parser = argparse.ArgumentParser(
        description="Every retired MCP path is absent, referenced and unread."
    )
    parser.add_argument(
        "--check", action="store_true", help="check the tree under --root"
    )
    parser.add_argument(
        "--self-test", action="store_true", help="drive this script against fixtures"
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path.cwd(),
        help="the tree to check (default: the current directory)",
    )
    parser.add_argument(
        "--siblings",
        type=Path,
        default=None,
        help="the directory the retired checkouts lived in (default: the "
        "checkout holding --root, found by walking up to .git)",
    )
    options = parser.parse_args(argv)
    if options.self_test:
        return self_test()
    if not options.check:
        print(
            "mcp retired: nothing to do; pass --check to check a tree or "
            "--self-test to drive the fixtures",
            file=sys.stderr,
        )
        return EXIT_CANNOT_RUN
    return check(Path(options.root), options.siblings)


if __name__ == "__main__":
    sys.exit(main())
