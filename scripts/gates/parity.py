#!/usr/bin/env python3
"""The migration parity gate: a record's kept and dropped claims, checked.

`scripts/gates/parity.sh <area>` reads `docs/migration/<area>.md` and asks the
two questions the record answers about itself, and that no model is needed to
settle:

1. every **kept** behaviour names a test in this tree that exercises it - a
   `cargo test` filter, which must match at least one test the named package
   lists, or a path, which must exist;
2. every **dropped** behaviour names the item that dropped it, and that item is
   on the board.

The two claim tables are found by their header, not by position: the table whose
second column is `Test` is the kept table, the one whose second column is `Item`
is the dropped table. Any other table is prose and is not read, with one
exception: the tool inventory, whose second column is `Home`, because that table
is the one place a capability can disappear without a claim changing.

The tool inventory is checked against `TOOL_SETS`, the reference's own assertion
about the surface it exposed. Before that check existed, deleting `hover`,
`changed_files` and `workspace_symbols` from `docs/migration/lsp.md` left
`parity.sh lsp` at exit 0 - measured twice, by two reviewers - because every
claim the record makes stayed true while its inventory shrank. A count would
catch the deletion; a named set catches the substitution as well, so the set is
what the gate holds. An extra row is allowed: a capability this tree added is
the record's to document. A record whose area the gate holds no expected set for
must declare `tools: <count>` in front matter, and a record that declares
neither is red - a record that stopped declaring is a record that stopped being
checkable.

A record with nothing mechanically checkable to say declares it in front matter
rather than being silently skipped:

    ---
    area: knowledge
    parity: unverifiable
    parity-owner: X7.9
    parity-reason: no behaviour moved; the record documents the licence gate
    ---

The gate prints the declaration and its reason. It refuses one whose owning item
is no longer on the board or is `closed`, because a declaration is a promise a
live item still owes, not a permanent exemption. A record with no `parity:` field
and no claim table is red: a record that claims parity in prose only must not
pass by being unreadable to this script.

A record that declares `parity: checked` must carry at least one claim; a green
over an empty claim set would prove nothing.

Exit codes follow the gate convention: 0 every claim holds, 1 a claim does not,
2 the gate could not run (no record for the area, an unreadable record, no board,
no `cargo` when a filter has to be resolved).

The self-test is `scripts/gates/parity_test.py`: it plants one false claim in
each direction and proves each red, then removes the check and proves the same
fixture green, so the refusal is the check's and not the fixture's. It does the
same for the tool inventory: a table with a row deleted reds naming the tool, a
table with a row this tree added stays green, and removing the check turns the
first fixture green again.
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

MIGRATION = Path("docs/migration")
# The flip (H8.115e) renamed the workspace directory to `.replen`, and H8.115g
# closed the migration window. `workspace.py` is the one implementation of the
# name; this script repeats the one name rather than importing across
# directories.
WORKSPACE_NAMES = (".replen",)
BOARD_PROBE = "todo"
STATES = ("open", "in-progress", "in-review", "closed")

# A table's separator row: `---`, `:--`, `--:` and `:-:` in any length >= 3.
SEPARATOR = re.compile(r"^:?-{3,}:?$")
# `cargo test -- --list` prints one `<name>: test` line per test.
TEST_NAME = re.compile(r"^(?P<name>\S.*): test$")
# An area is a bare record name: it may not escape `docs/migration/`.
AREA = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_-]*$")
# `main` takes the program name and one area, and nothing else.
USAGE_ARGS = 2
# The tool inventory's second column, and the front-matter field a record whose
# area this gate holds no expected set for declares its surface with.
TOOL_COLUMN = "home"
TOOL_COUNT = "tools"

# The reference's own tool set, per area: every name the record's inventory must
# still account for.
#
# A tool table is the one place a capability can disappear without a claim
# changing: the kept and dropped tables can stay true while the inventory
# shrinks, and until H8.156 nothing read it. A count declared in the record
# would catch that deletion; a named set catches a substitution too, which is
# why the set is here.
#
# Each entry is the reference's own assertion about itself, not a reading of the
# record: `tests/tool_contract.rs::the_registered_tool_set_is_exact` in
# `~/workspace/experimental/lsp-mcp` (read at `92eba08`), `research-mcp` (read
# at `546dabb`) and `knowledge-mcp`, the checkouts each record names. The
# record's table is a claim about that set, so the check is one-way: every
# expected tool must be a row, and a row naming a capability this tree added is
# the record's to document.
TOOL_SETS: dict[str, frozenset[str]] = {
    "knowledge": frozenset(
        {
            "recall",
            "context_for_task",
            "get",
            "related",
            "decisions_for",
            "constraints_for",
            "index_status",
            "reindex",
        }
    ),
    "lsp": frozenset(
        {
            "diagnostics",
            "lint",
            "check_varo_rules",
            "find_symbol",
            "find_references",
            "definition",
            "navigate",
            "hover",
            "completion",
            "signature_help",
            "document_symbols",
            "workspace_symbols",
            "call_hierarchy",
            "binding_usage",
            "code_actions",
            "execute_command",
            "blast_radius",
            "rename",
            "apply_fix",
            "tests_for_file",
            "preview_edit",
            "replace_symbol_body",
            "safe_delete_symbol",
            "server_status",
            "changed_files",
            "tidy_findings",
        }
    ),
    "research": frozenset({"citations", "get", "library", "search"}),
}


class CannotRunError(Exception):
    """The gate could not ask its question, which is exit 2."""


def strip_ticks(cell: str) -> str:
    """Strip the backticks and whitespace a table cell is written inside."""
    return cell.strip().strip("`").strip()


def cells(line: str) -> list[str]:
    """Split a markdown table row into its cells."""
    body = line.strip()
    body = body.removeprefix("|")
    body = body.removesuffix("|")
    return [cell.strip() for cell in body.split("|")]


def is_row(line: str) -> bool:
    """Say whether `line` is a markdown table row."""
    return line.lstrip().startswith("|")


def is_separator(line: str) -> bool:
    """Say whether `line` is the `|---|` separator under a table row."""
    if not is_row(line):
        return False
    parts = cells(line)
    return bool(parts) and all(SEPARATOR.match(part) for part in parts)


def front_matter(text: str) -> dict[str, str] | None:
    """Read the record's `key: value` front matter, or None when it has none.

    An opening `---` with no closing one is an unreadable record, not a record
    without front matter: the gate cannot tell where the fields end, so it says
    so instead of reading the prose as claims.
    """
    lines = text.split("\n")
    if not lines or lines[0].strip() != "---":
        return None
    fields: dict[str, str] = {}
    for line in lines[1:]:
        if line.strip() == "---":
            return fields
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        key, separator, value = line.partition(":")
        if separator:
            fields[key.strip()] = value.strip()
    msg = "the record's front matter is not terminated by `---`"
    raise CannotRunError(msg)


def tables(text: str) -> list[tuple[list[str], list[tuple[int, list[str]]]]]:
    """Return every table's header and its rows, each row with its 1-based line.

    A table starts at a row followed by a separator and ends at the first line
    that is not a row, which is the shape `docs/migration/**` is written in.
    Nothing here decides what a table means: `claim_tables` and `tool_rows` do,
    by their header.
    """
    lines = text.split("\n")
    found: list[tuple[list[str], list[tuple[int, list[str]]]]] = []
    index = 0
    while index + 1 < len(lines):
        if is_row(lines[index]) and is_separator(lines[index + 1]):
            header = cells(lines[index])
            rows: list[tuple[int, list[str]]] = []
            index += 2
            while index < len(lines) and is_row(lines[index]):
                rows.append((index + 1, cells(lines[index])))
                index += 1
            found.append((header, rows))
            continue
        index += 1
    return found


def claim_tables(
    text: str,
) -> tuple[list[tuple[int, list[str]]], list[tuple[int, list[str]]]]:
    """Return the kept and dropped rows, each with its 1-based line number.

    A row is claimed only by a table whose header says so - `Test` for kept,
    `Item` for dropped - so a record can carry any other table it likes.
    """
    kept: list[tuple[int, list[str]]] = []
    dropped: list[tuple[int, list[str]]] = []
    for header, rows in tables(text):
        second = header[1].lower() if len(header) > 1 else ""
        if second == "test":
            kept.extend(rows)
        elif second == "item":
            dropped.extend(rows)
    return kept, dropped


def tool_rows(text: str) -> list[tuple[int, list[str]]]:
    """Return the tool inventory's rows, each with its 1-based line number.

    The inventory is the table whose second column is `Home`, written
    `| Tool | Home | Verdict |`. A wire-format table beside it (`| ... | Here |
    ... |`) is prose, so the header is what decides.
    """
    rows: list[tuple[int, list[str]]] = []
    for header, table in tables(text):
        if len(header) > 1 and header[1].lower() == TOOL_COLUMN:
            rows.extend(table)
    return rows


def listed_tests(tree: Path, package: str, cache: dict[str, list[str]]) -> list[str]:
    """Every test name `cargo test -p <package> -- --list` prints.

    The list is what makes "the filter matches at least one test" a claim about
    the tree rather than about the record's spelling. It is cached per package
    because a record may name several filters over one crate.
    """
    if package in cache:
        return cache[package]
    try:
        result = subprocess.run(
            ["cargo", "test", "-p", package, "--locked", "--", "--list"],
            cwd=tree,
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as error:
        msg = f"cargo could not be run: {error}"
        raise CannotRunError(msg) from error
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip().splitlines()
        tail = detail[-1] if detail else "no output"
        msg = f"cargo test --list failed for {package}: {tail}"
        raise CannotRunError(msg)
    names: list[str] = []
    for line in result.stdout.splitlines():
        match = TEST_NAME.match(line.strip())
        if match:
            names.append(match.group("name"))
    cache[package] = names
    return names


def cargo_reason(target: str, tree: Path, cache: dict[str, list[str]]) -> str | None:
    """Why a `cargo test` claim does not hold, or None when it does."""
    tokens = target.split()
    package = None
    for index, token in enumerate(tokens):
        if token in ("-p", "--package") and index + 1 < len(tokens):
            package = tokens[index + 1]
    if package is None:
        return "names a `cargo test` with no `-p <package>`"
    if "--" not in tokens:
        return "names a `cargo test` with no `-- <filter>`"
    split = tokens.index("--")
    needle = " ".join(tokens[split + 1 :]).strip()
    if not needle:
        return "names a `cargo test` with an empty filter"
    names = listed_tests(tree, package, cache)
    if not any(needle in name for name in names):
        return f"filter {needle!r} matches none of the {len(names)} test(s) {package} lists"
    return None


def kept_verdicts(
    kept: list[tuple[int, list[str]]], tree: Path, cache: dict[str, list[str]]
) -> dict[int, str]:
    """Return a reason per kept row whose claim does not hold, keyed by line."""
    verdicts: dict[int, str] = {}
    for number, row in kept:
        behaviour = strip_ticks(row[0]) if row else ""
        target = strip_ticks(row[1]) if len(row) > 1 else ""
        if not behaviour:
            verdicts[number] = "names no behaviour"
            continue
        if not target:
            verdicts[number] = "names no test"
            continue
        if target.startswith("cargo test"):
            reason = cargo_reason(target, tree, cache)
        elif (tree / target).is_file():
            reason = None
        else:
            reason = f"names {target}, which is not a file in this tree"
        if reason is not None:
            verdicts[number] = reason
    return verdicts


def dropped_verdicts(
    dropped: list[tuple[int, list[str]]], board: Path
) -> dict[int, str]:
    """Return a reason per dropped row whose claim does not hold, keyed by line."""
    verdicts: dict[int, str] = {}
    for number, row in dropped:
        behaviour = strip_ticks(row[0]) if row else ""
        item = strip_ticks(row[1]) if len(row) > 1 else ""
        if not behaviour:
            verdicts[number] = "names no behaviour"
            continue
        if not item:
            verdicts[number] = "names no item"
            continue
        path = board / f"{item}.md"
        if not path.is_file():
            verdicts[number] = f"names {item}, which is not on the board ({path})"
            continue
        fields = front_matter(path.read_text(encoding="utf-8")) or {}
        if fields.get("id") != item:
            verdicts[number] = f"{path} declares id {fields.get('id')!r}, not {item!r}"
    return verdicts


def declared_count(fields: dict[str, str]) -> tuple[int | None, str | None]:
    """Return the record's `tools:` count, or why the value it wrote is not one."""
    raw = fields.get(TOOL_COUNT)
    if raw is None:
        return None, None
    value = strip_ticks(raw)
    if not value.isdigit():
        return None, f"declares `{TOOL_COUNT}: {raw}`, which is not a count"
    return int(value), None


def tool_verdicts(
    area: str, text: str, fields: dict[str, str]
) -> tuple[list[str], int, int]:
    """Why the record's tool inventory does not account for its surface.

    Returns the problems (empty when every tool the record is held to is a row),
    the number of inventory rows, and the number of tools expected. A record is
    held to `TOOL_SETS` when the gate knows its area and to its own `tools:`
    count otherwise; a record held to neither is a red, because a record that
    stopped declaring is a record that stopped being checkable.
    """
    names = [strip_ticks(row[0]) if row else "" for _, row in tool_rows(text)]
    expected = TOOL_SETS.get(area)
    count, problem = declared_count(fields)
    problems: list[str] = [] if problem is None else [problem]
    if expected is None and count is None:
        problems.append(
            f"declares no `{TOOL_COUNT}:` count and this gate holds no expected "
            f"tool set for {area!r}: a record that stopped declaring is a record "
            "that stopped being checkable"
        )
        return problems, len(names), 0
    problems.extend("a tool row names no tool" for name in names if not name)
    if expected is not None:
        problems.extend(
            f"tool {name} is missing from the tool inventory"
            for name in sorted(expected - set(names))
        )
    if count is not None and count != len(names):
        problems.append(
            f"declares {count} tool(s) and the tool inventory has {len(names)} row(s)"
        )
    held = len(expected) if expected is not None else count or 0
    return problems, len(names), held


def board_dir(tree: Path) -> Path:
    """Resolve the board directory under `tree`, or raise the cannot-run."""
    board = tree / WORKSPACE_NAMES[0] / BOARD_PROBE
    if board.is_dir():
        return board
    msg = (
        f"no board: {WORKSPACE_NAMES[0]}/{BOARD_PROBE} is not a directory under {tree}"
    )
    raise CannotRunError(msg)


def unverifiable_verdicts(
    fields: dict[str, str], board: Path
) -> tuple[list[str], str, str]:
    """Report the problems with an `unverifiable` declaration, its owner and reason."""
    problems: list[str] = []
    reason = fields.get("parity-reason", "").strip()
    owner = strip_ticks(fields.get("parity-owner", ""))
    if not reason:
        problems.append("`parity: unverifiable` carries no `parity-reason`")
    if not owner:
        problems.append("`parity: unverifiable` names no `parity-owner`")
        return problems, owner, reason
    path = board / f"{owner}.md"
    if not path.is_file():
        problems.append(f"the parity owner {owner} is not on the board")
        return problems, owner, reason
    fields_of_owner = front_matter(path.read_text(encoding="utf-8")) or {}
    state = fields_of_owner.get("state")
    if state == "closed":
        problems.append(
            f"the parity owner {owner} is closed: a declaration is a promise a "
            "live item owes, not an exemption"
        )
    elif state not in STATES:
        problems.append(
            f"the parity owner {owner} has state {state!r}, not one of {STATES}"
        )
    return problems, owner, reason


def verdict_line(kind: str, row: list[str], reason: str | None) -> str:
    """One line per check: what was claimed, and whether it holds."""
    label = strip_ticks(row[0]) if row else ""
    target = strip_ticks(row[1]) if len(row) > 1 else ""
    head = f"{kind:8}{label} -> {target}" if target else f"{kind:8}{label}"
    return f"{head}: ok" if reason is None else f"{head}: FAIL: {reason}"


def check(area: str, tree: Path) -> int:
    """Check one area's record against its tree; return the exit code."""
    record = MIGRATION / f"{area}.md"
    if not record.is_file():
        msg = f"no migration record for {area}: {record} does not exist"
        raise CannotRunError(msg)
    try:
        text = record.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as error:
        msg = f"cannot read {record}: {error}"
        raise CannotRunError(msg) from error

    board = board_dir(tree)
    fields = front_matter(text)
    kept, dropped = claim_tables(text)

    if fields is not None and "area" in fields and fields["area"] != area:
        print(
            f"{record}: declares area {fields['area']!r}, not {area!r}",
            file=sys.stderr,
        )
        return 1

    parity = fields.get("parity") if fields is not None else None

    if parity == "unverifiable":
        if kept or dropped:
            print(
                f"{record}: declares unverifiable parity and also claims "
                f"{len(kept)} kept and {len(dropped)} dropped behaviour(s)",
                file=sys.stderr,
            )
            return 1
        problems, owner, reason = unverifiable_verdicts(fields or {}, board)
        if problems:
            for problem in problems:
                print(f"{record}: {problem}", file=sys.stderr)
            return 1
        print(f"{area}: unverifiable parity (owner {owner}): {reason}")
        return 0

    if parity not in (None, "checked"):
        print(
            f"{record}: `parity: {parity}` is not `checked` or `unverifiable`",
            file=sys.stderr,
        )
        return 1

    if not kept and not dropped:
        if parity == "checked":
            print(
                f"{record}: declares `parity: checked` and carries no claim "
                "table: a green over an empty claim set proves nothing",
                file=sys.stderr,
            )
        else:
            print(
                f"{record}: no `parity:` field and no claim table: a record "
                "with nothing mechanically checkable must say so, not pass "
                "unread",
                file=sys.stderr,
            )
        return 1

    tool_problems, rows, held = tool_verdicts(area, text, fields or {})
    if tool_problems:
        for problem in tool_problems:
            print(f"{record}: {problem}", file=sys.stderr)
        return 1
    print(f"{record}: {rows} tool(s) accounted for, {held} expected")

    cache: dict[str, list[str]] = {}
    kept_bad = kept_verdicts(kept, tree, cache)
    dropped_bad = dropped_verdicts(dropped, board)

    for number, row in kept:
        print(f"{record}:{number}: {verdict_line('kept', row, kept_bad.get(number))}")
    for number, row in dropped:
        print(
            f"{record}:{number}: {verdict_line('dropped', row, dropped_bad.get(number))}"
        )

    failures = len(kept_bad) + len(dropped_bad)
    if failures:
        print(
            f"{area}: {failures} claim(s) do not hold",
            file=sys.stderr,
        )
        return 1
    print(f"ok: {area} parity holds ({len(kept)} kept, {len(dropped)} dropped)")
    return 0


def main(argv: list[str]) -> int:
    """Check the named areas; return the gate's exit code."""
    if len(argv) != USAGE_ARGS:
        print("usage: parity.sh <area>", file=sys.stderr)
        return 2
    area = argv[1]
    if not AREA.match(area):
        print(
            f"parity: {area!r} is not an area name: an area is a bare record "
            f"name under {MIGRATION}/",
            file=sys.stderr,
        )
        return 2
    try:
        return check(area, Path.cwd())
    except CannotRunError as error:
        print(f"parity: cannot run: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
