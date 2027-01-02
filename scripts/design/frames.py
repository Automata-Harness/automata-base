#!/usr/bin/env python3
"""Capture, diff and structurally score `replen-tui` text frames.

The client renders its committed screens to text through `replen-tui --snapshot
<dir>` (see `crates/replen-tui/src/snapshot.rs`). That writer opens no terminal,
reads no environment and touches no clock, so the frame it writes is a pure
function of the app and a size. This tool is the loop around it, for an agent
that must iterate without a person looking at the screen:

- `--capture <dir>` runs the snapshot writer into `<dir>`, then records every
  frame's size, SHA-256 and a one-line summary in `<dir>/manifest.json`;
- `--diff <a> <b>` compares two captures and names, per frame, the changed line
  count and the first differing cell as `row:col` with both characters;
- `--score <dir>` reports the structural defects readable from the text alone:
  a line wider than its pane, trailing whitespace, a right-aligned number
  column whose values do not end on one edge, a double-width glyph that shifts
  a row, and a row count that disagrees with the frame's own height. A sheet's
  fill is a style assertion on the rendered buffer, not on the text - the
  writer drops every style - so it is not scored here; that is `U3`.

A frame file is named `<target>-<width>x<height>.txt`; the width and height in
the name are the pane the frame was drawn at, which is what makes a width
regression a property of the file rather than of the reader's terminal.

Exit codes follow the gate convention: 0 clean, 1 a difference or a structural
finding, 2 the tool could not ask its question (no binary, no frame, an
unreadable frame, a destination that is not a capture directory). The text
report is for a person; `--json` is the stable shape a lane parses.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
import unicodedata
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
"""The workspace root, three directories above `scripts/design/frames.py`."""

FRAME = re.compile(r"^(?P<target>.+)-(?P<width>\d+)x(?P<height>\d+)\.txt$")
"""The name the snapshot writer gives a frame."""

FIELD = re.compile(r"[^ ]+(?: [^ ]+)*")
"""One table field: a run of text whose words are separated by a single space.

Two or more spaces separate fields, which is how every table in a frame is
drawn. A column value such as `87/90 credits` contains one space and is one
field, because a single space inside a value is not a column boundary.
"""

VERTICALS = "│┃║|╎┆┇"
"""The glyphs a bordered sheet uses on its left and right edges."""

MANIFEST = "manifest.json"
"""The record a capture writes beside its frames."""

SCHEMA = 1
"""The manifest's format version."""

EXIT_OK = 0
EXIT_RED = 1
EXIT_CANNOT = 2

SUMMARY_CHARS = 72
"""How much of a frame's first line a manifest summary keeps."""

SUMMARY_ELLIPSIS = 3
"""The characters reserved for the ellipsis a long summary ends with."""

CLEAN_SCORE = 100
PENALTY = 5
NUMBER = re.compile(r"^-?[0-9]+$")
"""A field that is entirely a number, the only column a text frame can right-align."""

MIN_TABLE_FIELDS = 3
MIN_TABLE_ROWS = 2

WIDE_WIDTH = 2
"""The columns a wide glyph occupies."""

DIFF_ARGUMENTS = 2
"""How many directories `--diff` takes."""


class CannotRunError(Exception):
    """The question could not be asked, which is exit 2."""


class UsageError(Exception):
    """The command line does not name a mode, which is exit 2."""


@dataclass(frozen=True)
class Frame:
    """One captured frame, read back from its text file."""

    name: str
    width: int
    height: int
    rows: tuple[str, ...]
    byte_count: int
    sha256: str


@dataclass(frozen=True)
class Violation:
    """One structural defect: where it is and what it is."""

    kind: str
    row: int
    col: int
    detail: str

    def as_json(self) -> dict[str, object]:
        """Return the violation in the shape `--json` publishes."""
        return {
            "kind": self.kind,
            "row": self.row,
            "col": self.col,
            "detail": self.detail,
        }


@dataclass(frozen=True)
class Command:
    """What the command line asked for."""

    mode: str
    first: Path
    second: Path | None
    binary: Path | None
    as_json: bool


def char_width(character: str) -> int:
    """Return the terminal columns a glyph occupies.

    A combining mark shares the cell before it (width 0), a wide or fullwidth
    glyph takes two columns, and everything else takes one. The bookkeeping is
    the same one the snapshot writer's flattening does, so a frame's cells and
    this tool's cells are the same grid.
    """
    if unicodedata.combining(character):
        return 0
    if unicodedata.east_asian_width(character) in {"W", "F"}:
        return 2
    return 1


def display_width(text: str) -> int:
    """Return how many terminal columns `text` occupies."""
    return sum(char_width(character) for character in text)


def has_wide(text: str) -> bool:
    """Say whether `text` holds a glyph wider than one terminal column."""
    return any(char_width(character) == WIDE_WIDTH for character in text)


def cells(line: str) -> tuple[str | None, ...]:
    """Return a line as terminal cells, one entry per column.

    A wide glyph is recorded in its first column and `None` in the column it
    covers, which is the grid a terminal draws and the grid the snapshot writer
    flattens. A `None` therefore means "no glyph here", not "a space".
    """
    out: list[str | None] = []
    for character in line:
        width = char_width(character)
        if width == 0:
            if out:
                previous = out[-1] or ""
                out[-1] = previous + character
                continue
            width = 1
        out.append(character)
        out.extend([None] * (width - 1))
    return tuple(out)


def rows_of(text: str) -> tuple[str, ...]:
    """Split a frame file into rows, dropping only the writer's final newline."""
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    return tuple(lines)


def summary_of(frame: Frame) -> str:
    """Return the frame's first non-blank line, cut to a manifest summary."""
    for row in frame.rows:
        trimmed = row.strip()
        if trimmed:
            if len(trimmed) > SUMMARY_CHARS:
                keep = SUMMARY_CHARS - SUMMARY_ELLIPSIS
                return trimmed[:keep] + "..."
            return trimmed
    return "blank frame"


def load_frame(path: Path) -> Frame:
    """Read one frame file, or raise the cannot-run.

    A file that does not parse as UTF-8 is a frame the JSON report cannot
    describe, so it is exit 2 rather than a violation: the tool has no text to
    score.
    """
    match = FRAME.match(path.name)
    if match is None:
        msg = f"{path} is not a frame file named <target>-<width>x<height>.txt"
        raise CannotRunError(msg)
    try:
        data = path.read_bytes()
    except OSError as error:
        msg = f"cannot read {path}: {error}"
        raise CannotRunError(msg) from error
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as error:
        msg = f"{path} is not UTF-8: {error}"
        raise CannotRunError(msg) from error
    return Frame(
        name=path.name,
        width=int(match.group("width")),
        height=int(match.group("height")),
        rows=rows_of(text),
        byte_count=len(data),
        sha256=hashlib.sha256(data).hexdigest(),
    )


def frame_paths(directory: Path) -> list[Path]:
    """Return the frame files under `directory`, sorted by name."""
    if not directory.is_dir():
        msg = f"{directory} is not a directory"
        raise CannotRunError(msg)
    try:
        entries = sorted(directory.iterdir())
    except OSError as error:
        msg = f"cannot read {directory}: {error}"
        raise CannotRunError(msg) from error
    return [path for path in entries if FRAME.match(path.name)]


def load_frames(directory: Path) -> list[Frame]:
    """Read every frame in a capture directory, or raise the cannot-run."""
    paths = frame_paths(directory)
    if not paths:
        msg = f"{directory} holds no frame named <target>-<width>x<height>.txt"
        raise CannotRunError(msg)
    return [load_frame(path) for path in paths]


def frame_entry(frame: Frame) -> dict[str, object]:
    """Return a frame's capture record: its size, its hash and its summary."""
    return {
        "name": frame.name,
        "width": frame.width,
        "height": frame.height,
        "bytes": frame.byte_count,
        "sha256": frame.sha256,
        "summary": summary_of(frame),
    }


def manifest_document(frames: list[Frame]) -> dict[str, object]:
    """Return the document a capture writes beside its frames."""
    return {
        "schema": SCHEMA,
        "frames": [frame_entry(frame) for frame in frames],
    }


def resolve_binary() -> Path | None:
    """Return an already-built client, or `None` to run it through cargo.

    `REPLEN_TUI_BIN` wins, then a binary in `CARGO_TARGET_DIR` (the lane's own
    cache) and then the checkout's `target/`. Falling back to `cargo run` keeps
    the tool usable in a fresh tree; a lane that already built the client never
    pays for a second build.
    """
    explicit = os.environ.get("REPLEN_TUI_BIN")
    if explicit is not None:
        return Path(explicit)
    roots: list[Path] = []
    cache = os.environ.get("CARGO_TARGET_DIR")
    if cache is not None:
        roots.append(Path(cache))
    roots.append(ROOT / "target")
    for root in roots:
        for profile in ("debug", "release"):
            candidate = root / profile / "replen-tui"
            if candidate.is_file():
                return candidate
    return None


def snapshot_command(directory: Path, binary: Path | None) -> list[str]:
    """Return the command that writes the committed frames into `directory`."""
    if binary is not None:
        return [str(binary), "--snapshot", str(directory)]
    resolved = resolve_binary()
    if resolved is not None:
        return [str(resolved), "--snapshot", str(directory)]
    return [
        "cargo",
        "run",
        "--quiet",
        "--locked",
        "-p",
        "replen-tui",
        "--",
        "--snapshot",
        str(directory),
    ]


def run_snapshot(directory: Path, binary: Path | None) -> None:
    """Run the client's snapshot mode into `directory`."""
    command = snapshot_command(directory, binary)
    try:
        result = subprocess.run(
            command,
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as error:
        msg = f"cannot run {command[0]}: {error}"
        raise CannotRunError(msg) from error
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip().splitlines()
        tail = detail[-1] if detail else "no output"
        msg = f"{command[0]} --snapshot exited {result.returncode}: {tail}"
        raise CannotRunError(msg)


def prepare_capture(directory: Path) -> None:
    """Make `directory` an empty capture destination, or refuse it.

    A capture is reproducible only over the frames it just wrote, so a previous
    capture's files and manifest are removed first. Anything else in the
    directory is somebody's work, and removing it would be the tool destroying
    what it was asked to record; the tool refuses instead.
    """
    if directory.exists() and not directory.is_dir():
        msg = f"{directory} exists and is not a directory"
        raise CannotRunError(msg)
    try:
        directory.mkdir(parents=True, exist_ok=True)
        entries = list(directory.iterdir())
    except OSError as error:
        msg = f"cannot prepare {directory}: {error}"
        raise CannotRunError(msg) from error
    strangers = [
        path for path in entries if path.name != MANIFEST and not FRAME.match(path.name)
    ]
    if strangers:
        names = ", ".join(str(path) for path in strangers[:5])
        msg = f"{directory} holds files that are not frames or a manifest: {names}"
        raise CannotRunError(msg)
    try:
        for path in entries:
            path.unlink()
    except OSError as error:
        msg = f"cannot clear {directory}: {error}"
        raise CannotRunError(msg) from error


def write_manifest(directory: Path, frames: list[Frame]) -> None:
    """Write the capture's record beside its frames, deterministically."""
    document = manifest_document(frames)
    text = json.dumps(document, indent=2, sort_keys=True) + "\n"
    try:
        (directory / MANIFEST).write_text(text, encoding="utf-8")
    except OSError as error:
        msg = f"cannot write {directory / MANIFEST}: {error}"
        raise CannotRunError(msg) from error


def capture(directory: Path, binary: Path | None) -> list[Frame]:
    """Capture the frames into `directory` and record what was written."""
    prepare_capture(directory)
    run_snapshot(directory, binary)
    frames = load_frames(directory)
    write_manifest(directory, frames)
    return frames


def changed_lines(a_rows: tuple[str, ...], b_rows: tuple[str, ...]) -> int:
    """Return how many rows differ between two frames."""
    total = max(len(a_rows), len(b_rows))
    changed = 0
    for index in range(total):
        a_line = a_rows[index] if index < len(a_rows) else ""
        b_line = b_rows[index] if index < len(b_rows) else ""
        if a_line != b_line:
            changed += 1
    return changed


def first_cell(
    a_rows: tuple[str, ...], b_rows: tuple[str, ...]
) -> dict[str, object] | None:
    """Return the first cell two frames disagree on, or `None` when equal.

    The scan is row-major over terminal columns, so the answer is the cell an
    agent should look at: `row` and `col` are 1-based, and `a` and `b` are the
    two characters, with `None` for a column one frame does not paint.
    """
    rows = max(len(a_rows), len(b_rows))
    for row in range(rows):
        a_line = a_rows[row] if row < len(a_rows) else ""
        b_line = b_rows[row] if row < len(b_rows) else ""
        a_cells = cells(a_line)
        b_cells = cells(b_line)
        columns = max(len(a_cells), len(b_cells))
        for column in range(columns):
            a_value = a_cells[column] if column < len(a_cells) else None
            b_value = b_cells[column] if column < len(b_cells) else None
            if a_value != b_value:
                return {
                    "row": row + 1,
                    "col": column + 1,
                    "a": a_value,
                    "b": b_value,
                }
    return None


def diff_frame(a: Frame, b: Frame) -> dict[str, object]:
    """Return one frame's difference in the shape `--json` publishes."""
    changed = changed_lines(a.rows, b.rows)
    first = first_cell(a.rows, b.rows)
    return {
        "name": a.name,
        "status": "identical" if a.sha256 == b.sha256 else "changed",
        "changed_lines": changed,
        "first_cell": first,
        "sha256_a": a.sha256,
        "sha256_b": b.sha256,
    }


def one_sided_frame(frame: Frame, status: str) -> dict[str, object]:
    """Return a frame that only one side of a diff holds."""
    return {
        "name": frame.name,
        "status": status,
        "changed_lines": len(frame.rows),
        "first_cell": None,
        "sha256_a": frame.sha256 if status == "removed" else None,
        "sha256_b": frame.sha256 if status == "added" else None,
    }


def diff_directories(a: Path, b: Path) -> list[dict[str, object]]:
    """Return every frame's difference between two captures, sorted by name."""
    left = {frame.name: frame for frame in load_frames(a)}
    right = {frame.name: frame for frame in load_frames(b)}
    results: list[dict[str, object]] = []
    for name in sorted(set(left) | set(right)):
        if name not in left:
            results.append(one_sided_frame(right[name], "added"))
        elif name not in right:
            results.append(one_sided_frame(left[name], "removed"))
        else:
            results.append(diff_frame(left[name], right[name]))
    return results


def table_fields(line: str) -> list[tuple[int, int, str]]:
    """Return each field's start, end and text, 1-based display columns."""
    fields: list[tuple[int, int, str]] = []
    for match in FIELD.finditer(line):
        start = display_width(line[: match.start()]) + 1
        end = display_width(line[: match.end()])
        fields.append((start, end, match.group()))
    return fields


def most_common_count(values: list[int]) -> tuple[int, int]:
    """Return the most common value and how often it occurs, smallest on a tie."""
    counts: dict[int, int] = {}
    for value in values:
        counts[value] = counts.get(value, 0) + 1
    best = max(counts.values())
    chosen = min(value for value, count in counts.items() if count == best)
    return chosen, best


def row_segments(line: str) -> list[list[tuple[int, int, str]]]:
    """Return each pane's fields on a row, borders removed.

    A sheet or a two-pane frame draws a vertical border between one pane and
    the next. Alignment belongs to a pane, not to the screen, so the row is cut
    at its borders and each segment's fields are measured from that segment's
    own left edge. Without the cut, a sliver of the page underneath an overlay
    joins the sheet's first field and reads as a column that drifted when the
    sliver changed width.
    """
    segments: list[str] = []
    current: list[str] = []
    for character in line:
        if character in VERTICALS:
            segments.append("".join(current))
            current = []
        else:
            current.append(character)
    segments.append("".join(current))
    return [table_fields(segment) for segment in segments]


def table_runs(
    rows: tuple[str, ...],
) -> list[list[tuple[int, list[tuple[int, int, str]]]]]:
    """Return the maximal runs of adjacent rows that form a table in a pane.

    A run is a column of one *interior* pane - a segment bounded by a vertical
    border on each side - where every row splits into the same number of fields.
    The first and last segments of a row are the page outside the sheet, where a
    two-pane shell joins the transcript and the rail with nothing but spaces;
    those are prose, not a table, and joining them into one field column is the
    false drift this detector was narrowed to stop reporting.
    """
    per_row = [row_segments(line) for line in rows]
    segments = max((len(fields) for fields in per_row), default=0)
    runs: list[list[tuple[int, list[tuple[int, int, str]]]]] = []
    for segment in range(segments):
        current: list[tuple[int, list[tuple[int, int, str]]]] = []
        for number, row_fields in enumerate(per_row, start=1):
            fields = row_fields[segment] if segment < len(row_fields) else []
            interior = 0 < segment < len(row_fields) - 1
            if interior and len(fields) >= MIN_TABLE_FIELDS:
                if current and len(current[-1][1]) != len(fields):
                    if len(current) >= MIN_TABLE_ROWS:
                        runs.append(current)
                    current = []
                current.append((number, fields))
                continue
            if len(current) >= MIN_TABLE_ROWS:
                runs.append(current)
            current = []
        if len(current) >= MIN_TABLE_ROWS:
            runs.append(current)
    return runs


def column_violations(
    run: list[tuple[int, list[tuple[int, int, str]]]],
) -> list[Violation]:
    """Return the numeric cells that do not end on their column's shared edge.

    A right-aligned numeric column is the one alignment a text frame can judge
    without style. The snapshot writer trims trailing blanks and drops every
    style (snapshot::text), so a filled pane is an all-space interior by
    construction and a left-aligned text column is ragged for good reasons - a
    value wider than its header, a gutter marker, a ragged last column. Numbers
    are the exception: they are right-aligned, so their ends should coincide,
    and a number off that edge by any distance is a visible defect. A column is
    taken as right-aligned only when a strict majority of its numeric cells end
    on the same column; a column without that majority is not a number column
    and is not reported.
    """
    found: list[Violation] = []
    width = len(run[0][1])
    for index in range(width):
        entries = [
            (number, start, end)
            for number, fields in run
            for (start, end, text) in [fields[index]]
            if NUMBER.match(text)
        ]
        if len(entries) < MIN_TABLE_ROWS:
            continue
        column_end, support = most_common_count([end for _, _, end in entries])
        if support * 2 <= len(entries):
            continue
        for number, start, end in entries:
            if end != column_end:
                found.append(
                    Violation(
                        "drift",
                        number,
                        start,
                        f"a number ends at {end}, not {column_end}",
                    )
                )
    return found


def drift_columns(rows: tuple[str, ...]) -> list[Violation]:
    """Return the number cells that do not end on a right-aligned column's edge.

    The detector is deliberately narrow. Left-alignment cannot be read from the
    text: a value wider than its header, a selection gutter, or a ragged last
    column all move a start by a cell without being a defect, and the committed
    corpus is full of them. A right-aligned number column is the alignment a
    text frame can prove, so it is the one this reports.
    """
    found: list[Violation] = []
    for run in table_runs(rows):
        found.extend(column_violations(run))
    return found


def wide_overflow(rows: tuple[str, ...], pane: int) -> list[Violation]:
    """Return the rows a double-width glyph pushes past the pane.

    The character count fits and the display width does not, which is the
    shadow a wide glyph casts on a row laid out by characters instead of cells.
    A row that fits both ways is a wide glyph in a correct place and is not
    reported.
    """
    found: list[Violation] = []
    for number, line in enumerate(rows, start=1):
        if not has_wide(line):
            continue
        if len(line) <= pane < display_width(line):
            found.append(
                Violation(
                    "wide",
                    number,
                    pane + 1,
                    f"{len(line)} characters occupy {display_width(line)} columns "
                    f"in a {pane}-column pane",
                )
            )
    return found


def width_violations(frame: Frame) -> list[Violation]:
    """Return the rows whose display width exceeds the frame's pane."""
    found: list[Violation] = []
    for number, line in enumerate(frame.rows, start=1):
        width = display_width(line)
        if width <= frame.width:
            continue
        if has_wide(line) and len(line) <= frame.width:
            continue
        found.append(
            Violation(
                "width",
                number,
                frame.width + 1,
                f"{width} columns in a {frame.width}-column pane",
            )
        )
    return found


def trailing_violations(frame: Frame) -> list[Violation]:
    """Return the rows that end in whitespace the reader cannot see."""
    found: list[Violation] = []
    for number, line in enumerate(frame.rows, start=1):
        trimmed = line.rstrip()
        if trimmed != line:
            found.append(
                Violation(
                    "trailing",
                    number,
                    len(trimmed) + 1,
                    f"{display_width(line) - display_width(trimmed)} trailing space(s)",
                )
            )
    return found


def height_violations(frame: Frame) -> list[Violation]:
    """Return a violation when the frame has the wrong number of rows."""
    if len(frame.rows) == frame.height:
        return []
    return [
        Violation(
            "height",
            1,
            1,
            f"{len(frame.rows)} rows in a {frame.height}-row frame",
        )
    ]


def score_frame(frame: Frame) -> dict[str, object]:
    """Return one frame's structural score and the violations behind it."""
    violations: list[Violation] = []
    violations.extend(width_violations(frame))
    violations.extend(trailing_violations(frame))
    violations.extend(drift_columns(frame.rows))
    violations.extend(wide_overflow(frame.rows, frame.width))
    violations.extend(height_violations(frame))
    score = max(CLEAN_SCORE - PENALTY * len(violations), 0)
    return {
        "frame": frame.name,
        "width": frame.width,
        "height": frame.height,
        "score": score,
        "violations": [violation.as_json() for violation in violations],
    }


def print_capture(frames: list[Frame]) -> None:
    """Print a capture's record, one line per frame."""
    for frame in frames:
        print(
            f"{frame.name} {frame.width}x{frame.height} {frame.byte_count}B "
            f"{frame.sha256} {summary_of(frame)}"
        )


def print_diff(results: list[dict[str, object]]) -> None:
    """Print a diff, naming the first differing cell when there is one."""
    for result in results:
        if result["status"] == "identical":
            print(f"{result['name']}: identical")
            continue
        if result["status"] in {"added", "removed"}:
            print(f"{result['name']}: {result['status']}")
            continue
        first = result["first_cell"]
        if isinstance(first, dict):
            cell = (
                f"first cell {first['row']}:{first['col']} "
                f"{first['a']!r} -> {first['b']!r}"
            )
        else:
            cell = "no differing cell"
        print(f"{result['name']}: {result['changed_lines']} line(s) changed, {cell}")


def print_score(results: list[dict[str, object]]) -> None:
    """Print a structural score, one line per frame."""
    for result in results:
        violations = result["violations"]
        details: list[str] = []
        if isinstance(violations, list):
            details.extend(
                f"{violation['kind']}@{violation['row']}:{violation['col']}"
                for violation in violations
                if isinstance(violation, dict)
            )
        summary = " ".join(details)
        print(f"{result['frame']}: score {result['score']} {summary}".rstrip())


def emit_json(document: dict[str, object]) -> None:
    """Print one JSON document, sorted so a lane can compare two runs."""
    print(json.dumps(document, indent=2, sort_keys=True))


def run_capture(command: Command) -> int:
    """Capture, record and report; return the exit code."""
    frames = capture(command.first, command.binary)
    if command.as_json:
        emit_json({"mode": "capture", "frames": [frame_entry(f) for f in frames]})
    else:
        print_capture(frames)
    return EXIT_OK


def run_diff(command: Command) -> int:
    """Diff two captures and report; return the exit code."""
    second = command.second
    if second is None:
        msg = "--diff needs two directories"
        raise CannotRunError(msg)
    results = diff_directories(command.first, second)
    if command.as_json:
        emit_json({"mode": "diff", "frames": results})
    else:
        print_diff(results)
    clean = all(result["status"] == "identical" for result in results)
    return EXIT_OK if clean else EXIT_RED


def run_score(command: Command) -> int:
    """Score a capture and report; return the exit code."""
    results = [score_frame(frame) for frame in load_frames(command.first)]
    if command.as_json:
        emit_json({"mode": "score", "frames": results})
    else:
        print_score(results)
    clean = all(not result["violations"] for result in results)
    return EXIT_OK if clean else EXIT_RED


def take_mode(tokens: list[str]) -> tuple[str, list[str]]:
    """Split the mode flag from the arguments that follow it."""
    if not tokens:
        msg = "no mode: pass --capture <dir>, --diff <a> <b> or --score <dir>"
        raise UsageError(msg)
    mode = tokens[0]
    if mode not in {"--capture", "--diff", "--score"}:
        msg = f"unknown mode {mode!r}: pass --capture, --diff or --score"
        raise UsageError(msg)
    return mode, tokens[1:]


def parse(argv: list[str]) -> Command:
    """Parse the command line."""
    mode, tokens = take_mode(argv)
    as_json = False
    binary: Path | None = None
    values: list[str] = []
    index = 0
    while index < len(tokens):
        argument = tokens[index]
        if argument == "--json":
            as_json = True
            index += 1
        elif argument == "--binary":
            if index + 1 >= len(tokens):
                msg = "--binary needs a path"
                raise UsageError(msg)
            binary = Path(tokens[index + 1])
            index += 2
        elif argument.startswith("--"):
            msg = f"unknown option {argument!r}"
            raise UsageError(msg)
        else:
            values.append(argument)
            index += 1
    if mode == "--diff":
        if len(values) != DIFF_ARGUMENTS:
            msg = "--diff needs two directories"
            raise UsageError(msg)
        return Command("diff", Path(values[0]), Path(values[1]), binary, as_json)
    if len(values) != 1:
        msg = f"{mode} needs one directory"
        raise UsageError(msg)
    name = "capture" if mode == "--capture" else "score"
    return Command(name, Path(values[0]), None, binary, as_json)


def main(argv: list[str]) -> int:
    """Run the mode the command line names; return the exit code."""
    try:
        command = parse(argv)
    except UsageError as error:
        print(f"frames: {error}", file=sys.stderr)
        return EXIT_CANNOT
    try:
        if command.mode == "capture":
            return run_capture(command)
        if command.mode == "diff":
            return run_diff(command)
        return run_score(command)
    except CannotRunError as error:
        print(f"frames: cannot run: {error}", file=sys.stderr)
        return EXIT_CANNOT


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
