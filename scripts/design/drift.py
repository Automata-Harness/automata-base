#!/usr/bin/env python3
"""Count the TUI's design literals so a contract change is a number.

The style contract (`docs/tui-style.md`) says every colour comes from a theme,
spacing is a named constant, a border glyph comes from the theme's border set,
and colour is reached through a role. A contract like that decays one literal at
a time: a `Color::Rgb` typed into a pane, a magic number used as a gap, a box
glyph pasted into a string, a `Style::new().fg(...)` closed over a raw colour.
No reviewer sees all four while reading a diff. This tool does.

- `--inventory` scans the `replen-tui` sources and prints one line per category -
  `colours`, `spacings`, `glyphs`, `roles` - with the distinct values, sorted.
  Those four lines are also the committed baseline (`docs/design/inventory.txt`),
  and the command exits 1 when the tree no longer matches that baseline. The
  tool records the change; a count that moved is a contract change somebody
  made on purpose, and the exit code is what makes it deliberate.
- `--diff <base>` runs `git diff` against a revision and names every literal the
  diff *adds*, each with its `file:line`. It exits 1 when it finds one. That is
  the check a lane runs before it reports.
- `--diff-file <path>` reads the same unified diff from a file, for a fixture or
  a tree whose base is not a git revision.

The definitions are deliberately narrow and written down here, because a
counting rule that nobody can predict is a rule nobody will keep:

- **colour**: `Color::Rgb(r, g, b)` with three numeric literals, or a
  `"#rrggbb"` string. A theme's TOML values are the second form, so the whole
  palette is in the inventory.
- **spacing**: the integer of a `const <NAME>: <int> = <n>` whose name carries a
  spacing word (`GAP`, `PAD`, `MARGIN`, `GUTTER`, ...); a literal gap in a
  `Margin { vertical: n, horizontal: n }`, a `Padding::new(...)` or a
  `" ".repeat(n)`; a literal added to or taken from a **layout axis**
  (`width.saturating_sub(8)`, `area.y.saturating_add(2)`, `used + 2`); and the
  leading spaces of a `format!` template, which is how an indent is typed.
- **glyph**: a drawing character in a string or char literal (box drawing,
  block elements, arrows, and the separators: middle dot, em dash, ellipsis,
  angle quote), plus the characters of any `[char; N]` array. Those are the
  marks the interface draws itself, as opposed to the delimiters it parses.
- **role**: the accessor in a `Style::new().fg(theme.<role>())`. That is the one
  colour call the contract allows, and the distinct set of names is the role
  vocabulary actually used.

**The layout-axis bound.** An inline `+ N` is only a gap when the value it
adjusts is a layout quantity, and the detector cannot know a variable's type
from its text. It reads the identifier instead: a name in `AXIS_WORDS`, or one
ending in a `LAYOUT_SUFFIXES` word, is a layout axis, and a name in `NOT_A_GAP`
is taken back. That is why `width.saturating_sub(8)`, `area.y.saturating_add(2)`
and `used + 2` are counted while `self.scroll.saturating_add(1)`, `row + 1` and
`cells + 2` are not.

`NOT_A_GAP` is exactly the index and capacity names - `row`, `col`, `column`,
`columns`, `cell`, `cells` - and nothing else. A coordinate is a gap far more
often than it is an index, so every coordinate (`x`, `y`, `w`, `h`, `top`,
`left`, `inner`, `outer`) is counted: `area.y + 2` and `rect.x + 3` are the
insets of a pane, and a spacing step written on a coordinate is what this
inventory exists to catch. The class the scan still misses is the mirror of
that choice - *an index used as a gap*, and *a capacity used as a width* - and
`NOT_A_GAP`'s docstring states it. The bound is a closed vocabulary on purpose:
a name it does not know is a name nobody has to guess about, and widening it is
an edit to the constant with its own baseline change.

A doc comment is not scanned for glyphs: only string and char literals are, so
the box a comment draws does not enter the inventory. Spacing is read from the
code itself, so a `const` declaration inside a test module counts like any
other - it is a literal in the tree.

Exit codes follow the gate convention: 0 clean, 1 a literal was added or the
tree drifted from its baseline, 2 the question could not be asked (no source
tree, no baseline, no git). `--json` is the stable shape a lane parses.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
"""The workspace root, three directories above `scripts/design/drift.py`."""

DEFAULT_ROOT = ROOT / "crates" / "replen-tui"
"""The crate whose sources and themes are the design surface."""

DEFAULT_BASELINE = ROOT / "docs" / "design" / "inventory.txt"
"""The committed record of the last accepted inventory."""

CATEGORIES = ("colours", "spacings", "glyphs", "roles")
"""The four counts, in the order every report prints them."""

EXIT_OK = 0
EXIT_RED = 1
EXIT_CANNOT = 2

RGB = re.compile(r"Color::Rgb\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\)")
"""A hardcoded RGB colour, only when all three channels are numeric literals."""

HEX = re.compile(r'"#([0-9a-fA-F]{6})"')
"""A `#rrggbb` colour written as a string, the form a theme uses."""

SPACING_WORDS = re.compile(
    r"(GAP|PADDING|PAD|SPACING|SPACE|MARGIN|INSET|INDENT|GUTTER|SEPARATOR)"
)
"""A const name carrying one of these words is a spacing constant."""

INT_TYPE = r"(?:usize|u8|u16|u32|u64|i32|i64)"
CONST_INT = re.compile(
    r"\b(?:pub )?const ([A-Z][A-Z0-9_]*)\s*:\s*" + INT_TYPE + r"\s*=\s*([0-9_]+)"
)
"""A named integer constant, so its value can be read when it names spacing."""

MARGIN_INT = re.compile(r"\b(?:vertical|horizontal):\s*(\d+)")
"""A literal `Margin` field, the number a layout writer types as a gap."""

PADDING_NEW = re.compile(r"Padding::new\(([^)]*)\)")
"""Numeric arguments to `Padding::new`."""

SPACES_REPEAT = re.compile(r'"\s*"\.repeat\((\d+)\)')
"""A literal run of spaces, the other way a gap is typed inline."""

AXIS_WORDS = frozenset(
    {
        "x",
        "y",
        "w",
        "h",
        "width",
        "height",
        "row",
        "rows",
        "col",
        "column",
        "columns",
        "left",
        "right",
        "top",
        "bottom",
        "inner",
        "outer",
        "cell",
        "cells",
        "space",
        "room",
        "gap",
        "pad",
        "padding",
        "indent",
        "margin",
        "used",
        "available",
        "measure",
        "track",
        "edge",
        "split",
        "drawn",
    }
)
"""Every identifier that *reads* as a layout quantity: an extent, a position, a
gap, an indent. Membership here is necessary, not sufficient; `NOT_A_GAP` takes
some of them back."""

NOT_A_GAP = frozenset(
    {
        "row",
        "col",
        "column",
        "columns",
        "cell",
        "cells",
    }
)
"""The names in `AXIS_WORDS` a text scan must not read as a gap: an index or a
capacity, never a coordinate.

`row + 1` is the next row in a Levenshtein matrix, `column + 1` the next column
in the same matrix, and `cells + 2` a `String` byte capacity - arithmetic on a
number that happens to sit in a grid, not on the grid. Every coordinate (`x`,
`y`, `w`, `h`, `top`, `left`, `inner`, `outer`) stays a genuine gap: `area.y + 2`
and `rect.x + 3` are the vertical and horizontal insets of a pane, and a
spacing step written on a coordinate is exactly what this inventory exists to
count.

The bound is not exact, and the class it still misses is *an index or a capacity
used as a gap*: a capacity value that is really a width (`let w = cells + 4`,
where `4` is a spacing step written on `cells` and the scan drops the whole
expression) or an index that is really an inset (`row + 1` in a layout loop).
The scan reads a name, not a type, so it takes the index reading and loses
those. The coordinate side is the safe error: a coordinate is a gap far more
often than an index, so it is counted, and the frame score catches the
occasional coordinate that is not.

`rows` stays a gap: a row *count* is an extent, not an index. So do `_width` and
`_height`; a bare `_w` or `_h` is a coordinate and is not a suffix here."""

LAYOUT_SUFFIXES = ("_width", "_height", "_rows", "_room")
"""A layout axis also reads as a name ending in one of these words:
`column_width`, `detail_rows`, `grid_room`."""

AXIS_ARITHMETIC = re.compile(
    r"(?P<receiver>[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*)"
    r"\.saturating_(?:add|sub)\(\s*(?P<value>\d+)\s*\)"
)
"""A layout axis moved by a literal: `width.saturating_sub(8)`."""

AXIS_ADDITION = re.compile(
    r"(?P<left>[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*)"
    r"\s*[+-]\s*(?P<value>\d+)\b"
)
"""A layout axis plus or minus a literal: `used + 2`, `rect.y - 1`."""

FORMAT_TEMPLATE = re.compile(r'format!\(\s*"((?:[^"\\]|\\.)*)"')
"""The template of a `format!` call, whose leading spaces are an indent."""

STRING_LITERAL = re.compile(r'"(?:[^"\\]|\\.)*"')
"""A Rust string literal, escapes included; comments never match."""

CHAR_LITERAL = re.compile(r"'([^'\\]|\\(.))'")
"""A Rust char literal, escapes included."""

CHAR_ARRAY = re.compile(r"\[char;\s*\d+\]\s*=\s*\[([^\]]*)\]")
"""A `[char; N] = [...]` glyph set, scanned even when its marks are ASCII."""

CHAR_IN_ARRAY = re.compile(r"'(?:([^'\\])|\\(.))'")

ROLE_CALL = re.compile(r"Style::new\(\)\.fg\(\s*theme\.([a-z_]+)\(\)\s*\)")
"""The one allowed colour call: a style whose foreground is a theme accessor."""

HUNK = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@")
"""The new-file start line of a unified-diff hunk."""

FILE_HEADER = re.compile(r"^\+\+\+ (?:b/)?(.+)$")
"""The current path of a unified-diff file section."""

DRAWING_EXTRA = frozenset(chr(code) for code in (0xB7, 0x2014, 0x2026, 0x203A))
"""Punctuation drawn to the screen but outside a drawing block: middle dot, em
dash, ellipsis and the single angle quote."""


class CannotRunError(Exception):
    """The question could not be asked, which is exit 2."""


class UsageError(Exception):
    """The command line does not name a mode or its argument, which is exit 2."""


@dataclass(frozen=True)
class Occurrence:
    """One literal found in the source: where it is and what it is."""

    category: str
    value: str
    path: str
    line: int

    def as_json(self) -> dict[str, object]:
        """Return the occurrence in the shape `--json` publishes."""
        return {
            "file": self.path,
            "line": self.line,
            "category": self.category,
            "value": self.value,
        }


@dataclass
class Inventory:
    """The distinct values of every category."""

    values: dict[str, set[str]] = field(
        default_factory=lambda: {category: set() for category in CATEGORIES}
    )

    def add(self, occurrence: Occurrence) -> None:
        """Record one literal's value under its category."""
        self.values[occurrence.category].add(occurrence.value)

    def counts(self) -> dict[str, int]:
        """Return the distinct count of each category."""
        return {category: len(self.values[category]) for category in CATEGORIES}

    def ordered(self) -> dict[str, list[str]]:
        """Return each category's values sorted for a stable report."""
        return {
            category: sort_values(category, self.values[category])
            for category in CATEGORIES
        }


@dataclass(frozen=True)
class Command:
    """What the command line asked for."""

    mode: str
    base: str | None
    diff_file: Path | None
    root: Path
    baseline: Path | None
    check: bool
    as_json: bool


@dataclass
class Options:
    """The options every mode accepts, before the mode decides their meaning."""

    as_json: bool = False
    check: bool = True
    root: Path = DEFAULT_ROOT
    baseline: Path | None = None
    diff_file: Path | None = None


def sort_values(category: str, values: set[str]) -> list[str]:
    """Sort one category's values, numerically for the spacing scale."""
    if category == "spacings":
        return [str(number) for number in sorted(int(value) for value in values)]
    return sorted(values)


BOX_DRAWING = range(0x2500, 0x2580)
"""The box-drawing block: every frame line and corner a pane draws."""

BLOCK_ELEMENTS = range(0x2580, 0x25A0)
"""The block elements: bars, shades and the caret."""

ARROWS = range(0x2190, 0x2200)
"""The arrows: the workflow edge and the scroll hints."""

GEOMETRIC = range(0x25A0, 0x2600)
"""The geometric shapes: the bullets and the selection marker."""

ESCAPE_LENGTH = 2
"""A char literal's body length when it is a backslash escape."""

MIN_BASELINE_FIELDS = 2
"""A baseline line's category and count, before the values it lists."""


def is_drawing_char(character: str) -> bool:
    """Say whether a character is one of the marks the interface draws."""
    code = ord(character)
    if character in DRAWING_EXTRA:
        return True
    return (
        code in BOX_DRAWING
        or code in BLOCK_ELEMENTS
        or code in ARROWS
        or code in GEOMETRIC
    )


def colour_occurrences(text: str, path: str, line: int) -> list[Occurrence]:
    """Return every colour literal in `text` as an occurrence on `line`.

    A `Color::Rgb` whose channels are not three numeric literals is a
    constructor over values, not a hardcoded colour, so it is skipped.
    """
    found = [
        Occurrence(
            "colours",
            "rgb({},{},{})".format(*(int(channel) for channel in match.groups())),
            path,
            line,
        )
        for match in RGB.finditer(text)
    ]
    found.extend(
        Occurrence("colours", f"#{match.group(1).lower()}", path, line)
        for match in HEX.finditer(text)
    )
    return found


def last_segment(name: str) -> str:
    """Return the last dot-separated segment of a receiver chain."""
    return name.rsplit(".", 1)[-1]


def is_layout_name(name: str) -> bool:
    """Say whether an identifier names a layout axis.

    The name is a layout axis when it reads as one (`AXIS_WORDS` or a
    `LAYOUT_SUFFIXES` word) *and* is not in `NOT_A_GAP`. This is the bound that
    keeps `scroll.saturating_add(1)`, `row + 1` and `cells + 2` out of the
    inventory while `width.saturating_sub(8)` and `used + 2` stay in it.
    """
    if name in NOT_A_GAP:
        return False
    return name in AXIS_WORDS or name.endswith(LAYOUT_SUFFIXES)


def named_spacing_occurrences(text: str, path: str, line: int) -> list[Occurrence]:
    """Return the spacing typed as a constant, a margin, a padding or a run."""
    found = [
        Occurrence("spacings", str(int(match.group(2).replace("_", ""))), path, line)
        for match in CONST_INT.finditer(text)
        if SPACING_WORDS.search(match.group(1))
    ]
    found.extend(
        Occurrence("spacings", str(int(match.group(1))), path, line)
        for match in MARGIN_INT.finditer(text)
    )
    found.extend(
        Occurrence("spacings", str(int(match.group(1))), path, line)
        for match in SPACES_REPEAT.finditer(text)
    )
    for match in PADDING_NEW.finditer(text):
        arguments = (part.strip() for part in match.group(1).split(","))
        found.extend(
            Occurrence("spacings", str(int(argument)), path, line)
            for argument in arguments
            if argument.isdigit()
        )
    return found


def mask_literals(text: str) -> str:
    """Return `text` with each string literal's body blanked to spaces.

    Arithmetic inside a string literal is text, not code: `"cell-1"` is a name,
    not `cells` minus one. The body is replaced by spaces rather than removed so
    every match keeps the column it had, and the quotes stay so the line still
    parses as one line.
    """
    return STRING_LITERAL.sub(
        lambda match: '"' + " " * len(match.group(0)[1:-1]) + '"', text
    )


def axis_spacing_occurrences(text: str, path: str, line: int) -> list[Occurrence]:
    """Return the literal an inline arithmetic gap adds to or takes from an axis."""
    code = mask_literals(text)
    found = [
        Occurrence("spacings", str(int(match.group("value"))), path, line)
        for match in AXIS_ARITHMETIC.finditer(code)
        if is_layout_name(last_segment(match.group("receiver")))
    ]
    found.extend(
        Occurrence("spacings", str(int(match.group("value"))), path, line)
        for match in AXIS_ADDITION.finditer(code)
        if is_layout_name(last_segment(match.group("left")))
    )
    return found


def indent_spacing_occurrences(text: str, path: str, line: int) -> list[Occurrence]:
    """Return the leading spaces of a `format!` template, which is an indent."""
    found: list[Occurrence] = []
    for match in FORMAT_TEMPLATE.finditer(text):
        template = match.group(1)
        indent = len(template) - len(template.lstrip(" "))
        if indent > 0:
            found.append(Occurrence("spacings", str(indent), path, line))
    return found


def spacing_occurrences(text: str, path: str, line: int) -> list[Occurrence]:
    """Return every spacing literal in `text` as an occurrence on `line`."""
    found = named_spacing_occurrences(text, path, line)
    found.extend(axis_spacing_occurrences(text, path, line))
    found.extend(indent_spacing_occurrences(text, path, line))
    return found


def char_value(match: re.Match[str]) -> str | None:
    """Return the character a char-literal match stands for, or `None`."""
    body = match.group(0)[1:-1]
    if len(body) == 1:
        return body
    if len(body) == ESCAPE_LENGTH and body.startswith("\\"):
        escapes = {
            "n": "\n",
            "t": "\t",
            "r": "\r",
            "\\": "\\",
            "'": "'",
            '"': '"',
        }
        return escapes.get(body[1], body[1])
    return None


def glyph_occurrences(text: str, path: str, line: int) -> list[Occurrence]:
    r"""Return every drawn glyph in `text` as an occurrence on `line`.

    A string or char literal contributes its non-ASCII drawing characters - the
    glyphs a pane draws. A `[char; N]` glyph set contributes every character it
    holds, ASCII included, because a spinner is drawn even when its frames are
    `~`, `-`, `\\` and `|`.
    """
    found = [
        Occurrence("glyphs", character, path, line)
        for match in STRING_LITERAL.finditer(text)
        for character in match.group(0)[1:-1]
        if is_drawing_char(character)
    ]
    found.extend(
        Occurrence("glyphs", value, path, line)
        for match in CHAR_LITERAL.finditer(text)
        for value in (char_value(match),)
        if value is not None and is_drawing_char(value)
    )
    found.extend(
        Occurrence("glyphs", value, path, line)
        for match in CHAR_ARRAY.finditer(text)
        for member in CHAR_IN_ARRAY.finditer(match.group(1))
        for value in (char_value(member),)
        if value is not None
    )
    return found


def role_occurrences(text: str, path: str, line: int) -> list[Occurrence]:
    """Return every `Style::new().fg(theme.<role>())` call as an occurrence."""
    return [
        Occurrence("roles", match.group(1), path, line)
        for match in ROLE_CALL.finditer(text)
    ]


def source_files(root: Path) -> list[Path]:
    """Return the crate's source and theme files, sorted."""
    src = root / "src"
    themes = root / "themes"
    if not src.is_dir():
        msg = f"{root} is not a TUI crate root: {src} is missing"
        raise CannotRunError(msg)
    files = sorted(src.rglob("*.rs"))
    if themes.is_dir():
        files.extend(sorted(themes.glob("*.toml")))
    return files


def scan_file(path: Path) -> list[Occurrence]:
    """Return every occurrence in one file, or raise the cannot-run."""
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as error:
        msg = f"cannot read {path}: {error}"
        raise CannotRunError(msg) from error
    found: list[Occurrence] = []
    for offset, line_text in enumerate(text.splitlines(), start=1):
        found.extend(colour_occurrences(line_text, str(path), offset))
        found.extend(spacing_occurrences(line_text, str(path), offset))
        found.extend(glyph_occurrences(line_text, str(path), offset))
        found.extend(role_occurrences(line_text, str(path), offset))
    return found


def inventory(root: Path) -> Inventory:
    """Return the distinct design literals of a TUI crate."""
    result = Inventory()
    for path in source_files(root):
        for occurrence in scan_file(path):
            result.add(occurrence)
    return result


def render_inventory(values: dict[str, list[str]]) -> str:
    """Render the inventory as one sorted line per category."""
    lines = []
    for category in CATEGORIES:
        members = values[category]
        lines.append(f"{category} {len(members)} {' '.join(members)}".rstrip())
    return "\n".join(lines) + "\n"


def parse_baseline(text: str) -> dict[str, list[str]]:
    """Parse a baseline document, ignoring comments and blank lines."""
    parsed: dict[str, list[str]] = {}
    for number, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        fields = stripped.split()
        category = fields[0]
        if category not in CATEGORIES:
            msg = f"baseline line {number} names an unknown category {category!r}"
            raise CannotRunError(msg)
        if len(fields) < MIN_BASELINE_FIELDS or not fields[1].isdigit():
            msg = f"baseline line {number} has no count"
            raise CannotRunError(msg)
        count = int(fields[1])
        members = fields[2:]
        if count != len(members):
            msg = (
                f"baseline line {number} says {count} {category} "
                f"but lists {len(members)}"
            )
            raise CannotRunError(msg)
        parsed[category] = sort_values(category, set(members))
    missing = [category for category in CATEGORIES if category not in parsed]
    if missing:
        msg = f"baseline is missing categories: {', '.join(missing)}"
        raise CannotRunError(msg)
    return parsed


def inventory_mismatches(
    current: dict[str, list[str]], baseline: dict[str, list[str]]
) -> list[str]:
    """Return one line per category the tree and the baseline disagree on."""
    differences: list[str] = []
    for category in CATEGORIES:
        now = current[category]
        was = baseline[category]
        if now == was:
            continue
        added = sorted(set(now) - set(was))
        removed = sorted(set(was) - set(now))
        parts = []
        if added:
            parts.append(f"added {', '.join(added)}")
        if removed:
            parts.append(f"removed {', '.join(removed)}")
        differences.append(f"{category}: {'; '.join(parts)}")
    return differences


def read_baseline(path: Path) -> dict[str, list[str]]:
    """Read and parse a baseline file, or raise the cannot-run."""
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        msg = f"cannot read the baseline {path}: {error}"
        raise CannotRunError(msg) from error
    return parse_baseline(text)


def added_occurrences(diff_text: str) -> list[Occurrence]:
    """Return every literal a unified diff adds, with its new `file:line`.

    Only added lines are scanned. A removed literal is a contract change too, but
    it shrinks the vocabulary rather than growing it, and the baseline comparison
    already records it; this mode exists to catch the literal a change sneaks in.
    """
    found: list[Occurrence] = []
    path = ""
    new_line = 0
    for line in diff_text.splitlines():
        header = FILE_HEADER.match(line)
        if header is not None:
            path = header.group(1).strip()
            continue
        hunk = HUNK.match(line)
        if hunk is not None:
            new_line = int(hunk.group(1))
            continue
        if not path or new_line == 0:
            continue
        if line.startswith("+++"):
            continue
        if line.startswith("+"):
            content = line[1:]
            found.extend(colour_occurrences(content, path, new_line))
            found.extend(spacing_occurrences(content, path, new_line))
            found.extend(glyph_occurrences(content, path, new_line))
            found.extend(role_occurrences(content, path, new_line))
            new_line += 1
        elif line.startswith("-"):
            continue
        elif line.startswith(" "):
            new_line += 1
    return found


def git_diff(base: str, root: Path) -> str:
    """Return the unified diff of `root`'s sources against `base`."""
    try:
        relative = root.resolve().relative_to(ROOT)
    except ValueError:
        relative = root
    command = [
        "git",
        "-C",
        str(ROOT),
        "diff",
        "--no-color",
        "--unified=0",
        base,
        "--",
        str(relative),
    ]
    try:
        result = subprocess.run(command, capture_output=True, text=True, check=False)
    except OSError as error:
        msg = f"cannot run git: {error}"
        raise CannotRunError(msg) from error
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip().splitlines()
        tail = detail[-1] if detail else "no output"
        msg = f"git diff {base} exited {result.returncode}: {tail}"
        raise CannotRunError(msg)
    return result.stdout


def print_inventory(values: dict[str, list[str]]) -> None:
    """Print the inventory's four lines."""
    sys.stdout.write(render_inventory(values))


def print_additions(found: list[Occurrence]) -> None:
    """Print each added literal as `file:line: category value`, sorted."""
    for occurrence in sorted(
        found, key=lambda item: (item.path, item.line, item.category, item.value)
    ):
        print(
            f"{occurrence.path}:{occurrence.line}: "
            f"{occurrence.category} {occurrence.value}"
        )


def emit_json(document: dict[str, object]) -> None:
    """Print one JSON document, sorted so a lane can compare two runs."""
    print(json.dumps(document, indent=2, sort_keys=True))


def inventory_document(
    values: dict[str, list[str]], *, matches: bool
) -> dict[str, object]:
    """Return the `--inventory --json` document."""
    return {
        "mode": "inventory",
        "matches_baseline": matches,
        "categories": {
            category: {"count": len(values[category]), "values": values[category]}
            for category in CATEGORIES
        },
    }


def run_inventory(command: Command) -> int:
    """Build, record and (unless asked not to) check the inventory."""
    current = inventory(command.root).ordered()
    matches = True
    differences: list[str] = []
    if command.check:
        baseline_path = command.baseline or DEFAULT_BASELINE
        baseline = read_baseline(baseline_path)
        differences = inventory_mismatches(current, baseline)
        matches = not differences
    if command.as_json:
        emit_json(inventory_document(current, matches=matches))
    else:
        print_inventory(current)
    for difference in differences:
        print(f"drift: {difference}", file=sys.stderr)
    if differences:
        print(
            f"drift: the tree differs from {command.baseline or DEFAULT_BASELINE}; "
            "update the baseline in the same change if the change is intended",
            file=sys.stderr,
        )
        return EXIT_RED
    return EXIT_OK


def run_diff(command: Command) -> int:
    """Name every literal the diff adds."""
    diff_text = ""
    if command.diff_file is not None:
        try:
            diff_text = command.diff_file.read_text(encoding="utf-8")
        except OSError as error:
            msg = f"cannot read {command.diff_file}: {error}"
            raise CannotRunError(msg) from error
    elif command.base is not None:
        diff_text = git_diff(command.base, command.root)
    else:
        msg = "--diff needs a base revision or --diff-file"
        raise CannotRunError(msg)
    found = added_occurrences(diff_text)
    if command.as_json:
        emit_json({"mode": "diff", "added": [item.as_json() for item in found]})
    else:
        print_additions(found)
    return EXIT_OK if not found else EXIT_RED


def take_mode(tokens: list[str]) -> tuple[str, list[str]]:
    """Split the mode flag from the arguments that follow it."""
    if not tokens:
        msg = "no mode: pass --inventory or --diff <base>"
        raise UsageError(msg)
    mode = tokens[0]
    if mode not in {"--inventory", "--diff"}:
        msg = f"unknown mode {mode!r}: pass --inventory or --diff"
        raise UsageError(msg)
    return mode, tokens[1:]


def take_value(tokens: list[str], index: int, option: str) -> str:
    """Return the token after `option`, or refuse when there is none."""
    if index + 1 >= len(tokens):
        msg = f"{option} needs a value"
        raise UsageError(msg)
    return tokens[index + 1]


def consume(argument: str, tokens: list[str], index: int, options: Options) -> int:
    """Apply one option to `options` and return the next token's index.

    An argument that is not an option leaves `options` untouched and returns
    `index` unchanged, so the caller can tell a positional from a typo.
    """
    if argument == "--json":
        options.as_json = True
        return index + 1
    if argument == "--no-check":
        options.check = False
        return index + 1
    if argument == "--root":
        options.root = Path(take_value(tokens, index, argument))
        return index + 2
    if argument == "--baseline":
        options.baseline = Path(take_value(tokens, index, argument))
        return index + 2
    if argument == "--diff-file":
        options.diff_file = Path(take_value(tokens, index, argument))
        return index + 2
    return index


def build_command(mode: str, values: list[str], options: Options) -> Command:
    """Turn the parsed mode, positionals and options into one command."""
    if mode == "--diff":
        if options.diff_file is None and len(values) != 1:
            msg = "--diff needs one base revision, or --diff-file <path>"
            raise UsageError(msg)
        base = values[0] if options.diff_file is None else None
        return Command(
            mode="diff",
            base=base,
            diff_file=options.diff_file,
            root=options.root,
            baseline=options.baseline,
            check=False,
            as_json=options.as_json,
        )
    if values:
        msg = "--inventory takes no positional arguments"
        raise UsageError(msg)
    return Command(
        mode="inventory",
        base=None,
        diff_file=None,
        root=options.root,
        baseline=options.baseline,
        check=options.check,
        as_json=options.as_json,
    )


def parse(argv: list[str]) -> Command:
    """Parse the command line."""
    mode, tokens = take_mode(argv)
    options = Options()
    values: list[str] = []
    index = 0
    while index < len(tokens):
        argument = tokens[index]
        if argument.startswith("--"):
            advanced = consume(argument, tokens, index, options)
            if advanced == index:
                msg = f"unknown option {argument!r}"
                raise UsageError(msg)
            index = advanced
        else:
            values.append(argument)
            index += 1
    return build_command(mode, values, options)


def main(argv: list[str]) -> int:
    """Run the mode the command line names; return the exit code."""
    try:
        command = parse(argv)
    except UsageError as error:
        print(f"drift: {error}", file=sys.stderr)
        return EXIT_CANNOT
    try:
        if command.mode == "inventory":
            return run_inventory(command)
        return run_diff(command)
    except CannotRunError as error:
        print(f"drift: cannot run: {error}", file=sys.stderr)
        return EXIT_CANNOT


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
