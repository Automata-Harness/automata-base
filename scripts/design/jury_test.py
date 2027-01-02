#!/usr/bin/env python3
"""Both directions of `scripts/design/jury.py`.

A blind pack that is not actually blind, and a tally that reads a missing score
as a zero, are worse than no jury at all: they look like evidence. This suite
builds fixture packs under the harness's scratch root and drives the real
script against them:

- the pack is blind: every file under `<dir>/pack/` is a neutral label, and no
  frame's own name - nor our snapshot filenames - appears in a pack name or a
  pack byte;
- the key is written to `<dir>/key.json`, outside `<dir>/pack/`, where the
  judge brief never reads it;
- a reference named in `references.md` with no image is recorded absent, and a
  present one is labelled and marked as a reference in the key;
- two runs over the same frames produce the same pack (same key, same bytes);
- a judge that omits an axis is reported absent, never as a zero;
- the tally reports our score, the best reference's score and the gap per axis;
- the held-out set is disjoint from the visible set.

Five cases remove one guard from a copy of the script and require the same
fixture to change its answer, so each refusal belongs to the guard and not to
the fixture: the anonymisation, the key-file separation, the absent-not-zero
rule, the held-out disjointness and the per-axis gap.

The fixture root follows the harness's scratch helper: `REPLEN_TEST_TMPDIR` when
it is set (and it must exist), `/tmp/opencode` otherwise, never the checkout and
never the process temporary directory. Each case gets its own `mkdtemp` under
that root, and every fixture is removed; a cleanup that cannot remove its
directory raises instead of being ignored.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed,
2 could not run (the script is missing or the fixture root cannot be acquired).
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING, cast

if TYPE_CHECKING:
    from collections.abc import Callable

HERE = Path(__file__).resolve().parent
JURY = HERE / "jury.py"
SCRATCH_NAME = "replen-jury-test"

VISIBLE_NAMES = (
    "empty-80x24.txt",
    "empty-120x40.txt",
    "empty-200x60.txt",
    "config-80x24.txt",
    "config-120x40.txt",
    "config-200x60.txt",
)
AXIS_SLUGS = (
    "hierarchy",
    "type",
    "spacing",
    "alignment",
    "colour",
    "states",
    "density",
    "floor",
)
LABEL_FILE = re.compile(r"^[A-Z]+\.(txt|png)$")

# One mutation per guard. Each call site is one line in the script, so removing
# the guard is a textual substitution the test can assert it applied.
COPY_CALL = '        destination = pack / f"{label(index)}{path.suffix}"\n'
KEY_CALL = "    key_path = directory / KEY_NAME\n"
ABSENT_CALL = "    if value is None:\n        return None\n"
HELD_CALL = "    return tuple(names)\n"
GAP_CALL = "        gap = reference - ours if ours is not None and reference is not None else None\n"

CASES: list[tuple[str, Callable[[Path], None]]] = []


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


def make_source(root: Path) -> tuple[Path, Path]:
    """Write our frames and one present reference; return their directories."""
    source = root / "source"
    refs = root / "refs"
    source.mkdir()
    refs.mkdir()
    for name in VISIBLE_NAMES:
        (source / name).write_text("one two\nthree four\n", encoding="utf-8")
    (refs / "k9s-resource-list.png").write_bytes(b"\x89PNG\r\n fake reference\n")
    return source, refs


def run(*args: str, script: Path = JURY) -> subprocess.CompletedProcess[str]:
    """Run the real script, or a mutated copy of it, with the given arguments.

    `REPLEN_JURY_ROOT` pins the tree the script reads its frames and documents
    from, so a mutated copy living under the fixture root still finds them.
    """
    env = dict(os.environ)
    env["REPLEN_JURY_ROOT"] = str(JURY.resolve().parents[2])
    return subprocess.run(
        [sys.executable, str(script), *args],
        capture_output=True,
        text=True,
        check=False,
        env=env,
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


def prepare_into(
    packdir: Path, source: Path, refs: Path, script: Path = JURY
) -> dict[str, object]:
    """Run `--prepare` into `packdir` and return the key document."""
    result = run(
        "--prepare",
        str(packdir),
        "--source",
        str(source),
        "--references-dir",
        str(refs),
        "--json",
        script=script,
    )
    check(result, 0)
    key = payload(result).get("key")
    assert isinstance(key, dict), result.stdout
    return cast("dict[str, object]", key)


def frames_of(key: dict[str, object]) -> dict[str, dict[str, object]]:
    """Return the key's frame map, asserting its shape."""
    frames = key.get("frames")
    assert isinstance(frames, dict), key
    out: dict[str, dict[str, object]] = {}
    for label, info in frames.items():
        assert isinstance(info, dict), info
        out[str(label)] = info
    return out


def write_scores(packdir: Path, judge: str, scores: dict[str, object]) -> None:
    """Write one judge's score file under `<packdir>/scores/`."""
    scoresdir = packdir / "scores"
    scoresdir.mkdir(exist_ok=True)
    document = {"judge": judge, "scores": scores}
    (scoresdir / f"{judge}.json").write_text(
        json.dumps(document, indent=2) + "\n", encoding="utf-8"
    )


def tally(packdir: Path, script: Path = JURY) -> dict[str, object]:
    """Run `--tally` and return its JSON document."""
    result = run("--tally", str(packdir), "--json", script=script)
    check(result, 0)
    return payload(result)


def axes_of(document: dict[str, object]) -> dict[str, dict[str, object]]:
    """Return the tally's axis map, asserting its shape."""
    axes = document.get("axes")
    assert isinstance(axes, dict), document
    out: dict[str, dict[str, object]] = {}
    for slug, row in axes.items():
        assert isinstance(row, dict), row
        out[str(slug)] = row
    return out


def mutated(root: Path, call: str, replacement: str) -> Path:
    """Return a copy of the script with one guard replaced, proving it applied."""
    source = JURY.read_text(encoding="utf-8")
    assert source.count(call) == 1, f"the guard site moved: {call!r}"
    target = root / "jury-mutated.py"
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


@case("a pack is blind: no label names ours")
def _(root: Path) -> None:
    source, refs = make_source(root)
    key = prepare_into(root / "packdir", source, refs)
    pack = root / "packdir" / "pack"
    names = sorted(path.name for path in pack.iterdir())
    assert len(names) == len(VISIBLE_NAMES) + 1, names
    for name in names:
        assert LABEL_FILE.match(name), name
    blob = " ".join(names).encode("utf-8") + b"".join(
        path.read_bytes() for path in pack.iterdir()
    )
    for our in VISIBLE_NAMES:
        assert our.encode("utf-8") not in blob, f"{our} leaked into the pack"
    kinds = {str(info.get("kind")) for info in frames_of(key).values()}
    assert kinds == {"ours", "reference"}, kinds


@case("the key is written outside the pack")
def _(root: Path) -> None:
    source, refs = make_source(root)
    prepare_into(root / "packdir", source, refs)
    assert (root / "packdir" / "key.json").is_file(), "no key beside the pack"
    pack = root / "packdir" / "pack"
    assert not (pack / "key.json").exists(), "the key is inside the pack"
    assert all(path.name != "key.json" for path in pack.iterdir()), (
        "a key sits in the pack"
    )


@case("an absent reference is recorded, not dropped")
def _(root: Path) -> None:
    source, refs = make_source(root)
    key = prepare_into(root / "packdir", source, refs)
    absent = key.get("absent_references")
    assert isinstance(absent, list), key
    names = {str(entry.get("name")) for entry in absent if isinstance(entry, dict)}
    assert names == {
        "lazygit commit panel",
        "btop side panel",
        "lazygit empty prompt",
    }, names
    references = [
        info for info in frames_of(key).values() if info.get("kind") == "reference"
    ]
    assert len(references) == 1, references


@case("two runs over the same frames give the same pack")
def _(root: Path) -> None:
    source, refs = make_source(root)
    first = prepare_into(root / "one", source, refs)
    second = prepare_into(root / "two", source, refs)
    assert first == second, "the key differs between two runs"
    one = root / "one" / "pack"
    two = root / "two" / "pack"
    names = sorted(path.name for path in one.iterdir())
    assert names == sorted(path.name for path in two.iterdir()), names
    for name in names:
        assert (one / name).read_bytes() == (two / name).read_bytes(), name


@case("a missing score is absent, not zero")
def _(root: Path) -> None:
    source, refs = make_source(root)
    packdir = root / "packdir"
    key = prepare_into(packdir, source, refs)
    frames = frames_of(key)
    ours = [label for label, info in frames.items() if info.get("kind") == "ours"]
    ref = [label for label, info in frames.items() if info.get("kind") == "reference"]
    scores: dict[str, object] = {}
    for label in ours:
        scores[label] = dict.fromkeys(
            (slug for slug in AXIS_SLUGS if slug != "states"), 6
        )
    for label in ref:
        scores[label] = dict.fromkeys(
            (slug for slug in AXIS_SLUGS if slug != "states"), 8
        )
    write_scores(packdir, "omitter", scores)
    write_scores(packdir, "silent", {})
    document = tally(packdir)
    states = axes_of(document)["states"]
    assert states["ours"] is None, states
    assert states["reference"] is None, states
    assert states["gap"] is None, states
    absent = document.get("absent_judges")
    assert isinstance(absent, list) and "silent" in absent, absent


@case("the tally reports our score, the reference's and the gap per axis")
def _(root: Path) -> None:
    source, refs = make_source(root)
    packdir = root / "packdir"
    key = prepare_into(packdir, source, refs)
    frames = frames_of(key)
    ours = [label for label, info in frames.items() if info.get("kind") == "ours"]
    ref = [label for label, info in frames.items() if info.get("kind") == "reference"]
    scores: dict[str, object] = {}
    for label in ours:
        scores[label] = dict.fromkeys(AXIS_SLUGS, 6)
    for label in ref:
        scores[label] = dict.fromkeys(AXIS_SLUGS, 8)
    write_scores(packdir, "judge-one", scores)
    axes = axes_of(tally(packdir))
    assert set(axes) == set(AXIS_SLUGS), sorted(axes)
    for slug in AXIS_SLUGS:
        row = axes[slug]
        assert row["ours"] == 6.0, row
        assert row["reference"] == 8.0, row
        assert row["gap"] == 2.0, row


@case("the held-out set is disjoint from the visible set")
def _(_root: Path) -> None:
    result = run("--sets", "--json")
    check(result, 0)
    document = payload(result)
    visible = document.get("visible")
    held = document.get("held_out")
    assert isinstance(visible, list) and isinstance(held, list), document
    assert visible and held, document
    assert document.get("disjoint") is True, document
    assert set(visible).isdisjoint(held), document


@case("removing the anonymisation leaks our frame names into the pack")
def _(root: Path) -> None:
    script = mutated(root, COPY_CALL, "        destination = pack / path.name\n")
    source, refs = make_source(root)
    prepare_into(root / "packdir", source, refs, script=script)
    names = sorted(path.name for path in (root / "packdir" / "pack").iterdir())
    assert any(name in VISIBLE_NAMES for name in names), names


@case("writing the key into the pack breaks the key separation")
def _(root: Path) -> None:
    script = mutated(root, KEY_CALL, "    key_path = pack / KEY_NAME\n")
    source, refs = make_source(root)
    prepare_into(root / "packdir", source, refs, script=script)
    assert (root / "packdir" / "pack" / "key.json").is_file(), (
        "key not written into the pack"
    )


@case("reading a missing score as zero breaks the absent rule")
def _(root: Path) -> None:
    script = mutated(root, ABSENT_CALL, "    if value is None:\n        return 0.0\n")
    source, refs = make_source(root)
    packdir = root / "packdir"
    key = prepare_into(packdir, source, refs)
    frames = frames_of(key)
    ours = [label for label, info in frames.items() if info.get("kind") == "ours"]
    ref = [label for label, info in frames.items() if info.get("kind") == "reference"]
    scores: dict[str, object] = {}
    for label in ours + ref:
        scores[label] = dict.fromkeys(
            (slug for slug in AXIS_SLUGS if slug != "states"), 6
        )
    write_scores(packdir, "omitter", scores)
    states = axes_of(tally(packdir, script=script))["states"]
    assert states["ours"] == 0.0, states


@case("a held-out name that is also visible breaks disjointness")
def _(root: Path) -> None:
    script = mutated(root, HELD_CALL, '    return (*names, "empty-80x24.txt")\n')
    result = run("--sets", "--json", script=script)
    check(result, 0)
    assert payload(result).get("disjoint") is False, payload(result)


@case("dropping the gap computation hides the per-axis gap")
def _(root: Path) -> None:
    script = mutated(root, GAP_CALL, "        gap = None\n")
    source, refs = make_source(root)
    packdir = root / "packdir"
    key = prepare_into(packdir, source, refs)
    frames = frames_of(key)
    ours = [label for label, info in frames.items() if info.get("kind") == "ours"]
    ref = [label for label, info in frames.items() if info.get("kind") == "reference"]
    scores: dict[str, object] = {}
    for label in ours:
        scores[label] = dict.fromkeys(AXIS_SLUGS, 6)
    for label in ref:
        scores[label] = dict.fromkeys(AXIS_SLUGS, 8)
    write_scores(packdir, "judge-one", scores)
    axes = axes_of(tally(packdir, script=script))
    assert all(row["gap"] is None for row in axes.values()), axes


def main() -> int:
    if not JURY.exists():
        print(f"cannot run: {JURY} does not exist", file=sys.stderr)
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
