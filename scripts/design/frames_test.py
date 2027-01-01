#!/usr/bin/env python3
"""Both directions of `scripts/design/frames.py`.

A tool that has only ever been run over a clean frame proves that it can print
a clean score, not that it can refuse a broken one. This suite builds fixture
captures under the harness's scratch root and drives the real script against
them:

- a one-cell change is named `row:col` with both characters, and an identical
  capture is clean;
- a clean aligned table scores 100;
- a right-aligned number column that drifts by one cell and by two (no
  tolerance is applied), a double-width glyph that
  overflows its pane, a row wider than its pane, a row ending in trailing
  spaces and a frame whose row count disagrees with its name each red the
  structural score;
- a capture is deterministic (two runs are byte-identical) and records every
  frame's size, SHA-256 and summary;
- the `--json` documents carry the stable keys a lane reads;
- the **committed snapshot tree** the client's own tests pin scores clean: the
  case whose absence let 84 false positives through the fixtures.

Seven cases remove one guard from a copy of the script and require the same
fixture to change its answer, so each refusal belongs to the check and not to
the fixture: the cell-level diff, the drift detector, the double-width
detector, the width check, the trailing check, the height check and the JSON
shape's `first_cell`. One more restores a one-cell tolerance on the drift
edge and requires the two-cell fixture to go clean, so the case that catches
it is the one that has no tolerance to begin with.

An unpainted sheet is not scored here. A sheet's fill is a style assertion on
the rendered buffer, and `snapshot::text` drops every style and trims trailing
blanks, so a correctly filled pane is an all-space interior by construction -
the text cannot carry it. That detector moved to `U3`.

The fixture root follows the harness's scratch helper: `REPLEN_TEST_TMPDIR` when
it is set (and it must exist), `/tmp/opencode` otherwise, never the checkout and
never the process temporary directory, which honours `TMPDIR`. Each case gets
its own `mkdtemp` under that root, and every fixture is removed; a cleanup
that cannot remove its directory raises instead of being ignored.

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
FRAMES = HERE / "frames.py"
SCRATCH_NAME = "replen-frames-test"

CASES: list[tuple[str, Callable[[Path], None]]] = []

CLEAN = {
    "clean-30x5.txt": (
        " NAME      STATE     OWNER\n"
        " alpha     open      den\n"
        " beta      closed    fluffy\n"
        " gamma     open      den\n"
        " delta     open      den\n"
    )
}
# A right-aligned number column whose third value ends one cell left of the
# shared edge (12 and 34 end at column 14, 567 at column 13): the drift a text
# frame can prove, inside a bordered pane.
DRIFT = {
    "drift-28x6.txt": (
        "┌──────────────────────────┐\n"
        "│ item     cost       q    │\n"
        "│ one        12       3    │\n"
        "│ two        34       4    │\n"
        "│ three    567        5    │\n"
        "└──────────────────────────┘\n"
    )
}
# The same column with one value ending two cells left of the shared edge: the
# drift a one-cell tolerance would have hidden, which is why there is none.
DRIFT_TWO = {
    "drift-two-28x6.txt": (
        "┌──────────────────────────┐\n"
        "│ item     cost       q    │\n"
        "│ one        12       3    │\n"
        "│ two        34       4    │\n"
        "│ three   567         5    │\n"
        "└──────────────────────────┘\n"
    )
}
WIDE = {"wide-20x2.txt": "abcdefghij日ijklmnopq\nabcdefghijklmnopqrst\n"}
# A row whose display width is wider than its pane with no wide glyph at all, so
# only the width check can name it.
OVERWIDE = {"over-10x2.txt": "abcdefghijkl\nxyz\n"}
# A row that ends in spaces the reader cannot see.
TRAILING = {"trail-10x2.txt": "abc       \nxyz\n"}
# A frame whose row count disagrees with the height in its name.
WRONGHEIGHT = {"short-10x5.txt": "abc\nxyz\n"}
CELL_A = {"cell-10x2.txt": "abc def\nxyz uvw\n"}
CELL_B = {"cell-10x2.txt": "aXc def\nxyz uvw\n"}

STUB_SNAPSHOT = """#!/bin/sh
dir="$2"
printf 'one two\\nthree four\\n' > "$dir/alpha-10x2.txt"
printf 'five six\\n' > "$dir/beta-12x1.txt"
"""

# One mutation per guard. Each call site is one line in the script, so removing
# the check is a textual substitution the test can assert it applied.
CELL_CALL = "    first = first_cell(a.rows, b.rows)\n"
WIDTH_CALL = "    violations.extend(width_violations(frame))\n"
TRAILING_CALL = "    violations.extend(trailing_violations(frame))\n"
DRIFT_CALL = "    violations.extend(drift_columns(frame.rows))\n"
WIDE_CALL = "    violations.extend(wide_overflow(frame.rows, frame.width))\n"
HEIGHT_CALL = "    violations.extend(height_violations(frame))\n"
DRIFT_EDGE = "            if end != column_end:\n"
JSON_KEY = '        "first_cell": first,\n'

# The committed snapshots the client's own tests pin, scored by the real script
# as part of this suite: the case whose absence let 84 false positives through.
COMMITTED = (
    FRAMES.resolve().parents[2] / "crates" / "replen-tui" / "tests" / "snapshots"
)

DIFF_FRAME_KEYS = {
    "name",
    "status",
    "changed_lines",
    "first_cell",
    "sha256_a",
    "sha256_b",
}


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


def write_frames(directory: Path, frames: dict[str, str]) -> None:
    """Write each frame's exact text under `directory`."""
    directory.mkdir(parents=True, exist_ok=True)
    for name, text in frames.items():
        (directory / name).write_text(text, encoding="utf-8")


def write_stub(root: Path) -> Path:
    """Write a snapshot stand-in that names its output directory as `$2`."""
    stub = root / "snapshot-stub"
    stub.write_text(STUB_SNAPSHOT, encoding="utf-8")
    stub.chmod(0o755)
    return stub


def run(*args: str, script: Path = FRAMES) -> subprocess.CompletedProcess[str]:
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


def frames_of(document: dict[str, object]) -> list[dict[str, object]]:
    """Return the frame records of a JSON document."""
    frames = document.get("frames")
    assert isinstance(frames, list), document
    records: list[dict[str, object]] = []
    for frame in frames:
        assert isinstance(frame, dict), frame
        records.append(frame)
    return records


def kinds(frame: dict[str, object]) -> set[str]:
    """Return the violation kinds a scored frame reports."""
    violations = frame.get("violations")
    assert isinstance(violations, list), frame
    found: set[str] = set()
    for violation in violations:
        assert isinstance(violation, dict), violation
        found.add(str(violation.get("kind")))
    return found


def mutated(root: Path, call: str, replacement: str) -> Path:
    """Return a copy of the script with one guard replaced, proving it applied."""
    source = FRAMES.read_text(encoding="utf-8")
    assert source.count(call) == 1, f"the guard site moved: {call!r}"
    target = root / "frames-mutated.py"
    target.write_text(source.replace(call, replacement), encoding="utf-8")
    return target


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


@case("a clean aligned frame scores 100")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, CLEAN)
    result = run("--score", str(capture), "--json")
    check(result, 0)
    document = payload(result)
    assert document.get("mode") == "score", document
    frames = frames_of(document)
    assert len(frames) == 1, frames
    assert frames[0].get("score") == 100, frames[0]
    assert kinds(frames[0]) == set(), frames[0]


@case("a one-cell change is named row:col with both characters")
def _(root: Path) -> None:
    left = root / "left"
    right = root / "right"
    write_frames(left, CELL_A)
    write_frames(right, CELL_B)
    result = run("--diff", str(left), str(right), "--json")
    check(result, 1)
    frames = frames_of(payload(result))
    assert len(frames) == 1, frames
    frame = frames[0]
    assert frame.get("changed_lines") == 1, frame
    cell = frame.get("first_cell")
    assert cell == {"row": 1, "col": 2, "a": "b", "b": "X"}, cell


@case("an identical capture diffs clean")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, CLEAN)
    result = run("--diff", str(capture), str(capture), "--json")
    check(result, 0)
    frames = frames_of(payload(result))
    assert [frame.get("status") for frame in frames] == ["identical"], frames
    assert frames[0].get("first_cell") is None, frames[0]


@case("a drifted column reds the structural score")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, DRIFT)
    result = run("--score", str(capture), "--json")
    check(result, 1)
    frames = frames_of(payload(result))
    assert frames[0].get("score") != 100, frames[0]
    assert "drift" in kinds(frames[0]), frames[0]


@case("a two-cell drift reds the structural score")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, DRIFT_TWO)
    result = run("--score", str(capture), "--json")
    check(result, 1)
    frames = frames_of(payload(result))
    assert "drift" in kinds(frames[0]), frames[0]


@case("a double-width glyph that overflows reds the structural score")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, WIDE)
    result = run("--score", str(capture), "--json")
    check(result, 1)
    frames = frames_of(payload(result))
    assert "wide" in kinds(frames[0]), frames[0]


@case("a row wider than its pane reds the width check")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, OVERWIDE)
    result = run("--score", str(capture), "--json")
    check(result, 1)
    frames = frames_of(payload(result))
    assert "width" in kinds(frames[0]), frames[0]


@case("a row ending in trailing spaces reds the trailing check")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, TRAILING)
    result = run("--score", str(capture), "--json")
    check(result, 1)
    frames = frames_of(payload(result))
    assert "trailing" in kinds(frames[0]), frames[0]


@case("a frame whose row count disagrees with its name reds the height check")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, WRONGHEIGHT)
    result = run("--score", str(capture), "--json")
    check(result, 1)
    frames = frames_of(payload(result))
    assert "height" in kinds(frames[0]), frames[0]


@case("a capture is deterministic and records every frame")
def _(root: Path) -> None:
    stub = write_stub(root)
    first = root / "first"
    second = root / "second"
    one = run("--capture", str(first), "--binary", str(stub))
    check(one, 0)
    two = run("--capture", str(second), "--binary", str(stub))
    check(two, 0)
    assert len(one.stdout.splitlines()) == 2, one.stdout
    names = sorted(path.name for path in first.iterdir())
    assert names == ["alpha-10x2.txt", "beta-12x1.txt", "manifest.json"], names
    for name in names:
        assert (first / name).read_bytes() == (second / name).read_bytes(), name
    manifest = json.loads((first / "manifest.json").read_text(encoding="utf-8"))
    assert isinstance(manifest, dict), manifest
    assert manifest.get("schema") == 1, manifest
    frames = manifest.get("frames")
    assert isinstance(frames, list) and len(frames) == 2, frames
    assert all(frame.get("sha256") for frame in frames), frames
    assert all(frame.get("summary") for frame in frames), frames


@case("capture refuses a directory holding a file that is not a frame")
def _(root: Path) -> None:
    capture = root / "capture"
    capture.mkdir()
    (capture / "notes.txt").write_text("somebody's work\n", encoding="utf-8")
    stub = write_stub(root)
    result = run("--capture", str(capture), "--binary", str(stub))
    check(result, 2)
    assert "not frames or a manifest" in result.stderr, result.stderr


@case("capture refuses a run that wrote no frames")
def _(root: Path) -> None:
    empty = root / "empty-stub"
    empty.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    empty.chmod(0o755)
    result = run("--capture", str(root / "capture"), "--binary", str(empty))
    check(result, 2)
    assert "holds no frame" in result.stderr, result.stderr


@case("the diff JSON carries the stable shape a lane reads")
def _(root: Path) -> None:
    left = root / "left"
    right = root / "right"
    write_frames(left, CELL_A)
    write_frames(right, CELL_B)
    result = run("--diff", str(left), str(right), "--json")
    document = payload(result)
    assert set(document) == {"mode", "frames"}, document
    frames = frames_of(document)
    assert set(frames[0]) == DIFF_FRAME_KEYS, frames[0]


@case("removing the cell diff leaves the one-cell change unnamed")
def _(root: Path) -> None:
    left = root / "left"
    right = root / "right"
    write_frames(left, CELL_A)
    write_frames(right, CELL_B)
    script = mutated(root, CELL_CALL, "    first = None\n")
    result = run("--diff", str(left), str(right), "--json", script=script)
    frames = frames_of(payload(result))
    assert frames[0].get("first_cell") is None, frames[0]


@case("restoring a one-cell cap hides the two-cell drift")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, DRIFT_TWO)
    script = mutated(
        root,
        DRIFT_EDGE,
        "            if end != column_end and abs(end - column_end) <= 1:\n",
    )
    result = run("--score", str(capture), "--json", script=script)
    check(result, 0)
    frames = frames_of(payload(result))
    assert frames[0].get("score") == 100, frames[0]


@case("removing the drift detector turns the drifted frame clean")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, DRIFT)
    script = mutated(root, DRIFT_CALL, "    pass  # drift detector removed\n")
    result = run("--score", str(capture), "--json", script=script)
    check(result, 0)
    frames = frames_of(payload(result))
    assert frames[0].get("score") == 100, frames[0]


@case("removing the double-width detector turns the wide frame clean")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, WIDE)
    script = mutated(root, WIDE_CALL, "    pass  # wide detector removed\n")
    result = run("--score", str(capture), "--json", script=script)
    check(result, 0)
    frames = frames_of(payload(result))
    assert frames[0].get("score") == 100, frames[0]


@case("removing the width check turns the over-wide frame clean")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, OVERWIDE)
    script = mutated(root, WIDTH_CALL, "    pass  # width check removed\n")
    result = run("--score", str(capture), "--json", script=script)
    check(result, 0)
    frames = frames_of(payload(result))
    assert frames[0].get("score") == 100, frames[0]


@case("removing the trailing check turns the trailing frame clean")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, TRAILING)
    script = mutated(root, TRAILING_CALL, "    pass  # trailing check removed\n")
    result = run("--score", str(capture), "--json", script=script)
    check(result, 0)
    frames = frames_of(payload(result))
    assert frames[0].get("score") == 100, frames[0]


@case("removing the height check turns the wrong-height frame clean")
def _(root: Path) -> None:
    capture = root / "capture"
    write_frames(capture, WRONGHEIGHT)
    script = mutated(root, HEIGHT_CALL, "    pass  # height check removed\n")
    result = run("--score", str(capture), "--json", script=script)
    check(result, 0)
    frames = frames_of(payload(result))
    assert frames[0].get("score") == 100, frames[0]


@case("the committed snapshot tree scores clean")
def _(_root: Path) -> None:
    if not COMMITTED.is_dir():
        raise CannotRunError(f"the committed snapshots are missing: {COMMITTED}")
    result = run("--score", str(COMMITTED), "--json")
    check(result, 0)
    frames = frames_of(payload(result))
    assert len(frames) > 0, "the committed tree judged no frame"
    red = [frame.get("frame") for frame in frames if frame.get("violations")]
    assert red == [], f"{len(red)} committed frame(s) red: {red[:5]}"


@case("removing first_cell from the JSON reds the shape check")
def _(root: Path) -> None:
    left = root / "left"
    right = root / "right"
    write_frames(left, CELL_A)
    write_frames(right, CELL_B)
    script = mutated(root, JSON_KEY, "        # first_cell removed\n")
    result = run("--diff", str(left), str(right), "--json", script=script)
    frames = frames_of(payload(result))
    assert "first_cell" not in frames[0], frames[0]
    assert set(frames[0]) != DIFF_FRAME_KEYS, frames[0]


def main() -> int:
    if not FRAMES.exists():
        print(f"cannot run: {FRAMES} does not exist", file=sys.stderr)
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
