#!/usr/bin/env python3
"""Build a blind design jury pack, and tally the judges' scores.

A design review that asks a model "is this UI good?" answers "looks clean,
8/10". The honest signal is a blind comparison: put our frames next to named
references, hide which is which behind neutral labels, and let fresh judges
score every labelled frame on the eight `design-rubric` axes. This tool is the
machinery around that:

- `--prepare <dir>` builds the pack. It copies our frames (the two scored
  states of `docs/design/review-2026-12-08.md`, `empty` and `config`, at the
  three sizes) and the reference frames named in `docs/design/references.md`
  into `<dir>/pack/`, each renamed `A`, `B`, `C`, ... The label order is
  shuffled by a seed taken from the frames' content hashes, so two runs over
  the same frames produce the same pack. The label->identity mapping is written
  to `<dir>/key.json`, which the judge brief (`docs/design/jury.md`) tells the
  judge never to read. A reference named in `references.md` with no image in
  the tree is recorded as absent in the key and printed, never silently
  dropped.
- `--tally <dir>` reads every `<dir>/scores/<judge>.json`, de-anonymises the
  labels through the key, and prints, per axis, our score, the best reference's
  score and the gap. A judge that returned nothing, or omitted an axis, is
  reported absent - never as a zero, because zero is a judgment that the axis
  failed and absent is the honest statement that nobody scored it.
- `--sets` prints the visible and held-out frame sets, so the anti-Goodhart
  split can be checked: a frame the fix loop looks at while fixing may not also
  be in the held-out set it is scored on afterwards. `--prepare --held-out`
  builds the held-out pack instead of the visible one.

`docs/design/held-out.md` is the source of truth for the held-out names; this
tool reads them from its fenced `held-out` block. `docs/design/references.md`
names the references; the expected image file for each is in `REFERENCE_FILES`,
looked for under `docs/design/references/`.

Exit codes follow the gate convention: 0 the command did its work, 2 the tool
could not ask its question (a missing frame, a directory holding strangers, a
key that cannot be read). A tally is informational and does not gate, so it
exits 0 even when a gap is positive.

The text reports are for a person; `--json` is the stable shape a lane parses.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import cast

ROOT = Path(
    os.environ.get("REPLEN_JURY_ROOT") or str(Path(__file__).resolve().parents[2])
)
"""The workspace root, three directories above `scripts/design/jury.py`.

`REPLEN_JURY_ROOT` lets the test drive a copy of this script from a fixture
directory without losing the tree it reads the frames and documents from.
"""

COMMITTED = ROOT / "crates" / "replen-tui" / "tests" / "snapshots"
"""The committed frames the client's own tests pin."""

HELD_OUT_DOC = ROOT / "docs" / "design" / "held-out.md"
"""The document naming the frames the fix loop never looks at."""

DEFAULT_REFERENCES_DIR = ROOT / "docs" / "design" / "references"
"""Where a reference image is looked for, when one has been captured."""

PACK_DIR = "pack"
KEY_NAME = "key.json"
SCORES_DIR = "scores"

SIZES = ("80x24", "120x40", "200x60")
"""The three sizes a frame is drawn at, from `frames.py`'s convention."""

VISIBLE_TARGETS = ("empty", "config")
"""The two scored states of the round-0 review: the empty shell and the sheet."""

AXES = (
    ("hierarchy", "hierarchy"),
    ("type", "type discipline"),
    ("spacing", "spacing rhythm"),
    ("alignment", "alignment"),
    ("colour", "colour as meaning"),
    ("states", "states"),
    ("density", "density"),
    ("floor", "floor"),
)
"""The eight `design-rubric` axes: the score-file slug and the display name."""

REFERENCE_FILES = (
    ("k9s resource list", "k9s-resource-list.png"),
    ("lazygit commit panel", "lazygit-commit-panel.png"),
    ("btop side panel", "btop-side-panel.png"),
    ("lazygit empty prompt", "lazygit-empty-prompt.png"),
)
"""Each reference `docs/design/references.md` names, and the image it expects.

No image is in the tree today - `references.md` describes the references
rather than capturing them - so every entry is reported absent until a later
round captures one with the `design-reference-capture` skill.
"""

SCHEMA = 1
"""The key file's format version."""

EXIT_OK = 0
EXIT_CANNOT = 2

FENCE = chr(96) * 3
"""The fence a fenced code block opens and closes with."""

FRAME = re.compile(r"^(?P<target>.+)-(?P<width>\d+)x(?P<height>\d+)\.txt$")


class CannotRunError(Exception):
    """The question could not be asked, which is exit 2."""


class UsageError(Exception):
    """The command line does not name a mode, which is exit 2."""


MIN_SCORE = 0
MAX_SCORE = 10
"""The score a judge writes on an axis, inclusive; anything outside is absent."""


def as_mapping(value: object, what: str) -> dict[str, object]:
    """Return `value` as a mapping, or raise the cannot-run.

    The key file and the score files are JSON a judge or a lane wrote, so the
    tool checks their shape at the boundary instead of trusting it. An `assert`
    would do the same in a test but vanishes under `-O`, and a pack this tool
    builds must not depend on the interpreter's optimisation to stay safe.
    """
    if not isinstance(value, dict):
        msg = f"{what} is not a mapping"
        raise CannotRunError(msg)
    return cast("dict[str, object]", value)


def as_list(value: object, what: str) -> list[object]:
    """Return `value` as a list, or raise the cannot-run."""
    if not isinstance(value, list):
        msg = f"{what} is not a list"
        raise CannotRunError(msg)
    return cast("list[object]", value)


@dataclass(frozen=True)
class Command:
    """What the command line asked for."""

    mode: str
    directory: Path
    source: Path
    references_dir: Path
    held_out: bool
    as_json: bool


def label(index: int) -> str:
    """Return the label for the frame at `index`: A..Z, then AA, AB, ..."""
    letters = ""
    value = index + 1
    while value:
        value, remainder = divmod(value - 1, 26)
        letters = chr(65 + remainder) + letters
    return letters


def visible_names() -> tuple[str, ...]:
    """Return the frames the fix loop looks at: the two states, three sizes."""
    return tuple(f"{target}-{size}.txt" for target in VISIBLE_TARGETS for size in SIZES)


def fenced_block(text: str, tag: str) -> list[str]:
    """Return the non-blank, non-comment lines of a fenced `tag` block."""
    lines: list[str] = []
    inside = False
    for line in text.splitlines():
        if line.strip() == FENCE + tag:
            inside = True
            continue
        if inside and line.strip() == FENCE:
            break
        if inside:
            trimmed = line.strip()
            if trimmed and not trimmed.startswith("#"):
                lines.append(trimmed)
    return lines


def held_out_names(path: Path = HELD_OUT_DOC) -> tuple[str, ...]:
    """Return the held-out frame names, read from `docs/design/held-out.md`."""
    if not path.is_file():
        msg = f"the held-out document is missing: {path}"
        raise CannotRunError(msg)
    names = fenced_block(path.read_text(encoding="utf-8"), "held-out")
    if not names:
        msg = f"{path} has no fenced held-out block"
        raise CannotRunError(msg)
    return tuple(names)


def our_frames(source: Path, *, held_out: bool) -> list[Path]:
    """Return the paths of our frames for the visible or the held-out pack."""
    names = held_out_names() if held_out else visible_names()
    paths: list[Path] = []
    for name in names:
        path = source / name
        if not path.is_file():
            msg = f"the frame {name} is missing from {source}"
            raise CannotRunError(msg)
        paths.append(path)
    return paths


def reference_entries(
    references_dir: Path,
) -> tuple[list[tuple[str, Path]], list[dict[str, str]]]:
    """Return the present reference images and the absent ones, by name.

    A reference named in `references.md` with no image in the tree is recorded
    as absent rather than dropped: a pack that silently omitted it would tell
    the judge our frames stand alone when they were meant to stand next to a
    bar.
    """
    present: list[tuple[str, Path]] = []
    absent: list[dict[str, str]] = []
    for name, filename in REFERENCE_FILES:
        path = references_dir / filename
        if path.is_file():
            present.append((name, path))
        else:
            absent.append({"name": name, "expected": str(path)})
    return present, absent


def build_items(
    source: Path, references_dir: Path, *, held_out: bool
) -> tuple[list[tuple[str, str, Path]], list[dict[str, str]]]:
    """Return (kind, name, path) for every frame in the pack, and the absents."""
    items: list[tuple[str, str, Path]] = [
        ("ours", path.name, path) for path in our_frames(source, held_out=held_out)
    ]
    present, absent = reference_entries(references_dir)
    items.extend(("reference", name, path) for name, path in present)
    return items, absent


def pack_seed(items: list[tuple[str, str, Path]]) -> str:
    """Return a seed derived from the frames' identities and content hashes.

    Two runs over the same frames give the same seed, so the shuffle that hides
    which frame is which is deterministic - the repo's rule - and a frame that
    changed gets a new order, which is harmless because the order reveals
    nothing on its own.
    """
    digest = hashlib.sha256()
    for kind, name, path in sorted(items, key=lambda item: (item[0], item[1])):
        digest.update(kind.encode("utf-8"))
        digest.update(b"\0")
        digest.update(name.encode("utf-8"))
        digest.update(b"\0")
        digest.update(hashlib.sha256(path.read_bytes()).hexdigest().encode("utf-8"))
        digest.update(b"\n")
    return digest.hexdigest()


def order_items(
    items: list[tuple[str, str, Path]], seed: str
) -> list[tuple[str, str, Path]]:
    """Return the items in the shuffled order the seed fixes.

    The order is a sort by a hash of the seed and each item's identity, which is
    a shuffle as far as the reader is concerned - the seed does not correlate
    with anything a judge can see - but is deterministic without a random number
    generator, so two runs over the same frames give the same order and no
    mutable global state is touched.
    """

    def rank(item: tuple[str, str, Path]) -> str:
        kind, name, _path = item
        return hashlib.sha256(f"{seed}\0{kind}\0{name}".encode()).hexdigest()

    return sorted(items, key=rank)


def prepare_directory(directory: Path) -> Path:
    """Make `directory` ready for a fresh pack, or refuse it.

    `pack/` is derived and cleared; `key.json` and `scores/` are the tool's own
    outputs and are kept or overwritten. Anything else is somebody's work, and
    removing it would be the tool destroying what it was asked to build.
    """
    if directory.exists() and not directory.is_dir():
        msg = f"{directory} exists and is not a directory"
        raise CannotRunError(msg)
    try:
        directory.mkdir(parents=True, exist_ok=True)
        strangers = [
            path.name
            for path in directory.iterdir()
            if path.name not in {PACK_DIR, KEY_NAME, SCORES_DIR}
        ]
    except OSError as error:
        msg = f"cannot prepare {directory}: {error}"
        raise CannotRunError(msg) from error
    if strangers:
        names = ", ".join(sorted(strangers)[:5])
        msg = f"{directory} holds files that are not a pack, a key or scores: {names}"
        raise CannotRunError(msg)
    pack = directory / PACK_DIR
    try:
        if pack.exists():
            shutil.rmtree(pack)
        pack.mkdir(parents=True)
    except OSError as error:
        msg = f"cannot clear {pack}: {error}"
        raise CannotRunError(msg) from error
    return pack


def prepare(
    directory: Path, source: Path, references_dir: Path, *, held_out: bool
) -> dict[str, object]:
    """Build the blind pack under `directory` and return its key document."""
    pack = prepare_directory(directory)
    items, absent = build_items(source, references_dir, held_out=held_out)
    if not items:
        msg = "the pack would hold no frame"
        raise CannotRunError(msg)
    seed = pack_seed(items)
    ordered = order_items(items, seed)
    frames: dict[str, object] = {}
    for index, (kind, name, path) in enumerate(ordered):
        destination = pack / f"{label(index)}{path.suffix}"
        try:
            destination.write_bytes(path.read_bytes())
        except OSError as error:
            msg = f"cannot write {destination}: {error}"
            raise CannotRunError(msg) from error
        frames[label(index)] = {"kind": kind, "name": name}
    key: dict[str, object] = {
        "schema": SCHEMA,
        "seed": seed,
        "held_out": held_out,
        "frames": frames,
        "absent_references": absent,
    }
    key_path = directory / KEY_NAME
    text = json.dumps(key, indent=2, sort_keys=True) + "\n"
    try:
        key_path.write_text(text, encoding="utf-8")
    except OSError as error:
        msg = f"cannot write {key_path}: {error}"
        raise CannotRunError(msg) from error
    return key


def print_prepare(key: dict[str, object]) -> None:
    """Print the pack's labels and sizes, without naming which frame is ours."""
    frames = as_mapping(key.get("frames"), "the key's frames")
    for lab in sorted(frames):
        info = as_mapping(frames[lab], f"the key's frame {lab}")
        name = str(info.get("name", ""))
        match = FRAME.match(name)
        size = f"{match.group('width')}x{match.group('height')}" if match else "image"
        print(f"{lab}  {size}")
    absent = as_list(key.get("absent_references"), "the key's absent references")
    for entry in absent:
        info = as_mapping(entry, "an absent reference")
        print(
            f"absent reference: {info.get('name')} (no image at {info.get('expected')})"
        )


def read_key(directory: Path) -> dict[str, object]:
    """Read the key file, or raise the cannot-run."""
    path = directory / KEY_NAME
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except OSError as error:
        msg = f"cannot read the key {path}: {error}"
        raise CannotRunError(msg) from error
    except json.JSONDecodeError as error:
        msg = f"{path} is not JSON: {error}"
        raise CannotRunError(msg) from error
    if not isinstance(document, dict):
        msg = f"{path} is not a key document"
        raise CannotRunError(msg)
    return cast("dict[str, object]", document)


def axis_score(frame_scores: object, axis: str) -> float | None:
    """Return a frame's score on one axis, or `None` when it did not score it.

    A missing axis, a null, or a value that is not a number in 0-10 is absent -
    the honest statement that the judge did not score it - never a zero.
    """
    if not isinstance(frame_scores, dict):
        return None
    value = frame_scores.get(axis)
    if value is None:
        return None
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        score = float(value)
    elif isinstance(value, dict):
        inner = value.get("score")
        if isinstance(inner, bool) or not isinstance(inner, (int, float)):
            return None
        score = float(inner)
    else:
        return None
    if score < MIN_SCORE or score > MAX_SCORE:
        return None
    return score


def read_judges(scores_dir: Path) -> tuple[list[dict[str, object]], list[str]]:
    """Return the judges that scored, and the names of those that returned nothing."""
    judges: list[dict[str, object]] = []
    absent: list[str] = []
    if not scores_dir.is_dir():
        return judges, absent
    for path in sorted(scores_dir.glob("*.json")):
        try:
            document = json.loads(path.read_text(encoding="utf-8"))
        except OSError, json.JSONDecodeError:
            absent.append(path.stem)
            continue
        scores = document.get("scores") if isinstance(document, dict) else None
        if not isinstance(scores, dict) or not scores:
            absent.append(path.stem)
            continue
        name = (
            document.get("judge", path.stem)
            if isinstance(document, dict)
            else path.stem
        )
        judges.append({"name": str(name), "scores": scores})
    return judges, absent


def mean(values: list[float]) -> float | None:
    """Return the mean of the values, or `None` when there are none."""
    if not values:
        return None
    return sum(values) / len(values)


def tally(directory: Path) -> dict[str, object]:
    """De-anonymise the judges' scores and compute our score, reference, gap."""
    key = read_key(directory)
    frames = as_mapping(key.get("frames"), "the key's frames")
    ours_labels = [
        lab
        for lab, info in frames.items()
        if isinstance(info, dict) and info.get("kind") == "ours"
    ]
    ref_labels = [
        lab
        for lab, info in frames.items()
        if isinstance(info, dict) and info.get("kind") == "reference"
    ]
    judges, absent_judges = read_judges(directory / SCORES_DIR)
    axes: dict[str, object] = {}
    for slug, display in AXES:
        ours_values: list[float] = []
        ref_values: list[float] = []
        for judge in judges:
            scores = as_mapping(judge["scores"], "a judge's scores")
            for lab in ours_labels:
                score = axis_score(scores.get(lab), slug)
                if score is not None:
                    ours_values.append(score)
            for lab in ref_labels:
                score = axis_score(scores.get(lab), slug)
                if score is not None:
                    ref_values.append(score)
        ours = mean(ours_values)
        reference = max(ref_values) if ref_values else None
        gap = reference - ours if ours is not None and reference is not None else None
        axes[slug] = {
            "axis": display,
            "ours": ours,
            "reference": reference,
            "gap": gap,
        }
    return {
        "mode": "tally",
        "judges": [judge["name"] for judge in judges],
        "absent_judges": absent_judges,
        "axes": axes,
    }


def number(value: object) -> str:
    """Return a score for printing, or `absent` when it is not a number."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return "absent"
    return f"{value:.1f}"


def print_tally(document: dict[str, object]) -> None:
    """Print the tally, one line per axis, absent where nobody scored."""
    axes = as_mapping(document.get("axes"), "the tally's axes")
    print(f"{'axis':<18}{'ours':>8}{'reference':>12}{'gap':>8}")
    for slug, _display in AXES:
        row = as_mapping(axes[slug], f"the tally's {slug} row")
        print(
            f"{row.get('axis')!s:<18}"
            f"{number(row.get('ours')):>8}"
            f"{number(row.get('reference')):>12}"
            f"{number(row.get('gap')):>8}"
        )
    judges = as_list(document.get("judges"), "the tally's judges")
    absent = as_list(document.get("absent_judges"), "the tally's absent judges")
    names = ", ".join(str(name) for name in judges) if judges else "none"
    print(f"\njudges: {names}")
    if absent:
        print(f"absent judges: {', '.join(str(name) for name in absent)}")


def sets_document() -> dict[str, object]:
    """Return the visible and held-out frame sets, and whether they are disjoint."""
    visible = visible_names()
    held = held_out_names()
    return {
        "mode": "sets",
        "visible": list(visible),
        "held_out": list(held),
        "disjoint": set(visible).isdisjoint(held),
    }


def emit_json(document: dict[str, object]) -> None:
    """Print one JSON document, sorted so a lane can compare two runs."""
    print(json.dumps(document, indent=2, sort_keys=True))


def run_prepare(command: Command) -> int:
    """Build the pack and report its labels; return the exit code."""
    key = prepare(
        command.directory,
        command.source,
        command.references_dir,
        held_out=command.held_out,
    )
    if command.as_json:
        emit_json({"mode": "prepare", "key": key})
    else:
        print_prepare(key)
    return EXIT_OK


def run_tally(command: Command) -> int:
    """Tally the judges' scores and report; return the exit code."""
    document = tally(command.directory)
    if command.as_json:
        emit_json(document)
    else:
        print_tally(document)
    return EXIT_OK


def run_sets(_command: Command) -> int:
    """Print the visible and held-out sets; return the exit code."""
    emit_json(sets_document())
    return EXIT_OK


def take_mode(tokens: list[str]) -> tuple[str, list[str]]:
    """Split the mode flag from the arguments that follow it."""
    if not tokens:
        msg = "no mode: pass --prepare <dir>, --tally <dir> or --sets"
        raise UsageError(msg)
    mode = tokens[0]
    if mode not in {"--prepare", "--tally", "--sets"}:
        msg = f"unknown mode {mode!r}: pass --prepare, --tally or --sets"
        raise UsageError(msg)
    return mode, tokens[1:]


def take_value(tokens: list[str], index: int, flag: str) -> Path:
    """Return the path that follows `flag`, or refuse a flag with no value."""
    if index + 1 >= len(tokens):
        msg = f"{flag} needs a directory"
        raise UsageError(msg)
    return Path(tokens[index + 1])


def scan_options(
    tokens: list[str],
) -> tuple[bool, bool, Path, Path, list[str]]:
    """Return (as_json, held_out, source, references_dir, values) from tokens."""
    as_json = False
    held_out = False
    source = COMMITTED
    references_dir = DEFAULT_REFERENCES_DIR
    values: list[str] = []
    index = 0
    while index < len(tokens):
        argument = tokens[index]
        if argument == "--json":
            as_json = True
            index += 1
        elif argument == "--held-out":
            held_out = True
            index += 1
        elif argument == "--source":
            source = take_value(tokens, index, argument)
            index += 2
        elif argument == "--references-dir":
            references_dir = take_value(tokens, index, argument)
            index += 2
        elif argument.startswith("--"):
            msg = f"unknown option {argument!r}"
            raise UsageError(msg)
        else:
            values.append(argument)
            index += 1
    return as_json, held_out, source, references_dir, values


def parse(argv: list[str]) -> Command:
    """Parse the command line."""
    mode, tokens = take_mode(argv)
    as_json, held_out, source, references_dir, values = scan_options(tokens)
    if mode == "--sets":
        if values:
            msg = "--sets takes no directory"
            raise UsageError(msg)
        return Command("sets", Path(), source, references_dir, held_out, as_json)
    if len(values) != 1:
        msg = f"{mode} needs one directory"
        raise UsageError(msg)
    name = "prepare" if mode == "--prepare" else "tally"
    return Command(name, Path(values[0]), source, references_dir, held_out, as_json)


def main(argv: list[str]) -> int:
    """Run the mode the command line names; return the exit code."""
    try:
        command = parse(argv)
    except UsageError as error:
        print(f"jury: {error}", file=sys.stderr)
        return EXIT_CANNOT
    try:
        if command.mode == "prepare":
            return run_prepare(command)
        if command.mode == "sets":
            return run_sets(command)
        return run_tally(command)
    except CannotRunError as error:
        print(f"jury: cannot run: {error}", file=sys.stderr)
        return EXIT_CANNOT


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
