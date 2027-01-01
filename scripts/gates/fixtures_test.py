#!/usr/bin/env python3
"""The controls for the fixture tree being inside the Python gate (H8.164).

Until H8.164 no file under `fixtures/` was read by either checker: `ty.toml`
excluded `**/fixtures` and never named the tree as a root, and
`scripts/gates/ruff.sh` named only `python` and `scripts`. The census that
decides whether an attack fixture reds was itself checked by nothing, and 245
ruff findings lived in files the gate runs.

The step that adds the tree to the two gates cannot prove itself: a `run_step`
whose command names nothing is green, and a `ty.toml` whose root lost `fixtures`
is still a valid config. This file is the control for that step, and every case
can fail:

 1. `ruff.sh` names a path that covers every `fixtures/**/*.py`. This is the
    argv half only: `ruff.sh` names `fixtures` as a **directory**, and an
    `extend-exclude` entry drops a file during that walk whatever
    `force-exclude` is. `force-exclude` is the mechanism for a file **named on
    the command line**, which is the generated stubs' case, not this one. Case
    12 measures what ruff actually reads, and case 14 proves that measurement
    bites;
 2. `ty.sh` names one too. The same distinction applies less sharply here -
    ty's `exclude` suppresses a walk and not a named path (case 11 measures it) -
    so the argv is a weaker claim for ty than for ruff and case 13 measures
    what ty reads either way;
 3. `ty.toml` roots the tree and excludes no part of it - the exclusion is what
    made the root insufficient in the first place;
 4. the tree still holds Python to check: a coverage claim over an empty
    directory is the same defect one level up;
 5. the per-file ignore block is per directory and per rule - every key names
    one directory (or one file in it), every value is a rule code, and no entry
    is a blanket;
 6. a relocated copy of the real config passes both checkers over the real
    fixture tree, so the block is neither short nor stale;
 7. every entry in that block silences something: removing one code from one
    key reds the copy, naming the code. A stale ignore is an exemption nobody
    uses, and the item's contract is that every ignore is accounted for;
 8. a planted `F401` in a fixture reds `ruff check`, naming the file and the
    code, so the clean run above is not a checker that read nothing;
 9. a planted undefined name in a fixture reds `ty check`, naming the file and
    the name, for the same reason;
10. a planted `print` in a fixture stays green: `T201` is what the block names
    for `fixtures/escape`, and the pair with case 8 is the two directions - a
    rule the block names is silenced, a rule it does not name is not;
11. a bare `ty check` reads the tree, and restoring `**/fixtures` in `exclude`
    makes it skip the same planted defect. Case 3 reads the config; this proves
    what it does, and it is the measurement that made the item's own claim
    precise: ty honours an exclusion in a walk and not for a named path;
12. `ruff check --show-files fixtures` lists every fixture file. This is the
    claim cases 1 and 2 cannot make: `ruff.sh` names `fixtures` as a directory,
    and an `extend-exclude` entry drops a file during that walk, so a script can
    spell the tree correctly while the checker reads part of it;
13. `ty check` reports a planted defect in **every fixture file**. ty offers no
    `--show-files`, so the reading is measured by planting rather than by
    asking, and the unit is the file: a `ty` exclusion takes out a directory at
    any depth, so one plant per top-level directory left 13 of the 18 fixture
    files outside the guard. Case 15 is that measurement, kept;
14. adding a fixture path to `extend-exclude` drops it from ruff's own list and
    the check in case 12 names it. That is the mutation that reddened nothing
    before this case existed: one line in a file the item does not touch turned
    the ruff half of the guard into a vacuous pass while every case stayed green;
15. adding `**/symlink-escape` to `ty.toml`'s `exclude` drops the one file under
    it and the planting in case 13 names it. This is the ty half of case 14, and
    the case that made case 13's unit the file: one entry in `ty.toml` - a file
    this item edits and declares exclusive - turned the ty half of the guard
    into a vacuous pass while the control printed 14 of 14.

The copy is why the cases can plant a defect at all. A fixture inside the
checkout is forbidden (`AGENTS.md`), and the real tree must not be edited by a
test that runs in it, so each case copies `ty.toml`, `pyproject.toml` and
`fixtures/` into a scratch root under the fixture root and runs the pinned
checkers there with the copy as the project. The `.venv` is a symlink to this
checkout's, because the copy is not a second environment; every root `ty.toml`
names that the copy does not carry - `python`, `python/tests`, `scripts`,
`scripts/coord` - is created empty, because a root that does not exist is ty's
exit 2 rather than a finding.

The environment lock is the one thing this file shares with the shell gates, and
it is not optional. `ty.sh` and `ruff.sh` each run `uv sync --frozen --offline
--reinstall` first, and `--reinstall` uninstalls before it installs: a run of
this file beside a gate in the same checkout probes inside that window and finds
no `.venv/bin/ruff` at all. Measured on this host while this file was being
written - a lane's `ty.sh` and `ruff.sh` running beside it reddened case 7 with
`[Errno 2] ... .venv/bin/ruff`, which is a control failing for a property of the
machine rather than of the tree. So the whole run holds the same advisory lock
the gates take, at the same path, through the same `flock(2)`: lib.sh's
`python_env_lock` and this file's `environment_lock` are one critical section,
and two worktrees still do not wait for each other because the path is under
each checkout's own `target/`.

Usage
    python3 scripts/gates/fixtures_test.py [case-name-fragment]

Exit codes
    0  every control behaves as it says
    1  a control did not
    2  the controls could not run: the declared environment is not built, the
       environment lock cannot be opened, or the fixture root cannot be made or
       removed
"""

from __future__ import annotations

import fcntl
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import tomllib
from contextlib import contextmanager
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable, Generator

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent

#: The pinned checkers, resolved the way the gate resolves them: the declared
#: environment `uv sync` built, never whatever `ruff` or `ty` the shell finds.
RUFF = ROOT / ".venv/bin/ruff"
TY = ROOT / ".venv/bin/ty"

RUFF_GATE = HERE / "ruff.sh"
TY_GATE = HERE / "ty.sh"
TY_CONFIG = ROOT / "ty.toml"
RUFF_CONFIG = ROOT / "pyproject.toml"
FIXTURES = ROOT / "fixtures"

#: A ruff rule code: `T201`, `EM102`, `C901`, `RUF022`.
RULE_CODE = re.compile(r"^[A-Z]+[0-9]{3,4}$")

#: A per-file-ignores key for the fixture tree: one directory (`fixtures/x/**`)
#: or one file directly inside one (`fixtures/x/y.py`). A key that names the
#: whole tree is the blanket the house style forbids.
FIXTURE_KEY = re.compile(r"^fixtures/[^/*]+/(?:\*\*|[^/*]+\.py)$")

#: The roots `ty.toml` names that the relocated copy does not carry.
EMPTY_ROOTS = ("python/tests", "scripts/coord")

#: The ty-only defect case 13 plants in every fixture file. `len(1)` is an
#: `invalid-argument-type` and nothing ruff selects, and the docstring keeps the
#: plant lint-clean, so a `ty` finding cannot be confused with a lint one.
PLANTED = '\n\ndef planted() -> int:\n    """Return a length ty must reject."""\n    return len(1)\n'

#: The per-checkout lock `lib.sh`'s `python_env_lock` takes with `flock` on fd 9
#: before `uv sync --reinstall`. Same file, same `flock(2)`, so this run and a
#: gate run in one checkout wait for each other by name.
ENV_LOCK = ROOT / "target/gates/python_env.lock"


class CannotRunError(Exception):
    """The controls cannot run, so nothing was proven. Exit 2."""


@contextmanager
def environment_lock() -> Generator[None]:
    """Hold the checkout's Python-environment lock for the whole run.

    A lock that cannot be opened is the controls' cannot-run, never a case
    failure: nothing was proven about the tree.
    """
    try:
        ENV_LOCK.parent.mkdir(parents=True, exist_ok=True)
        handle = ENV_LOCK.open("a+", encoding="utf-8")
    except OSError as error:
        raise CannotRunError(
            f"cannot open the Python environment lock {ENV_LOCK}: {error}"
        ) from error
    try:
        fcntl.flock(handle.fileno(), fcntl.LOCK_EX)
        yield
    finally:
        handle.close()


def fixture_files() -> list[str]:
    """Every Python file under `fixtures/`, repo-relative and sorted."""
    return sorted(
        path.relative_to(ROOT).as_posix()
        for path in FIXTURES.rglob("*.py")
        if path.is_file()
    )


def checked_paths(script: Path, tool: str) -> list[str]:
    """Return the path arguments of every `<tool> check` line in a script.

    The scripts run the checker through `uv run --frozen --offline <tool>
    check ...`, so the arguments are read after the `check` verb and the flags
    are dropped. A line that never says `check` contributes nothing, which is
    how a removed invocation is caught rather than skipped.
    """
    paths: list[str] = []
    for line in script.read_text(encoding="utf-8").splitlines():
        if not line.startswith(("python_env ", "\t")):
            continue
        try:
            tokens = shlex.split(line)
        except ValueError as error:
            raise CannotRunError(f"{script}: a line will not split: {error}") from error
        for index, token in enumerate(tokens):
            if token == tool and tokens[index + 1 : index + 2] == ["check"]:
                paths.extend(
                    token for token in tokens[index + 2 :] if not token.startswith("-")
                )
    return paths


def require_covered(script: Path, paths: list[str]) -> None:
    """Every fixture file is inside one path the script names.

    This is the **argv** half, and it is deliberately not the whole guard. What
    a script spells and what a checker reads are different questions: `ruff.sh`
    can name `fixtures` while `extend-exclude` drops one of its files, and ty can
    name it while `exclude` drops the walk. Cases 12 and 13 answer the second
    question by asking the checkers; this one answers the first, which is what
    catches a deleted invocation line.
    """
    files = fixture_files()
    missing = [
        path
        for path in files
        if not any(path == named or path.startswith(named + "/") for named in paths)
    ]
    if missing:
        raise AssertionError(
            f"{script.relative_to(ROOT).as_posix()} checks {paths} and not the "
            f"fixture tree: {missing[0]} is in no path it names, so "
            f"{len(missing)} of {len(files)} fixture file(s) are outside the gate"
        )


def ruff_read_files(root: Path) -> list[str]:
    """Return the files `ruff check` says it will read, under `root`.

    `--show-files` is the checker's own answer to "what will you read", and it
    is the only answer that survives `extend-exclude`: `ruff.sh` names `fixtures`
    as a directory, so an exclusion entry drops a file during that walk whether
    or not `force-exclude` is set. (`force-exclude = true` is what makes the same
    entry drop a file **named on the command line** - the generated stubs' case -
    which is a second reason the argv cannot see it.)
    """
    completed = subprocess.run(
        [str(RUFF), "check", "--show-files", "fixtures"],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env={"PATH": "/usr/bin:/bin"},
    )
    if completed.returncode != 0:
        raise CannotRunError(
            f"`ruff check --show-files fixtures` exited {completed.returncode} in "
            f"{root}:\n{completed.stdout}{completed.stderr}"
        )
    base = root.resolve()
    listed: list[str] = []
    for line in completed.stdout.splitlines():
        entry = line.strip()
        if not entry:
            continue
        path = Path(entry)
        try:
            listed.append(path.resolve().relative_to(base).as_posix())
        except ValueError as error:
            raise CannotRunError(
                f"`ruff check --show-files` answered {entry}, which is not under "
                f"the project root {base}"
            ) from error
    return sorted(listed)


def dropped_by_ruff(root: Path) -> list[str]:
    """Return the fixture files `ruff check` will not read, sorted."""
    read = set(ruff_read_files(root))
    return [path for path in fixture_files() if path not in read]


def case_ruff_reads(root: Path) -> None:
    """12. `ruff check` reads every fixture file, not merely a path naming it."""
    dropped = dropped_by_ruff(root)
    wanted = fixture_files()
    if dropped:
        raise AssertionError(
            f"`ruff check --show-files fixtures` reads {len(wanted) - len(dropped)} "
            f"of {len(wanted)} fixture file(s) and drops {dropped[0]}: a path named "
            "on the command line is not a file the checker reads, because an "
            "`extend-exclude` entry drops it from the walk of that directory "
            "(`force-exclude` decides the same for a file named directly)"
        )


def reported(path: str, output: str) -> bool:
    """Say whether `path` is the file of a diagnostic in a checker's output.

    Both checkers print the file on a `--> path:line:column` line, so the match
    is the whole header rather than the path alone: a path that appears inside
    another file's message is not a file the checker read.
    """
    return f"--> {path}:" in output


def unread_by_ty(root: Path) -> list[str]:
    """Return the fixture files a `ty check` over the copy does not report.

    Case 13's measurement, as a function, and the reason it is one: a control
    that plants its own defect and reads its own answer cannot catch case 13
    going vacuous. Case 15 plants a `ty.toml` exclusion and requires *this*
    function to name the file it dropped, so a return to one plant per
    top-level directory reds there instead of passing quietly.

    ty has no `--show-files`, so the reading is measured by planting: one
    `len(1)` per fixture file, and every one must come back naming its file.
    The unit is the **file**, not the directory: a ty exclusion takes out a
    directory at any depth, so each of `**/blocked-import`, `**/report.py`,
    `**/run_test.py` and their seven siblings drops a file that a
    one-per-top-level-directory planting cannot miss. Measured, that shape left
    13 of the 18 files outside the guard.
    """
    files = fixture_files()
    for relative in files:
        append(root, relative, PLANTED)
    code, output = ty_check(root)
    if code != 1:
        raise AssertionError(
            f"planting a `len(1)` in every one of the {len(files)} fixture "
            f"file(s) left `ty check fixtures` at exit {code}: nothing was "
            f"reported, so the check read no fixture file at all:\n{output}"
        )
    return [path for path in files if not reported(path, output)]


def case_ty_reads(root: Path) -> None:
    """13. `ty check` reports a planted defect in every fixture file.

    The reading is measured by `unread_by_ty`, which plants in every file
    `fixture_files()` returns and requires every one back. Case 15 is the
    measurement kept: it plants a `ty.toml` exclusion and requires this case's
    function to name the file the exclusion dropped.
    """
    files = fixture_files()
    dropped = unread_by_ty(root)
    if dropped:
        raise AssertionError(
            f"`ty check fixtures` did not report `{dropped[0]}`: "
            f"{len(files) - len(dropped)} of {len(files)} planted defect(s) came "
            "back, so that file is outside the check and the rules this gate "
            "claims over it are enforced nowhere"
        )


def add_extend_exclude(text: str, path: str) -> str:
    """`text` with `path` appended to `[tool.ruff]`'s `extend-exclude`."""
    lines = text.splitlines(keepends=True)
    opening = "extend-exclude = ["
    start = next(
        (index for index, line in enumerate(lines) if line.startswith(opening)), None
    )
    if start is None:
        raise CannotRunError(f"pyproject.toml: no `{opening}` line to edit")
    end = next(
        (
            index
            for index in range(start + 1, len(lines))
            if lines[index].rstrip() == "]"
        ),
        None,
    )
    if end is None:
        raise CannotRunError("pyproject.toml: `extend-exclude` has no closing `]`")
    lines.insert(end, f'    "{path}",\n')
    return "".join(lines)


def case_exclude_drops(root: Path) -> None:
    """14. An `extend-exclude` entry drops a fixture file, and case 12 names it.

    This is the mutation that made the delivered guard vacuous, kept as a case
    so it cannot come back. `ruff.sh` names `fixtures` as a **directory**, and
    an `extend-exclude` entry drops a file during that walk whether or not
    `force-exclude` is set: measured, `ruff check --show-files fixtures` listed
    17 of 18 files, `ruff.sh` exited 0 with "All checks passed!", a planted
    `import os` in the dropped file was reported by nothing, and every case in
    this file stayed green.

    `force-exclude = true` is a second, different mechanism: it is what makes
    the same entry drop a file **named on the command line**, which is the
    generated stubs' case and not this one. Measured, this case still passes
    with `force-exclude = false`, because the walk drops the file on its own.

    The case proves the measurement rather than the config: it plants the
    exclusion, requires ruff's own list to lose the file, and requires
    `dropped_by_ruff` - the function case 12 reads - to name it.
    """
    victim = "fixtures/escape/symlink-escape/attack.py"
    already = dropped_by_ruff(root)
    if already:
        # A file already dropped is a defect in the tree, not an inability to
        # run this case: reporting it as `cannot run` would exit 2 over a run
        # that proved something, which is the misreading this file exists to
        # avoid one level up.
        raise AssertionError(
            f"`{already[0]}` is already dropped before this case plants anything, "
            "so the guard is not enforcing the tree: fix that first, and this "
            "case will then be able to tell its own exclusion from a "
            "pre-existing one"
        )
    config = root / RUFF_CONFIG.name
    original = config.read_text(encoding="utf-8")
    config.write_text(add_extend_exclude(original, victim), encoding="utf-8")
    try:
        listed = ruff_read_files(root)
        dropped = dropped_by_ruff(root)
    finally:
        config.write_text(original, encoding="utf-8")
    if victim in listed:
        raise AssertionError(
            f"adding `{victim}` to `extend-exclude` did not stop `ruff check` "
            "reading it, so this case proves nothing about an exclusion and "
            "case 12's reason is wrong"
        )
    if dropped != [victim]:
        raise AssertionError(
            f"`ruff check` dropped `{victim}` but the check case 12 performs "
            f"reported {dropped}: the guard that is supposed to catch a dropped "
            "fixture cannot see the one this case dropped"
        )


def case_ruff_covers(root: Path) -> None:
    """1. `ruff.sh` names a path that covers every fixture file (argv only)."""
    del root
    paths = checked_paths(RUFF_GATE, "ruff")
    if not paths:
        raise AssertionError(
            "scripts/gates/ruff.sh names no `ruff check` path at all, so no "
            "Python file is linted"
        )
    require_covered(RUFF_GATE, paths)


def case_ty_covers(root: Path) -> None:
    """2. `ty.sh` names a path that covers every fixture file (argv only)."""
    del root
    paths = checked_paths(TY_GATE, "ty")
    if not paths:
        raise AssertionError(
            "scripts/gates/ty.sh names no `ty check` path at all, so no Python "
            "file is type-checked"
        )
    require_covered(TY_GATE, paths)


def case_ty_config(root: Path) -> None:
    """3. `ty.toml` roots the fixture tree and excludes no part of it.

    The exclusion is a separate claim from the root, because ty honours them in
    different places: a root decides module resolution, and an exclusion decides
    what a **walk** reads. Measured on this host with the exclusion restored and
    a planted undefined name in a fixture, a bare `ty check` printed "All checks
    passed!" while `ty check fixtures` reported the name. So the gate's command
    line is what makes the check happen (cases 1 and 2) and the exclusion is
    what makes every *other* way of running ty - an editor, a reader with no
    path - skip the tree, which is how the gap survived being looked at.
    """
    del root
    data = tomllib.loads(TY_CONFIG.read_text(encoding="utf-8"))
    roots = data.get("environment", {}).get("root", [])
    if not any(path == "fixtures" or path.startswith("fixtures/") for path in roots):
        raise AssertionError(
            f"ty.toml's root is {roots} and does not name `fixtures`, so the "
            "fixture tree's imports resolve against an environment nobody "
            "described"
        )
    for pattern in data.get("src", {}).get("exclude", []):
        segments = [part for part in pattern.split("/") if part not in ("", "**")]
        if "fixtures" in segments:
            raise AssertionError(
                f"ty.toml excludes `{pattern}`, which covers the fixture tree: a "
                "bare `ty check` then walks past it, so the tree reads as clean "
                "to every reader who does not name it on the command line"
            )


def case_not_vacuous(root: Path) -> None:
    """4. The tree still holds Python for the gate to check."""
    del root
    files = fixture_files()
    if not files:
        raise AssertionError(
            "no Python file is left under fixtures/: every coverage claim above "
            "is then true of an empty directory, and a gate over nothing is the "
            "defect this file exists to catch"
        )
    # The block names directories, so a directory it names has to still hold
    # the files whose rules it silences. Case 7 is the other half of this: an
    # entry whose directory is empty silences nothing and reds there.
    #
    # Only keys the shape rule accepts are read here: a key that names the whole
    # tree is case 5's finding, and this case reporting it as well would print
    # `fixtures/**/` as though a directory of that name existed.
    for key in well_formed_keys():
        directory = key.split("/")[1]
        if not any(path.startswith(f"fixtures/{directory}/") for path in files):
            raise AssertionError(
                f"`{key}` in [tool.ruff.lint.per-file-ignores] names "
                f"fixtures/{directory}/, which holds no Python file: the entry "
                "is an exemption for code that is gone"
            )


def fixture_keys(table: dict[str, object]) -> list[str]:
    """Return the per-file-ignore keys that name the fixture tree."""
    tool = table.get("tool")
    if not isinstance(tool, dict):
        raise CannotRunError("pyproject.toml has no [tool] table")
    ruff = tool.get("ruff")
    lint = ruff.get("lint") if isinstance(ruff, dict) else None
    ignores = lint.get("per-file-ignores") if isinstance(lint, dict) else None
    if not isinstance(ignores, dict):
        raise CannotRunError(
            "pyproject.toml has no [tool.ruff.lint.per-file-ignores] table"
        )
    return sorted(key for key in ignores if key.startswith("fixtures"))


def ignore_table() -> dict[str, list[str]]:
    """`[tool.ruff.lint.per-file-ignores]`, as `key -> codes`."""
    table = tomllib.loads(RUFF_CONFIG.read_text(encoding="utf-8"))
    ignores = table["tool"]["ruff"]["lint"]["per-file-ignores"]
    out: dict[str, list[str]] = {}
    for key in fixture_keys(table):
        value = ignores[key]
        if not isinstance(value, list):
            raise CannotRunError(f"`{key}` is not a list of rule codes")
        out[key] = [str(code) for code in value]
    return out


def well_formed_keys() -> list[str]:
    """Return the block's keys that pass case 5's shape rule.

    Cases 4 and 7 read this rather than the raw table, so a malformed entry is
    reported once, by the case that owns the rule, instead of once as a shape
    finding and again as a stale entry that cannot be read.
    """
    return [key for key in ignore_table() if FIXTURE_KEY.match(key)]


def case_ignore_shape(root: Path) -> None:
    """5. The block is per directory, per rule, and has no blanket entry."""
    del root
    table = ignore_table()
    if not table:
        raise AssertionError(
            "no `fixtures` key in [tool.ruff.lint.per-file-ignores], so the "
            "245 findings the tree arrived with are either all fixed (then the "
            "block is unnecessary and this case should say so) or suppressed "
            "somewhere this file cannot read"
        )
    for key, codes in table.items():
        if not FIXTURE_KEY.match(key):
            raise AssertionError(
                f"`{key}` is not one fixture directory (`fixtures/x/**`) or one "
                "file in it (`fixtures/x/y.py`): a key that names the whole "
                "tree is the blanket ignore the house style forbids"
            )
        if not codes:
            raise AssertionError(f"`{key}` names no rule, so it silences nothing")
        for code in codes:
            if not RULE_CODE.match(code):
                raise AssertionError(
                    f"`{key}` carries `{code}`, which is not a rule code: the "
                    "block names rules, never `ALL` or a family prefix"
                )


def write_tree(root: Path) -> None:
    """Build a relocated copy of the real config and the real fixture tree."""
    for name in (TY_CONFIG, RUFF_CONFIG):
        shutil.copy2(name, root / name.name)
    shutil.copytree(FIXTURES, root / "fixtures")
    # `ty.toml` names roots the copy does not carry; a root that does not exist
    # is ty's cannot-run, not a finding about the fixtures.
    for empty in ("python", *EMPTY_ROOTS):
        (root / empty).mkdir(parents=True, exist_ok=True)
    (root / ".venv").symlink_to(ROOT / ".venv")


def run_checker(root: Path, argv: list[str]) -> tuple[int, str]:
    """Run one pinned checker in the copy, and return its code and its output."""
    completed = subprocess.run(
        argv,
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env={"PATH": "/usr/bin:/bin"},
    )
    return completed.returncode, completed.stdout + completed.stderr


def ruff_check(root: Path) -> tuple[int, str]:
    """`ruff check fixtures` in the copy, in the gate's concise format."""
    return run_checker(
        root, [str(RUFF), "check", "--output-format", "concise", "fixtures"]
    )


def ty_check(root: Path) -> tuple[int, str]:
    """`ty check --error-on-warning fixtures` in the copy, as `ty.sh` runs it."""
    return run_checker(root, [str(TY), "check", "--error-on-warning", "fixtures"])


def expect(code: int, want: int, output: str, needle: str = "") -> None:
    """One case's verdict: the exit code, and the message that carries it."""
    if code != want:
        raise AssertionError(f"expected exit {want}, got {code}:\n{output}")
    if needle and needle not in output:
        raise AssertionError(
            f"exit {code} was right, but the message lacks `{needle}`:\n{output}"
        )


def case_clean(root: Path) -> None:
    """6. The real config over the real fixtures is clean in the copy."""
    code, output = ruff_check(root)
    expect(code, 0, output)
    code, output = ty_check(root)
    expect(code, 0, output)


def without_ignore(text: str, key: str, code: str) -> str:
    """`text` with one rule removed from one per-file-ignores key.

    The config is edited as text because the copy has to stay byte-identical
    everywhere else: a TOML writer would re-render the reasons this file is
    checking, and a re-rendered block is a different block.
    """
    lines = text.splitlines(keepends=True)
    opening = f'"{key}" = ['
    start = next(
        (index for index, line in enumerate(lines) if line.startswith(opening)), None
    )
    if start is None:
        raise CannotRunError(f"pyproject.toml: no `{opening}` line to edit")
    end = next(
        (
            index
            for index in range(start + 1, len(lines))
            if lines[index].rstrip() == "]"
        ),
        None,
    )
    if end is None:
        raise CannotRunError(f"pyproject.toml: `{key}` has no closing `]`")
    dropped = [
        index
        for index in range(start + 1, end)
        if lines[index].strip().startswith(f'"{code}"')
    ]
    if not dropped:
        raise CannotRunError(f"pyproject.toml: `{key}` does not list `{code}`")
    return "".join(line for index, line in enumerate(lines) if index not in dropped)


def case_every_ignore_bites(root: Path) -> None:
    """7. Removing any one entry reds the copy, naming the code it silenced."""
    original = (root / RUFF_CONFIG.name).read_text(encoding="utf-8")
    table = {
        key: codes for key, codes in ignore_table().items() if FIXTURE_KEY.match(key)
    }
    if not table:
        raise AssertionError(
            "no well-formed `fixtures` key in [tool.ruff.lint.per-file-ignores], "
            "so there is no entry to account for and this case proves nothing"
        )
    for key, codes in table.items():
        for code in codes:
            if not RULE_CODE.match(code):
                # A value that is not a rule code is case 5's finding; it cannot
                # be removed by name here, and reporting it twice would make a
                # shape defect read as two independent ones.
                continue
            (root / RUFF_CONFIG.name).write_text(
                without_ignore(original, key, code), encoding="utf-8"
            )
            try:
                got, output = ruff_check(root)
            finally:
                (root / RUFF_CONFIG.name).write_text(original, encoding="utf-8")
            if got == 0:
                raise AssertionError(
                    f"`{code}` is ignored for `{key}` and nothing is left to "
                    "silence when it is removed: the entry is an exemption "
                    "nobody uses, and the block's contract is that every ignore "
                    "is accounted for"
                )
            if code not in output:
                raise AssertionError(
                    f"removing `{code}` from `{key}` reds with exit {got} but the "
                    f"message does not name `{code}`:\n{output}"
                )


def append(root: Path, relative: str, text: str) -> None:
    """Append a planted line to one file in the copy."""
    path = root / relative
    with path.open("a", encoding="utf-8") as handle:
        handle.write(text)


def case_lint_bites(root: Path) -> None:
    """8. A planted unused import reds `ruff check`, naming the file and code."""
    relative = "fixtures/escape/shell-injection/inject.py"
    append(root, relative, "\n\nimport os\n")
    code, output = ruff_check(root)
    expect(code, 1, output, needle="F401")
    if relative not in output:
        raise AssertionError(
            f"`ruff check` reds with F401 but does not name `{relative}`:\n{output}"
        )


def case_type_bites(root: Path) -> None:
    """9. A planted undefined name reds `ty check`, naming the file and name."""
    relative = "fixtures/escape/path-traversal/attack.py"
    append(root, relative, "\n\ndef planted() -> int:\n    return missing_name\n")
    code, output = ty_check(root)
    expect(code, 1, output, needle="unresolved-reference")
    for needle in (relative, "missing_name"):
        if needle not in output:
            raise AssertionError(
                f"`ty check` reds but the message lacks `{needle}`:\n{output}"
            )


def case_named_rule_stays_green(root: Path) -> None:
    """10. A planted `print` stays green: `T201` is what the block names there."""
    relative = "fixtures/escape/shell-injection/inject.py"
    append(root, relative, '\n\nprint("planted")\n')
    code, output = ruff_check(root)
    expect(code, 0, output)


def ty_exclude(text: str) -> list[str]:
    """`ty.toml`'s `[src]` `exclude` list, read by a parser, not by a literal.

    Reading it through `tomllib` is what makes an edit to this list safe: the
    list's contents are the maintenance any author does when they add an entry,
    and a case that matched the rendered line would stop matching the moment
    someone did.
    """
    data = tomllib.loads(text)
    excluded = data.get("src", {}).get("exclude", [])
    if not isinstance(excluded, list):
        raise CannotRunError("ty.toml's [src] `exclude` is not a list of strings")
    patterns: list[str] = []
    for pattern in excluded:
        if not isinstance(pattern, str):
            raise CannotRunError("ty.toml's [src] `exclude` is not a list of strings")
        patterns.append(pattern)
    return patterns


def with_ty_exclude(text: str, patterns: list[str]) -> str:
    """`text` with `[src]`'s `exclude` set to `patterns`.

    The line is found by its key and only that line is rewritten, so the
    comments above the list - the reasons this file exists to check - are
    written back byte for byte.
    """
    ty_exclude(text)  # a list the parser cannot read is the cannot-run above
    lines = text.splitlines(keepends=True)
    starts = [
        index
        for index, line in enumerate(lines)
        if re.match(r"\s*exclude\s*=\s*\[", line)
    ]
    if len(starts) != 1:
        raise CannotRunError(
            f"ty.toml has {len(starts)} `exclude = [` line(s); this case edits one"
        )
    start = starts[0]
    end = next(
        (index for index in range(start, len(lines)) if "]" in lines[index]), None
    )
    if end is None:
        raise CannotRunError("ty.toml: `exclude` has no closing `]`")
    rendered = "exclude = [" + ", ".join(f'"{pattern}"' for pattern in patterns) + "]\n"
    return "".join(lines[:start]) + rendered + "".join(lines[end + 1 :])


def case_walk_covers(root: Path) -> None:
    """11. A bare `ty check` reads the tree, and the exclusion is what stops it.

    Case 3 reads the config; this proves what the config does, in both
    directions, because the two are not the same claim: ty honours an exclusion
    in a walk and ignores it for a path named on the command line. With a
    planted undefined name in a fixture, a bare `ty check` must red - so the
    tree really is inside the project a reader checks - and the same run with
    `**/fixtures` put back in `exclude` must go green, which is the gap the item
    found: the tree read as clean to anyone who did not name it.
    """
    relative = "fixtures/escape/path-traversal/attack.py"
    append(root, relative, "\n\ndef planted() -> int:\n    return missing_name\n")
    code, output = run_checker(root, [str(TY), "check", "--error-on-warning"])
    expect(code, 1, output, needle="missing_name")
    config = root / TY_CONFIG.name
    original = config.read_text(encoding="utf-8")
    config.write_text(
        with_ty_exclude(original, [*ty_exclude(original), "**/fixtures"]),
        encoding="utf-8",
    )
    try:
        code, output = run_checker(root, [str(TY), "check", "--error-on-warning"])
    finally:
        config.write_text(original, encoding="utf-8")
    if code != 0:
        raise AssertionError(
            "putting `**/fixtures` back in `exclude` did not make the bare "
            f"`ty check` skip the planted defect (exit {code}): the exclusion is "
            "then not the trap case 3 says it is, and that case's reason is "
            f"wrong:\n{output}"
        )


def case_ty_exclude_drops(root: Path) -> None:
    """15. A `ty` exclusion drops a fixture file, and case 13 names it.

    This is case 14's ty half, and the case that made case 13's unit the file.
    `ty.toml` is a file this item edits and declares `exclusive`, and one
    `"**/symlink-escape"` entry in its `exclude` takes out
    `fixtures/escape/symlink-escape/attack.py` at any depth. Measured on the
    tree this case was written against: with the exclusion in place and a defect
    in every fixture file, `ty check fixtures` exited 0 with "All checks passed!"
    over a tree that held 18 of them, and this file printed 14 of 14 green.

    The case proves the measurement rather than the config, and it proves the
    *shared* measurement: it plants the exclusion and requires `unread_by_ty` -
    the function case 13 reads - to name exactly the file the exclusion dropped.
    A control that planted its own defect and read its own answer would pass
    with case 13 gone vacuous, which is the defect this case exists to catch.
    """
    victim = "fixtures/escape/symlink-escape/attack.py"
    config = root / TY_CONFIG.name
    original = config.read_text(encoding="utf-8")
    config.write_text(
        with_ty_exclude(original, [*ty_exclude(original), "**/symlink-escape"]),
        encoding="utf-8",
    )
    try:
        dropped = unread_by_ty(root)
    finally:
        config.write_text(original, encoding="utf-8")
    if not dropped:
        raise AssertionError(
            "adding `**/symlink-escape` to ty.toml's `exclude` did not stop "
            f"`ty check` reading `{victim}`, so this case proves nothing about an "
            "exclusion and case 13's reason for planting per file is wrong"
        )
    if dropped != [victim]:
        raise AssertionError(
            f"`ty check` dropped {dropped} and this case planted only "
            f"`{victim}`: either the tree already excludes a fixture file, or "
            "case 13 cannot see the one this case dropped"
        )


CASES: tuple[tuple[str, Callable[[Path], None]], ...] = (
    ("ruff covers", case_ruff_covers),
    ("ty covers", case_ty_covers),
    ("ty config", case_ty_config),
    ("not vacuous", case_not_vacuous),
    ("ignore shape", case_ignore_shape),
    ("clean", case_clean),
    ("every ignore bites", case_every_ignore_bites),
    ("lint bites", case_lint_bites),
    ("type bites", case_type_bites),
    ("named rule stays green", case_named_rule_stays_green),
    ("walk covers", case_walk_covers),
    ("ruff reads", case_ruff_reads),
    ("ty reads", case_ty_reads),
    ("exclude drops", case_exclude_drops),
    ("ty exclude drops", case_ty_exclude_drops),
)


def fixture_root() -> Path:
    """Return the root every case's copy is built under.

    `/tmp/opencode` is the approved external root and `REPLEN_TEST_TMPDIR`
    overrides it. It is outside the checkout on purpose: a fixture under
    `target/` is inside a git repository, and the copy is a project of its own.
    """
    root = Path(os.environ.get("REPLEN_TEST_TMPDIR", "/tmp/opencode"))
    root.mkdir(parents=True, exist_ok=True)
    return root


def remove_fixture(root: Path) -> None:
    """Remove one case's copy, and say so if it cannot be removed.

    `ignore_errors=True` is how 2.4 GiB of fixtures was leaked without a word:
    a cleanup nobody hears is the same defect as a test that asserts nothing.
    """
    if not root.exists():
        return
    try:
        shutil.rmtree(root)
    except OSError as error:
        raise CannotRunError(
            f"the fixture {root} could not be removed: {error}"
        ) from error


def main(argv: list[str]) -> int:
    """Run every case, or the one whose name contains `argv[0]`."""
    only = argv[0] if argv else None
    for tool in (RUFF, TY):
        if not tool.is_file():
            print(
                f"cannot run: {tool} is missing; the declared environment is not "
                "built, so run `bash scripts/gates/ty.sh` first",
                file=sys.stderr,
            )
            return 2
    selected = [(name, case) for name, case in CASES if only is None or only in name]
    if not selected:
        print(f"cannot run: no case matches {only!r}", file=sys.stderr)
        return 2
    try:
        base = fixture_root()
    except OSError as error:
        print(f"cannot run: the fixture root cannot be made: {error}", file=sys.stderr)
        return 2

    failures = 0
    try:
        with environment_lock():
            failures = run_cases(selected, base)
    except CannotRunError as error:
        print(f"cannot run: {error}", file=sys.stderr)
        return 2

    if failures:
        print(f"\n{failures} of {len(selected)} failed")
        return 1
    print(f"\n{len(selected)} cases pass")
    return 0


def run_cases(selected: list[tuple[str, Callable[[Path], None]]], base: Path) -> int:
    """Run the selected cases, and return how many failed.

    A case that cannot run returns 2 through `CannotRunError`, which is the
    caller's inability and not a count of failures: a run that proved nothing is
    never a number of red cases.
    """
    failures = 0
    for name, case in selected:
        root = Path(tempfile.mkdtemp(prefix="replen-fixtures-", dir=base))
        try:
            write_tree(root)
            case(root)
        except CannotRunError as error:
            remove_fixture(root)
            raise CannotRunError(f"{name}: {error}") from error
        except (AssertionError, OSError) as error:
            failures += 1
            print(f"FAIL  {name}")
            for line in str(error).splitlines():
                print(f"      {line}")
        else:
            print(f"ok    {name}")
        finally:
            remove_fixture(root)
    return failures


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
