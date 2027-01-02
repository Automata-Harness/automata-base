#!/usr/bin/env python3
"""Both directions of `scripts/gates/parity.py`, and the wrapper over it.

A parity gate that only ever ran over a record whose claims hold proves that it
can print `ok`, not that it can refuse anything. This test builds a small tree
per case - one migration record, a two-item board, one crate's source file and a
`cargo` stand-in that answers `--list` with a known test set - and runs the real
script against it. Nothing is mocked: the script under test is the one the gate
runs, and `cargo` is a stand-in only because listing a real crate's tests would
make this suite depend on a build.

The cases are the directions the gate has to get right:

- a record whose claims hold is green, and a kept row may name a filter or a
  file;
- a kept behaviour whose filter matches no listed test is red, and the refusal
  names the row;
- a dropped behaviour naming an item that is not on the board is red, and the
  refusal names the row;
- a record that declares `parity: unverifiable` is green and prints its reason,
  and the declaration is red when its owner is closed, absent, or unnamed;
- a record with no `parity:` field and no claim table is red rather than
  skipped, and so is `parity: checked` with no claim table;
- a deleted tool row is red and names the tool, in either area; a row this tree
  added is green, because the inventory is held to the reference's set and not
  to its own; an area the gate holds no expected set for reds unless the record
  declares a `tools:` count, and a declared count is checked against the rows;
- a missing area, a path-shaped area and a missing argument are cannot-run (2),
  never a clean exit; a filter that needs `cargo` on a host without it is 2.

The last group drives the **wrapper** rather than the checker, because the
wrapper's `all` aggregation is a second decision with its own exit code and the
checker's cases say nothing about it. `parity.sh all` is installed into each
fixture as a byte copy - it resolves its tree from its own path, so a copy is
the only way to aim it at a fixture - and the cases assert the three codes the
header promises: 0 over records that hold, 1 over a claim that does not, 2 when
a record cannot be read and 2 over a directory with no record at all. Two more
pin the parts a code alone would not: the directory's `README.md` is skipped
rather than read, and a cannot-run area outranks a red one. A final case removes
the aggregation (`exit "$status"` becomes `exit 0`) and requires the red fixture
to go green, so the refusal is the aggregation's and not the fixture's.

Three cases remove a check from a copy of a script and require the same fixture
to change its answer: the refusal belongs to the check, not to the fixture.

The fixture root follows the harness's scratch helper: `REPLEN_TEST_TMPDIR` when it
is set (and it must exist), `/tmp/opencode` otherwise, never the checkout and
never the process temporary directory, which honours `TMPDIR`. Each case gets
its own `mkdtemp` under that root, and every fixture is removed; a cleanup that
cannot remove its directory raises instead of being ignored.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed, 2
could not run (a script is missing or the fixture root cannot be acquired).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable

HERE = Path(__file__).resolve().parent
PARITY = HERE / "parity.py"
WRAPPER = HERE / "parity.sh"
SCRATCH_NAME = "replen-parity-test"

CARGO = """#!/bin/sh
printf 'knowledge::corpus::parses: test\\n'
printf 'knowledge::fusion::merges: test\\n'
"""

# The two call sites the red-proofs mutate. They are one line each so removing
# a check is a textual substitution the test can assert it applied.
KEPT_CALL = "    kept_bad = kept_verdicts(kept, tree, cache)\n"
DROPPED_CALL = "    dropped_bad = dropped_verdicts(dropped, board)\n"
# The tool check's call site, in the same shape.
TOOL_CALL = "    tool_problems, rows, held = tool_verdicts(area, text, fields or {})\n"
# The wrapper's aggregation, in the same shape: the one line that turns the
# worst per-area answer into the gate's exit code.
WRAPPER_EXIT = 'exit "$status"\n'

# The reference's own tool sets, written here by hand rather than read from the
# gate's table: an expectation copied from the code under test would agree with
# it by construction, and the point of these cases is that the record and the
# reference disagree.
KNOWLEDGE_TOOLS = [
    "recall",
    "context_for_task",
    "get",
    "related",
    "decisions_for",
    "constraints_for",
    "index_status",
    "reindex",
]
RESEARCH_TOOLS = ["citations", "get", "library", "search"]

GOOD_KEPT = [
    "| corpus parsing | `cargo test -p replen-knowledge --locked -- corpus` |\n",
    "| budget envelopes | `crates/replen-knowledge/src/tools.rs` |\n",
]
GOOD_DROPPED = ["| embeddings path | `X7.9` |\n"]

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
    """Where fixtures live: `REPLEN_TEST_TMPDIR` when set, `/tmp/opencode` otherwise.

    The same rule `unsafe_test.py` and `deps_test.py` follow, so one variable
    moves every suite. A configured root must already exist: the variable names
    a directory the caller vouched for, and a missing one is exit 2 rather than
    a new tree in a place nobody named. The default is created when missing. A
    root that cannot be created tested nothing, so it is also exit 2.
    """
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


def board_item(root: Path, item: str, state: str) -> None:
    """Write a board item in the shape `dispatch.py validate` expects to read."""
    (root / ".replen" / "todo" / f"{item}.md").write_text(
        f"---\nid: {item}\ntitle: {item}\nstate: {state}\n---\n\n# {item}\n",
        encoding="utf-8",
    )


def make_fixture() -> Path:
    """Build a tree with a board, one source file, a `cargo` stand-in and no record."""
    try:
        root = Path(tempfile.mkdtemp(prefix="fixture-", dir=scratch_root()))
    except OSError as error:
        raise CannotRunError(f"the fixture could not be created: {error}") from error
    (root / "docs" / "migration").mkdir(parents=True)
    (root / "crates" / "replen-knowledge" / "src").mkdir(parents=True)
    (root / "crates" / "replen-knowledge" / "src" / "tools.rs").write_text(
        "// the budget envelope rule\n", encoding="utf-8"
    )
    (root / ".replen" / "todo").mkdir(parents=True)
    board_item(root, "X7.9", "open")
    board_item(root, "X7.8", "closed")
    (root / "bin").mkdir()
    cargo = root / "bin" / "cargo"
    cargo.write_text(CARGO, encoding="utf-8")
    cargo.chmod(0o755)
    return root


def write_record(root: Path, text: str) -> None:
    (root / "docs" / "migration" / "knowledge.md").write_text(text, encoding="utf-8")


def checked(
    kept: list[str],
    dropped: list[str],
    tools: list[str] | None = None,
    area: str = "knowledge",
) -> str:
    """Return a record declaring checked parity, with the two claim tables.

    The tool inventory is written too. The gate holds an area to the reference's
    own set, so a record without one reds before its claims are read, and these
    cases are about the claims; the cases about the inventory pass their own.
    """
    inventory = KNOWLEDGE_TOOLS if tools is None else tools
    return (
        f"---\narea: {area}\nparity: checked\n---\n\n"
        "# Knowledge absorption\n\n"
        "| Tool | Home | Verdict |\n|---|---|---|\n"
        + "".join(f"| `{name}` | `{name}` | moved |\n" for name in inventory)
        + "\n| Behaviour | Test |\n|---|---|\n"
        + "".join(kept)
        + "\n| Behaviour | Item |\n|---|---|\n"
        + "".join(dropped)
    )


def without(names: list[str], gone: str) -> list[str]:
    """Return `names` minus one: a tool inventory with a row deleted."""
    return [name for name in names if name != gone]


def unverifiable(
    owner: str = "X7.9",
    reason: str = "no behaviour moved; the record documents the licence gate",
) -> str:
    """Return a record that declares it has nothing mechanically checkable to say."""
    return (
        "---\n"
        "area: knowledge\n"
        "parity: unverifiable\n"
        f"parity-owner: {owner}\n"
        f"parity-reason: {reason}\n"
        "---\n\n# Knowledge absorption\n\nThe prose record is X7.9's.\n"
    )


def run(
    root: Path,
    *args: str,
    script: Path = PARITY,
    with_cargo: bool = True,
) -> subprocess.CompletedProcess[str]:
    """Run the real script inside the fixture with the stand-in on PATH."""
    environment = dict(os.environ)
    if with_cargo:
        environment["PATH"] = f"{root / 'bin'}{os.pathsep}{environment.get('PATH', '')}"
    else:
        environment["PATH"] = str(root / "bin")
    return subprocess.run(
        [sys.executable, str(script), *args],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=environment,
    )


def check(result: subprocess.CompletedProcess[str], expected: int) -> None:
    """Assert a result's exit code, with both streams in the failure message."""
    assert result.returncode == expected, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )


def output(result: subprocess.CompletedProcess[str]) -> str:
    return result.stdout + result.stderr


def mutated(root: Path, call: str, replacement: str) -> Path:
    """Return a copy of the script with one check replaced, and proof it replaced it."""
    source = PARITY.read_text(encoding="utf-8")
    assert source.count(call) == 1, f"the call site moved: {call!r}"
    target = root / "parity-mutated.py"
    target.write_text(source.replace(call, replacement), encoding="utf-8")
    return target


def write_area(root: Path, area: str, text: str) -> None:
    """Write one migration record under the fixture's `docs/migration/`."""
    (root / "docs" / "migration" / f"{area}.md").write_text(text, encoding="utf-8")


def install_wrapper(root: Path) -> Path:
    """Copy the real wrapper and its checker into the fixture and return the wrapper.

    The wrapper resolves the tree it checks from its own path (`$here/../..`), so
    a copy is the only way to aim it at a fixture: running the checkout's own
    file would check the checkout. The copy is the script's own bytes, which is
    what makes the exit code the real wrapper's answer rather than a
    reimplementation's - the same rule `mutated` follows for the checker.
    """
    gates = root / "scripts" / "gates"
    gates.mkdir(parents=True)
    wrapper = gates / "parity.sh"
    wrapper.write_text(WRAPPER.read_text(encoding="utf-8"), encoding="utf-8")
    (gates / "parity.py").write_text(
        PARITY.read_text(encoding="utf-8"), encoding="utf-8"
    )
    return wrapper


def run_wrapper(
    root: Path, *args: str, script: Path | None = None
) -> subprocess.CompletedProcess[str]:
    """Run the wrapper copy over the fixture, with the `cargo` stand-in on PATH."""
    environment = dict(os.environ)
    environment["PATH"] = f"{root / 'bin'}{os.pathsep}{environment.get('PATH', '')}"
    return subprocess.run(
        ["sh", str(script or root / "scripts" / "gates" / "parity.sh"), *args],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=environment,
    )


def mutated_wrapper(root: Path, call: str, replacement: str) -> Path:
    """Return a copy of the installed wrapper with one line replaced."""
    source = (root / "scripts" / "gates" / "parity.sh").read_text(encoding="utf-8")
    assert source.count(call) == 1, f"the wrapper call site moved: {call!r}"
    target = root / "scripts" / "gates" / "parity-mutated.sh"
    target.write_text(source.replace(call, replacement), encoding="utf-8")
    return target


def remove_fixture(root: Path, name: str) -> None:
    """Remove a fixture, and say so if it cannot.

    `ignore_errors=True` is how the coordinator's own harness leaked 2.4 GiB: a
    cleanup nobody hears is the same defect as a test that asserts nothing.
    """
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


@case("a record whose claims hold is green")
def _(root: Path) -> None:
    write_record(root, checked(GOOD_KEPT, GOOD_DROPPED))
    result = run(root, "knowledge")
    check(result, 0)
    assert "ok: knowledge parity holds (2 kept, 1 dropped)" in result.stdout, (
        result.stdout
    )


@case("a kept behaviour whose filter matches no test is red and names the row")
def _(root: Path) -> None:
    write_record(
        root,
        checked(
            [
                "| corpus parsing | `cargo test -p replen-knowledge --locked -- no_such_test` |\n"
            ],
            GOOD_DROPPED,
        ),
    )
    result = run(root, "knowledge")
    check(result, 1)
    assert "kept    corpus parsing" in result.stdout, result.stdout
    assert "matches none of the 2 test(s)" in result.stdout, result.stdout
    assert "1 claim(s) do not hold" in result.stderr, result.stderr


@case("a dropped behaviour naming a missing item is red and names the row")
def _(root: Path) -> None:
    write_record(
        root,
        checked(GOOD_KEPT, ["| embeddings path | `X7.999` |\n"]),
    )
    result = run(root, "knowledge")
    check(result, 1)
    assert "dropped embeddings path" in result.stdout, result.stdout
    assert "X7.999, which is not on the board" in result.stdout, result.stdout


@case("a kept behaviour naming a file that is not in the tree is red")
def _(root: Path) -> None:
    write_record(
        root,
        checked(
            ["| budget envelopes | `crates/replen-knowledge/src/absent.rs` |\n"],
            GOOD_DROPPED,
        ),
    )
    result = run(root, "knowledge")
    check(result, 1)
    assert "is not a file in this tree" in result.stdout, result.stdout


@case("a kept filter with no cargo cannot run")
def _(root: Path) -> None:
    write_record(root, checked(GOOD_KEPT, GOOD_DROPPED))
    (root / "bin" / "cargo").unlink()
    result = run(root, "knowledge", with_cargo=False)
    check(result, 2)
    assert "cargo could not be run" in result.stderr, result.stderr


@case("a missing area cannot run")
def _(root: Path) -> None:
    result = run(root, "knowledge")
    check(result, 2)
    assert "no migration record for knowledge" in result.stderr, result.stderr


@case("an area that is a path cannot run")
def _(root: Path) -> None:
    write_record(root, checked(GOOD_KEPT, GOOD_DROPPED))
    result = run(root, "../knowledge")
    check(result, 2)
    assert "is not an area name" in result.stderr, result.stderr


@case("no area argument cannot run")
def _(root: Path) -> None:
    result = run(root)
    check(result, 2)
    assert "usage: parity.sh <area>" in result.stderr, result.stderr


@case("an unverifiable declaration is green and prints its reason")
def _(root: Path) -> None:
    write_record(root, unverifiable())
    result = run(root, "knowledge")
    check(result, 0)
    assert "knowledge: unverifiable parity (owner X7.9): no behaviour moved" in (
        result.stdout
    ), result.stdout


@case("an unverifiable declaration whose owner is closed is red")
def _(root: Path) -> None:
    write_record(root, unverifiable(owner="X7.8"))
    result = run(root, "knowledge")
    check(result, 1)
    assert "the parity owner X7.8 is closed" in result.stderr, result.stderr


@case("an unverifiable declaration whose owner is not on the board is red")
def _(root: Path) -> None:
    write_record(root, unverifiable(owner="X7.999"))
    result = run(root, "knowledge")
    check(result, 1)
    assert "X7.999 is not on the board" in result.stderr, result.stderr


@case("an unverifiable declaration with no reason is red")
def _(root: Path) -> None:
    write_record(root, unverifiable(reason=""))
    result = run(root, "knowledge")
    check(result, 1)
    assert "carries no `parity-reason`" in result.stderr, result.stderr


@case("unverifiable parity beside a claim table is red")
def _(root: Path) -> None:
    write_record(
        root,
        unverifiable()
        + "\n| Behaviour | Test |\n|---|---|\n"
        + "| corpus parsing | `cargo test -p replen-knowledge --locked -- corpus` |\n",
    )
    result = run(root, "knowledge")
    check(result, 1)
    assert "declares unverifiable parity and also claims 1 kept" in result.stderr, (
        result.stderr
    )


@case("a record with no parity field and no claim table is red")
def _(root: Path) -> None:
    write_record(root, "# Knowledge absorption\n\nNo claims here.\n")
    result = run(root, "knowledge")
    check(result, 1)
    assert "must say so, not pass unread" in result.stderr, result.stderr


@case("checked parity with no claim table is red")
def _(root: Path) -> None:
    write_record(root, "---\narea: knowledge\nparity: checked\n---\n\n# Knowledge\n")
    result = run(root, "knowledge")
    check(result, 1)
    assert "a green over an empty claim set proves nothing" in result.stderr, (
        result.stderr
    )


@case("an area field that disagrees with the file name is red")
def _(root: Path) -> None:
    write_record(
        root,
        checked(GOOD_KEPT, GOOD_DROPPED).replace("area: knowledge", "area: lsp"),
    )
    result = run(root, "knowledge")
    check(result, 1)
    assert "declares area 'lsp'" in result.stderr, result.stderr


@case("a deleted tool row is red and names the missing tool")
def _(root: Path) -> None:
    write_record(
        root,
        checked(GOOD_KEPT, GOOD_DROPPED, tools=without(KNOWLEDGE_TOOLS, "reindex")),
    )
    result = run(root, "knowledge")
    check(result, 1)
    assert "tool reindex is missing from the tool inventory" in result.stderr, (
        result.stderr
    )


@case("a deleted tool row in another area is red, so the sets are per area")
def _(root: Path) -> None:
    write_area(
        root,
        "research",
        checked(
            GOOD_KEPT,
            GOOD_DROPPED,
            tools=without(RESEARCH_TOOLS, "library"),
            area="research",
        ),
    )
    result = run(root, "research")
    check(result, 1)
    assert "tool library is missing from the tool inventory" in result.stderr, (
        result.stderr
    )
    # The knowledge set is not the research one: a shared list would name every
    # tool of every record here.
    assert "reindex" not in output(result), output(result)


@case("a tool row this tree added is green, so the inventory is one-way")
def _(root: Path) -> None:
    write_record(
        root,
        checked(GOOD_KEPT, GOOD_DROPPED, tools=[*KNOWLEDGE_TOOLS, "subject"]),
    )
    result = run(root, "knowledge")
    check(result, 0)
    assert "9 tool(s) accounted for, 8 expected" in result.stdout, result.stdout


@case("an area the gate holds no expected set for is red rather than skipped")
def _(root: Path) -> None:
    write_area(root, "alpha", checked(GOOD_KEPT, GOOD_DROPPED, tools=[], area="alpha"))
    result = run(root, "alpha")
    check(result, 1)
    assert "this gate holds no expected tool set for 'alpha'" in result.stderr, (
        result.stderr
    )


@case("a declared tool count is checked against the inventory")
def _(root: Path) -> None:
    record = checked(GOOD_KEPT, GOOD_DROPPED, tools=["one", "two"], area="alpha")
    write_area(
        root, "alpha", record.replace("parity: checked", "parity: checked\ntools: 3")
    )
    result = run(root, "alpha")
    check(result, 1)
    assert "declares 3 tool(s) and the tool inventory has 2 row(s)" in result.stderr, (
        result.stderr
    )


@case("a declared tool count that matches is green")
def _(root: Path) -> None:
    record = checked(GOOD_KEPT, GOOD_DROPPED, tools=["one", "two"], area="alpha")
    write_area(
        root, "alpha", record.replace("parity: checked", "parity: checked\ntools: 2")
    )
    result = run(root, "alpha")
    check(result, 0)
    assert "2 tool(s) accounted for, 2 expected" in result.stdout, result.stdout


@case("removing the tool check turns the deleted-row fixture green")
def _(root: Path) -> None:
    write_record(
        root,
        checked(GOOD_KEPT, GOOD_DROPPED, tools=without(KNOWLEDGE_TOOLS, "reindex")),
    )
    script = mutated(root, TOOL_CALL, "    tool_problems, rows, held = [], 0, 0\n")
    result = run(root, "knowledge", script=script)
    check(result, 0)
    assert "ok: knowledge parity holds" in result.stdout, result.stdout


@case("removing the kept check turns the no-test fixture green")
def _(root: Path) -> None:
    write_record(
        root,
        checked(
            [
                "| corpus parsing | `cargo test -p replen-knowledge --locked -- no_such_test` |\n"
            ],
            GOOD_DROPPED,
        ),
    )
    script = mutated(root, KEPT_CALL, "    kept_bad = {}\n")
    result = run(root, "knowledge", script=script)
    check(result, 0)
    assert "ok: knowledge parity holds" in result.stdout, result.stdout


@case("removing the dropped check turns the missing-item fixture green")
def _(root: Path) -> None:
    write_record(root, checked(GOOD_KEPT, ["| embeddings path | `X7.999` |\n"]))
    script = mutated(root, DROPPED_CALL, "    dropped_bad = {}\n")
    result = run(root, "knowledge", script=script)
    check(result, 0)
    assert "ok: knowledge parity holds" in result.stdout, result.stdout


# ---------------------------------------------------------------- the wrapper

# A kept claim that cannot hold: the filter matches none of the two tests the
# `cargo` stand-in lists, so `parity.py` answers 1 and the wrapper must carry it.
RED_KEPT = [
    "| corpus parsing | `cargo test -p replen-knowledge --locked -- no_such_test` |\n"
]
# Bytes that are not UTF-8. `parity.py` reads a record as UTF-8, so this is the
# one way to reach its cannot-run branch with a file that does exist: the
# wrapper's glob only ever hands the checker names it found.
UNREADABLE = b"---\narea: broken\nparity: checked\n---\n\xff\xfe\n"


@case("the wrapper is green over records whose claims hold")
def _(root: Path) -> None:
    write_record(root, checked(GOOD_KEPT, GOOD_DROPPED))
    install_wrapper(root)
    result = run_wrapper(root, "all")
    check(result, 0)
    assert "parity: 1 area(s): 1 green, 0 red, 0 could not run" in result.stdout, (
        result.stdout + result.stderr
    )


@case("the wrapper is red over a claim that does not hold")
def _(root: Path) -> None:
    write_record(root, checked(RED_KEPT, GOOD_DROPPED))
    install_wrapper(root)
    result = run_wrapper(root, "all")
    check(result, 1)
    assert "1 red" in result.stdout, result.stdout + result.stderr
    assert "matches none of the 2 test(s)" in result.stdout, result.stdout


@case("the wrapper cannot run over a record it cannot read")
def _(root: Path) -> None:
    (root / "docs" / "migration" / "broken.md").write_bytes(UNREADABLE)
    install_wrapper(root)
    result = run_wrapper(root, "all")
    check(result, 2)
    assert "cannot read" in result.stderr, result.stderr
    assert "1 could not run" in result.stdout, result.stdout


@case("the wrapper cannot run over a directory with no record")
def _(root: Path) -> None:
    install_wrapper(root)
    result = run_wrapper(root, "all")
    check(result, 2)
    assert "no record under docs/migration" in result.stderr, result.stderr


@case("the wrapper skips the directory's README")
def _(root: Path) -> None:
    write_record(root, checked(GOOD_KEPT, GOOD_DROPPED))
    # A README the checker would refuse: no `parity:` field and no claim table is
    # exit 1 there. If the wrapper read it, this fixture would be red.
    (root / "docs" / "migration" / "README.md").write_text(
        "# The migration records\n\nThis directory's index. No claims here.\n",
        encoding="utf-8",
    )
    install_wrapper(root)
    result = run_wrapper(root, "all")
    check(result, 0)
    assert "parity: 1 area(s): 1 green" in result.stdout, result.stdout + result.stderr


@case("the wrapper keeps the worst answer: cannot-run outranks red")
def _(root: Path) -> None:
    write_record(root, checked(RED_KEPT, GOOD_DROPPED))
    (root / "docs" / "migration" / "broken.md").write_bytes(UNREADABLE)
    install_wrapper(root)
    result = run_wrapper(root, "all")
    check(result, 2)
    assert "1 red, 1 could not run" in result.stdout, result.stdout + result.stderr


@case("removing the wrapper's aggregation turns the red fixture green")
def _(root: Path) -> None:
    write_record(root, checked(RED_KEPT, GOOD_DROPPED))
    install_wrapper(root)
    script = mutated_wrapper(root, WRAPPER_EXIT, "exit 0\n")
    result = run_wrapper(root, "all", script=script)
    check(result, 0)
    # The red area still printed its refusal: the aggregation is what was
    # removed, not the check that found the red.
    assert "matches none of the 2 test(s)" in result.stdout, result.stdout


@case("removing the wrapper's aggregation turns the unreadable fixture green")
def _(root: Path) -> None:
    (root / "docs" / "migration" / "broken.md").write_bytes(UNREADABLE)
    install_wrapper(root)
    script = mutated_wrapper(root, WRAPPER_EXIT, "exit 0\n")
    result = run_wrapper(root, "all", script=script)
    check(result, 0)
    assert "1 could not run" in result.stdout, result.stdout


def main() -> int:
    if not PARITY.exists():
        print(f"cannot run: {PARITY} does not exist", file=sys.stderr)
        return 2
    if not WRAPPER.exists():
        print(f"cannot run: {WRAPPER} does not exist", file=sys.stderr)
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
