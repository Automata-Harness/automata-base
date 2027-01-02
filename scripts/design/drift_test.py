#!/usr/bin/env python3
"""Both directions of `scripts/design/drift.py`.

A tool that has only ever run over a clean tree proves that it can count, not
that it can refuse a literal a change sneaks in. This suite builds fixture
crates under the harness's scratch root and drives the real script against them:

- the inventory counts a colour, a spacing, a glyph and a role, and the four
  categories are all present;
- a diff that adds a `Color::Rgb`, a spacing constant, a box glyph and a role
  call flags each one with its `file:line`;
- an unchanged tree matches a baseline generated from it, and a tree that grew a
  literal without updating that baseline reds;
- the committed baseline matches today's tree, so the file the gate compares to
  is the file this suite just checked;
- the `--json` documents carry the stable shape a lane reads.

Four cases remove the colour, spacing, glyph and role counts from a copy of the
script and require the inventory to lose that category. One removes the
added-line branch and requires the diff to flag nothing. One removes the
baseline comparison and requires the stale tree to pass. Each refusal therefore
belongs to the check and not to the fixture.

The spacing category is proven three ways, because it is the one that reads code
rather than a literal. A fixture whose only gaps are inline - `saturating_sub`,
`saturating_add`, `+ N` and a `format!` indent - is counted; narrowing the
detector to named constants loses it; and removing the layout-axis bound counts
a scroll position, an index and a count that are not spacing. A second fixture
holds `row + 13`, `column + 9` and `cells + 17` - a Levenshtein index and a
`String` capacity - and removing the `NOT_A_GAP` exclusion counts all three. A
third holds `area.y + 13`, `rect.x + 13` and `rect.h - 5`, coordinate insets the
inventory must keep, and excluding a coordinate loses its value. A fourth holds
a quoted `"width-3"`, which is a label and not arithmetic, and removing the
literal mask counts it. A fixture whose spacings include 10 proves the numeric
sort, and removing that branch puts 10 before 3. Two more pin the disclosure:
`String::with_capacity(width + 2)` counts its 2, while `let w = cells + 4` - a
capacity used as a width - counts nothing, so the docstring's stated miss is a
case and not a claim.

The fixture root follows the harness's scratch helper: `REPLEN_TEST_TMPDIR` when it
is set (and it must exist), `/tmp/opencode` otherwise, never the checkout and
never the process temporary directory. Each case gets its own `mkdtemp` under
that root, and every fixture is removed; a cleanup that cannot remove its
directory raises instead of being ignored.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed,
2 could not run (the script is missing or the fixture root cannot be acquired).
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING, cast

if TYPE_CHECKING:
    from collections.abc import Callable

HERE = Path(__file__).resolve().parent
DRIFT = HERE / "drift.py"
SCRATCH_NAME = "replen-drift-test"

CASES: list[tuple[str, Callable[[Path], None]]] = []

SOURCE = """\
pub fn pane(theme: &Theme) {
    let accent = Color::Rgb(224, 164, 88);
    let named = "#e0a458";
    const GAP: usize = 7;
    let inner = Margin { vertical: 2, horizontal: 2 };
    let rule = "\u2502";
    let spinner: [char; 2] = ['~', '-'];
    let danger = Style::new().fg(theme.danger());
    let accent = Style::new().fg(theme.accent());
}
"""

# A pane whose only gaps are inline: no named constant, no margin, no repeat.
# The format! indent (2) is distinct from the three arithmetic values, so the
# indent detector can be removed on its own and the count moves.
INLINE = """\
pub fn inline(height: u16, width: u16) {
    let room = width.saturating_sub(8);
    let span = height.saturating_add(3);
    let line = format!("  {}", room);
    let room = room + 4;
}
"""

# Arithmetic on a scroll position, an index and a count: none of it is spacing,
# so the layout-axis bound must keep all three out of the inventory.
NON_GAP = """\
pub fn scroll(app: &App, index: usize, count: usize) {
    let next = self.scroll.saturating_add(1);
    let at = index + 1;
    let left = count - 1;
}
"""

# Names that read as a pane axis but are an index or a byte capacity: `row` and
# `column` are Levenshtein positions and `cells` is a `String` capacity. Each
# value is distinct from the others so the fixture can name which one leaked.
INDEX = """\
pub fn matrix(row: usize, column: usize, cells: usize) {
    let next = row + 13;
    let previous = column + 9;
    let mut out = String::with_capacity(cells + 17);
}
"""

# Coordinate insets: `area.y + 13` and `rect.x + 13` are the vertical and
# horizontal insets of a pane, and a spacing step written on a coordinate is
# exactly what the inventory exists to count. They must stay in it.
COORDINATE = """\
pub fn inset(area: Rect, rect: Rect) {
    let y = area.y + 13;
    let x = rect.x + 13;
    let h = rect.h - 5;
}
"""

# The two sides of the bound, side by side. `String::with_capacity(width + 2)`
# is a capacity expression on a *coordinate*, so the 2 counts - the capacity is
# not what the scan reads, `width` is. `let w = cells + 4` is the real false
# negative the docstring names: a capacity value used as a width, where the 4
# is dropped with the name.
CAPACITY_ON_WIDTH = """\
pub fn capacity(width: u16) {
    let mut out = String::with_capacity(width + 2);
}
"""

CAPACITY_AS_WIDTH = """\
pub fn as_width(cells: usize) {
    let w = cells + 4;
}
"""

# Quoted arithmetic-looking strings: `"cell-1"` is a name and `"width-3"` is a
# label, not `width` minus three. The mask must blank the literal before the
# axis scan reads it, or the label enters the inventory as spacing.
QUOTED = """\
pub fn label(width: usize) {
    let name = "cell-1";
    let note = "width-3";
    let shown = width + 6;
}
"""

# Three spacing values whose string order (1, 10, 3) differs from their numeric
# order (1, 3, 10), so a string sort is caught.
MULTI_DIGIT = """\
pub fn gaps(width: u16) {
    const GAP: usize = 10;
    let a = width.saturating_sub(3);
    let b = width.saturating_sub(1);
}
"""

# The colour line the growth case appends: a literal the baseline does not hold.
GROWN = '    let extra = "#123456";\n'

ADDED_DIFF = (
    "diff --git a/crates/replen-tui/src/pane.rs b/crates/replen-tui/src/pane.rs\n"
    "--- a/crates/replen-tui/src/pane.rs\n"
    "+++ b/crates/replen-tui/src/pane.rs\n"
    "@@ -0,0 +10,4 @@\n"
    "+    let accent = Color::Rgb(1, 2, 3);\n"
    "+    const GAP: usize = 9;\n"
    '+    let rule = "\u2502";\n'
    "+    let style = Style::new().fg(theme.danger());\n"
)

COLOUR_CALL = "        found.extend(colour_occurrences(line_text, str(path), offset))\n"
SPACING_CALL = (
    "        found.extend(spacing_occurrences(line_text, str(path), offset))\n"
)
GLYPH_CALL = "        found.extend(glyph_occurrences(line_text, str(path), offset))\n"
ROLE_CALL = "        found.extend(role_occurrences(line_text, str(path), offset))\n"
ADDED_BRANCH = '        if line.startswith("+"):\n'
BASELINE_GUARD = "        if now == was:\n            continue\n"
AXIS_CALL = "    found.extend(axis_spacing_occurrences(text, path, line))\n"
INDENT_CALL = "    found.extend(indent_spacing_occurrences(text, path, line))\n"
AXIS_BOUND = '        if is_layout_name(last_segment(match.group("receiver")))\n'
ADD_BOUND = '        if is_layout_name(last_segment(match.group("left")))\n'
NUMERIC_SORT = '    if category == "spacings":\n'
NOT_A_GAP_GUARD = "    if name in NOT_A_GAP:\n        return False\n"
MASK_CALL = "    code = mask_literals(text)\n"
COORDINATE_EXCLUSION = '        "row",\n        "col",\n'

INVENTORY_KEYS = {"mode", "matches_baseline", "categories"}
DIFF_KEYS = {"mode", "added"}
CATEGORY_KEYS = {"count", "values"}


class CannotRunError(Exception):
    """The fixture root or the script could not be acquired, which is exit 2."""


def case(name: str) -> Callable[[Callable[[Path], None]], Callable[[Path], None]]:
    """Register one case under the name the digest prints."""

    def register(function: Callable[[Path], None]) -> Callable[[Path], None]:
        CASES.append((name, function))
        return function

    return register


def scratch_root() -> Path:
    """Where fixtures live: `REPLEN_TEST_TMPDIR` when set, `/tmp/opencode` otherwise."""
    configured = os.environ.get("REPLEN_TEST_TMPDIR") or ""
    if configured:
        base = Path(configured)
        if not base.is_dir():
            raise CannotRunError(
                f"REPLEN_TEST_TMPDIR names {base}, which is not an existing directory"
            )
    else:
        base = Path("/tmp/opencode")
    root = base / SCRATCH_NAME
    try:
        root.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        raise CannotRunError(
            f"the fixture root {root} could not be created: {error}"
        ) from error
    return root


def make_fixture() -> Path:
    """Return a fresh directory for one case."""
    try:
        return Path(tempfile.mkdtemp(prefix="fixture-", dir=scratch_root()))
    except OSError as error:
        raise CannotRunError(f"the fixture could not be created: {error}") from error


def write_crate(root: Path, source: str = SOURCE) -> Path:
    """Write a TUI-crate-shaped fixture and return its root."""
    src = root / "crate" / "src"
    themes = root / "crate" / "themes"
    src.mkdir(parents=True, exist_ok=True)
    themes.mkdir(parents=True, exist_ok=True)
    (src / "pane.rs").write_text(source, encoding="utf-8")
    (themes / "default.toml").write_text('surface = "#010203"\n', encoding="utf-8")
    return root / "crate"


def run(*args: str, script: Path = DRIFT) -> subprocess.CompletedProcess[str]:
    """Run the real script, or a mutated copy of it, with the given arguments."""
    return subprocess.run(
        [sys.executable, str(script), *args],
        capture_output=True,
        text=True,
        check=False,
    )


def check(result: subprocess.CompletedProcess[str], expected: int) -> None:
    """Assert a result's exit code, with both streams in the failure message."""
    assert result.returncode == expected, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )


def payload(result: subprocess.CompletedProcess[str]) -> dict[str, object]:
    """Parse a `--json` document, asserting it is an object."""
    try:
        document = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(f"not JSON: {result.stdout}{result.stderr}") from error
    assert isinstance(document, dict), result.stdout
    return cast("dict[str, object]", document)


def categories(document: dict[str, object]) -> dict[str, dict[str, object]]:
    """Return the per-category records of an inventory document."""
    found = document.get("categories")
    assert isinstance(found, dict), document
    result: dict[str, dict[str, object]] = {}
    for name, record in found.items():
        assert isinstance(record, dict), record
        result[str(name)] = record
    return result


def values(document: dict[str, object], category: str) -> list[str]:
    """Return one category's sorted values from an inventory document."""
    record = categories(document)[category]
    members = record.get("values")
    assert isinstance(members, list), record
    return [str(member) for member in members]


def added(document: dict[str, object]) -> list[dict[str, object]]:
    """Return the added-occurrence records of a diff document."""
    records = document.get("added")
    assert isinstance(records, list), document
    out: list[dict[str, object]] = []
    for record in records:
        assert isinstance(record, dict), record
        out.append(record)
    return out


def baseline_of(root: Path, crate: Path) -> Path:
    """Generate a baseline from a fixture tree and return its path."""
    result = run("--inventory", "--no-check", "--root", str(crate))
    check(result, 0)
    path = root / "inventory.txt"
    path.write_text(result.stdout, encoding="utf-8")
    return path


def mutated(root: Path, old: str, new: str) -> Path:
    """Return a copy of the script with one guard replaced, proving it applied."""
    source = DRIFT.read_text(encoding="utf-8")
    assert source.count(old) == 1, f"the guard site moved: {old!r}"
    target = root / "drift-mutated.py"
    target.write_text(source.replace(old, new), encoding="utf-8")
    return target


def mutated_many(root: Path, edits: list[tuple[str, str]]) -> Path:
    """Return a copy of the script with several guards replaced, each proved."""
    source = DRIFT.read_text(encoding="utf-8")
    for old, new in edits:
        assert source.count(old) == 1, f"the guard site moved: {old!r}"
        source = source.replace(old, new)
    target = root / "drift-mutated.py"
    target.write_text(source, encoding="utf-8")
    return target


def spacing_values(root: Path, source: str, script: Path | None = None) -> list[str]:
    """Write one fixture source and return its spacing values."""
    crate = write_crate(root, source)
    arguments = ["--inventory", "--no-check", "--root", str(crate), "--json"]
    result = run(*arguments, script=script) if script else run(*arguments)
    check(result, 0)
    return values(payload(result), "spacings")


def remove_fixture(root: Path, name: str) -> None:
    """Remove a fixture, and say so if it cannot."""
    if not root.exists():
        return

    def retry(
        function: Callable[[str], object], path: str, _error: BaseException
    ) -> None:
        try:
            Path(path).chmod(0o700)
            function(path)
        except OSError as error:
            raise AssertionError(
                f"{name}: could not remove the fixture at {root}: {error}"
            ) from error

    try:
        shutil.rmtree(root, onexc=retry)
    except OSError as error:
        raise AssertionError(
            f"{name}: the fixture at {root} could not be removed: {error}"
        ) from error


@case("the inventory counts colours, spacings, glyphs and roles")
def _(root: Path) -> None:
    crate = write_crate(root)
    result = run("--inventory", "--no-check", "--root", str(crate), "--json")
    check(result, 0)
    document = payload(result)
    assert document.get("mode") == "inventory", document
    assert values(document, "colours") == ["#010203", "#e0a458", "rgb(224,164,88)"], (
        values(document, "colours")
    )
    assert values(document, "spacings") == ["2", "7"], values(document, "spacings")
    assert values(document, "glyphs") == ["-", "~", "\u2502"], values(
        document, "glyphs"
    )
    assert values(document, "roles") == ["accent", "danger"], values(document, "roles")
    for category in ("colours", "spacings", "glyphs", "roles"):
        record = categories(document)[category]
        assert set(record) == CATEGORY_KEYS, record
        assert record.get("count") == len(values(document, category)), record


@case("an added literal is flagged with its file:line")
def _(root: Path) -> None:
    diff = root / "change.diff"
    diff.write_text(ADDED_DIFF, encoding="utf-8")
    result = run("--diff", "--diff-file", str(diff), "--json")
    check(result, 1)
    document = payload(result)
    assert document.get("mode") == "diff", document
    found = added(document)
    pairs = {
        (record.get("line"), record.get("category"), record.get("value"))
        for record in found
    }
    assert pairs == {
        (10, "colours", "rgb(1,2,3)"),
        (11, "spacings", "9"),
        (12, "glyphs", "\u2502"),
        (13, "roles", "danger"),
    }, pairs
    assert all(str(record.get("file", "")).endswith("pane.rs") for record in found), (
        found
    )


@case("an unchanged tree matches its baseline")
def _(root: Path) -> None:
    crate = write_crate(root)
    baseline = baseline_of(root, crate)
    result = run(
        "--inventory", "--root", str(crate), "--baseline", str(baseline), "--json"
    )
    check(result, 0)
    document = payload(result)
    assert document.get("matches_baseline") is True, document


@case("a count that grew without a baseline update reds")
def _(root: Path) -> None:
    crate = write_crate(root)
    baseline = baseline_of(root, crate)
    with (crate / "src" / "pane.rs").open("a", encoding="utf-8") as handle:
        handle.write(GROWN)
    result = run("--inventory", "--root", str(crate), "--baseline", str(baseline))
    check(result, 1)
    assert "colours" in result.stderr, result.stderr
    assert "#123456" in result.stderr, result.stderr


@case("the committed baseline matches today's tree")
def _(_root: Path) -> None:
    result = run("--inventory")
    check(result, 0)
    lines = result.stdout.splitlines()
    assert len(lines) == 4, result.stdout
    names = [line.split(" ", 1)[0] for line in lines]
    assert names == ["colours", "spacings", "glyphs", "roles"], names
    assert "drift:" not in result.stderr, result.stderr


@case("the inventory JSON carries the stable shape a lane reads")
def _(root: Path) -> None:
    crate = write_crate(root)
    result = run("--inventory", "--no-check", "--root", str(crate), "--json")
    document = payload(result)
    assert set(document) == INVENTORY_KEYS, document
    assert set(categories(document)) == {"colours", "spacings", "glyphs", "roles"}, (
        categories(document)
    )
    diff = root / "change.diff"
    diff.write_text(ADDED_DIFF, encoding="utf-8")
    result = run("--diff", "--diff-file", str(diff), "--json")
    assert set(payload(result)) == DIFF_KEYS, payload(result)


@case("removing the colour count drops colours from the inventory")
def _(root: Path) -> None:
    crate = write_crate(root)
    script = mutated(root, COLOUR_CALL, "        pass  # colour count removed\n")
    result = run(
        "--inventory", "--no-check", "--root", str(crate), "--json", script=script
    )
    check(result, 0)
    assert values(payload(result), "colours") == [], payload(result)


@case("removing the spacing count drops spacings from the inventory")
def _(root: Path) -> None:
    crate = write_crate(root)
    script = mutated(root, SPACING_CALL, "        pass  # spacing count removed\n")
    result = run(
        "--inventory", "--no-check", "--root", str(crate), "--json", script=script
    )
    check(result, 0)
    assert values(payload(result), "spacings") == [], payload(result)


@case("removing the glyph count drops glyphs from the inventory")
def _(root: Path) -> None:
    crate = write_crate(root)
    script = mutated(root, GLYPH_CALL, "        pass  # glyph count removed\n")
    result = run(
        "--inventory", "--no-check", "--root", str(crate), "--json", script=script
    )
    check(result, 0)
    assert values(payload(result), "glyphs") == [], payload(result)


@case("removing the role count drops roles from the inventory")
def _(root: Path) -> None:
    crate = write_crate(root)
    script = mutated(root, ROLE_CALL, "        pass  # role count removed\n")
    result = run(
        "--inventory", "--no-check", "--root", str(crate), "--json", script=script
    )
    check(result, 0)
    assert values(payload(result), "roles") == [], payload(result)


@case("removing the added-line branch reports no addition")
def _(root: Path) -> None:
    diff = root / "change.diff"
    diff.write_text(ADDED_DIFF, encoding="utf-8")
    script = mutated(root, ADDED_BRANCH, "        if False:\n")
    result = run("--diff", "--diff-file", str(diff), "--json", script=script)
    check(result, 0)
    assert added(payload(result)) == [], payload(result)


@case("removing the baseline comparison hides the drift")
def _(root: Path) -> None:
    crate = write_crate(root)
    baseline = baseline_of(root, crate)
    with (crate / "src" / "pane.rs").open("a", encoding="utf-8") as handle:
        handle.write(GROWN)
    script = mutated(root, BASELINE_GUARD, "        continue\n")
    result = run(
        "--inventory", "--root", str(crate), "--baseline", str(baseline), script=script
    )
    check(result, 0)


@case("an added inline gap is flagged with its file:line")
def _(root: Path) -> None:
    diff = root / "change.diff"
    diff.write_text(
        "--- a/crates/replen-tui/src/pane.rs\n"
        "+++ b/crates/replen-tui/src/pane.rs\n"
        "@@ -0,0 +4,3 @@\n"
        "+    let top = area.height.saturating_add(9);\n"
        "+    let inset = area.y + 13;\n"
        '+    let line = format!("   {}", name);\n',
        encoding="utf-8",
    )
    result = run("--diff", "--diff-file", str(diff), "--json")
    check(result, 1)
    pairs = {
        (record.get("line"), record.get("value")) for record in added(payload(result))
    }
    assert pairs == {(4, "9"), (5, "13"), (6, "3")}, pairs


@case("an inline-only gap is counted as spacing")
def _(root: Path) -> None:
    assert spacing_values(root, INLINE) == ["2", "3", "4", "8"], spacing_values(
        root, INLINE
    )


@case("narrowing the detector to named constants loses the inline gap")
def _(root: Path) -> None:
    script = mutated_many(
        root,
        [
            (AXIS_CALL, "    pass  # inline axis gap removed\n"),
            (INDENT_CALL, "    pass  # inline indent removed\n"),
        ],
    )
    assert spacing_values(root, INLINE, script) == [], spacing_values(
        root, INLINE, script
    )


@case("removing the axis-arithmetic detector drops the inline value")
def _(root: Path) -> None:
    script = mutated(root, AXIS_CALL, "    pass  # inline axis gap removed\n")
    found = spacing_values(root, INLINE, script)
    assert found == ["2"], found


@case("removing the indent detector drops the format indent")
def _(root: Path) -> None:
    script = mutated(root, INDENT_CALL, "    pass  # inline indent removed\n")
    found = spacing_values(root, INLINE, script)
    assert found == ["3", "4", "8"], found


@case("arithmetic on a scroll, an index and a count is not spacing")
def _(root: Path) -> None:
    assert spacing_values(root, NON_GAP) == [], spacing_values(root, NON_GAP)


@case("removing the layout-axis bound counts non-gap arithmetic")
def _(root: Path) -> None:
    script = mutated(root, AXIS_BOUND, "        if True\n")
    found = spacing_values(root, NON_GAP, script)
    assert found == ["1"], found


@case("removing the addition bound counts a non-gap addition")
def _(root: Path) -> None:
    script = mutated(root, ADD_BOUND, "        if True\n")
    found = spacing_values(root, NON_GAP, script)
    assert found == ["1"], found


@case("a row, a column and a cells count are not spacing")
def _(root: Path) -> None:
    assert spacing_values(root, INDEX) == [], spacing_values(root, INDEX)


@case("removing the not-a-gap exclusion counts a row, a column and a cells")
def _(root: Path) -> None:
    script = mutated(root, NOT_A_GAP_GUARD, "")
    found = spacing_values(root, INDEX, script)
    assert found == ["9", "13", "17"], found


@case("a coordinate inset is counted as spacing")
def _(root: Path) -> None:
    assert spacing_values(root, COORDINATE) == ["5", "13"], spacing_values(
        root, COORDINATE
    )


@case("excluding a coordinate loses its inset")
def _(root: Path) -> None:
    script = mutated(
        root,
        COORDINATE_EXCLUSION,
        '        "row",\n        "col",\n        "y",\n        "x",\n',
    )
    found = spacing_values(root, COORDINATE, script)
    assert found == ["5"], found


@case("a capacity expression on a coordinate counts the gap")
def _(root: Path) -> None:
    assert spacing_values(root, CAPACITY_ON_WIDTH) == ["2"], spacing_values(
        root, CAPACITY_ON_WIDTH
    )


@case("a capacity used as a width is the documented false negative")
def _(root: Path) -> None:
    assert spacing_values(root, CAPACITY_AS_WIDTH) == [], spacing_values(
        root, CAPACITY_AS_WIDTH
    )


@case("a quoted arithmetic-looking string is not spacing")
def _(root: Path) -> None:
    assert spacing_values(root, QUOTED) == ["6"], spacing_values(root, QUOTED)


@case("removing the literal mask counts the quoted label as spacing")
def _(root: Path) -> None:
    script = mutated(root, MASK_CALL, "    code = text\n")
    found = spacing_values(root, QUOTED, script)
    assert found == ["3", "6"], found


@case("spacings sort numerically, not as strings")
def _(root: Path) -> None:
    assert spacing_values(root, MULTI_DIGIT) == ["1", "3", "10"], spacing_values(
        root, MULTI_DIGIT
    )


@case("a string sort of spacings puts 10 before 3")
def _(root: Path) -> None:
    script = mutated(root, NUMERIC_SORT, "    if False:\n")
    found = spacing_values(root, MULTI_DIGIT, script)
    assert found == ["1", "10", "3"], found


def main() -> int:
    if not DRIFT.exists():
        print(f"cannot run: {DRIFT} does not exist", file=sys.stderr)
        return 2
    try:
        scratch_root()
    except CannotRunError as error:
        print(f"cannot run: {error}", file=sys.stderr)
        return 2

    failures = 0
    for name, function in CASES:
        try:
            root = make_fixture()
        except CannotRunError as error:
            print(f"cannot run: {error}", file=sys.stderr)
            return 2
        try:
            function(root)
        except CannotRunError as error:
            print(f"cannot run: {error}", file=sys.stderr)
            return 2
        except AssertionError as error:
            failures += 1
            print(f"FAIL  {name}")
            print(f"      {error}")
        except Exception:
            failures += 1
            print(f"ERROR {name}")
            raise
        else:
            print(f"ok    {name}")
        finally:
            remove_fixture(root, name)

    total = len(CASES)
    if failures:
        print(f"\n{failures} of {total} failed")
        return 1
    print(f"\n{total} cases pass")
    return 0


if __name__ == "__main__":
    sys.exit(main())
