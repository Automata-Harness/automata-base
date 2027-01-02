#!/usr/bin/env python3
"""The rules of `scripts/gates/tmpdir.py`, each proved by planting the defect.

`tmpdir.py` is the only gate checker with a three-shape classification and an
exemption table, and until this file it had no control at all: every one of its
refusals had been proved by hand in a review verdict, and a verdict is deleted
with the worktree that produced it. A rule nobody has watched refuse is a rule
that may be refusing nothing, so each case here plants one defect in a whole
small tree, runs the real `main()`, and requires exit 1 whose message names the
file and the function of the site it found.

The exemption table is data about the real tree, and the real tree's clean run
is proven by the gate step that runs `tmpdir.py` over it. The fixture therefore
supplies its own table: a control that copied the nine real classified call
sites would rot the moment one of them changed, and would prove nothing the
gate step does not already prove. What is exercised here is the algorithm -
which write shapes are seen, how a mode is resolved, and how an entry and the
code are compared in both directions.

Cases:

1. a clean tree is 0;
2. a launcher in a file nobody classified is red, naming the file and function;
3. the same launcher named in the table is green: the exemption works;
4. a launcher in a different function of a classified file is red;
5. a second launcher inside an already-classified function is red, naming the
   site the entry does not carry;
6. `File::create` + `write_all` + `set_mode(0o755)` + exec is red;
7. `set_mode(CONST)` with `const CONST: u32 = 0o755` is red;
8. `OpenOptions::new().write(true).create(true).truncate(true)` + exec is red;
9. an entry whose function writes nothing executable is red: the rot guard;
10. an entry that names a path its function no longer chmods is red: the other
    direction of the same rot guard;
11. a second write of a path the entry already names is red, because the count
    it carries is part of the entry;
12. a tree with no `crates/` directory is 2, not a clean 0;
13. a second use of the process temporary directory in another crate file is
    red, naming that file: the count rule;
14. a tree with no use at all is red: the count rule's other direction;
15. a use outside the helper is red with the helper-identity message, not the
    join message: exactly one occurrence, in the wrong file;
16. a helper whose body omits `.join(` is red: the join assertion;
17. an unreadable crate file is 2 with the cannot-read message, naming it;
18. the same unreadable file, with the other scanner stubbed clean, is still 2:
    the two unreadable branches are one behaviour guarded twice, and each is
    proven by a case that isolates it, because either alone shadows the other.

Case 18 and its sibling exist because `occurrences()` runs before
`executable_writes()` over the same files: a chmod'd-000 file makes both report
it, and `main()` returns at the first. So the end-to-end case (17) proves the
behaviour but cannot tell which branch answered, and the two isolated cases
each delete one branch's turn. The stub is the sibling scanner, never the
function under test, and `main()` is always the entry point.

The fixture root is `REPLEN_TEST_TMPDIR` when set and `/tmp/opencode` otherwise,
outside every repository, the same rule `deps_test.py` and `skills_test.py`
follow.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed, 2
could not run (the checker is missing, or the fixture root cannot be had).
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import os
import shutil
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable
    from types import ModuleType

HERE = Path(__file__).resolve().parent
CHECKER = HERE / "tmpdir.py"
SCRATCH_NAME = "replen-tmpdir-test"

# The two sites the fixture reuses: one classified file with a classified
# function, and one file nobody classified.
TURN = Path("crates/replen-daemon/src/turn.rs")
NEW = Path("crates/replen-tools/src/new.rs")

# The helper is the one place allowed to construct the process temporary
# directory, and it has to join a subdirectory onto it. Every fixture carries
# it, or the count rule would red before the launcher rule the case is about.
HELPER_FILE = Path("crates/replen-testkit/src/tempdir.rs")
HELPER = """\
use std::path::PathBuf;

pub fn root() -> PathBuf {
    std::env::temp_dir().join("opencode")
}
"""

HEADER = """\
use std::path::Path;
"""


class CannotRunError(Exception):
    """The fixture root or the checker could not be had, which is exit 2."""


def scratch_root() -> Path:
    """Where fixtures live: `REPLEN_TEST_TMPDIR` when set, `/tmp/opencode` otherwise.

    The same rule `deps_test.py` follows. A configured root must already exist:
    the variable names a directory the caller vouched for, and a missing one is
    exit 2 rather than a new tree in a place nobody named. The default is
    created when missing. A root that cannot be created tested nothing, so it
    also says so with exit 2 instead of failing a case or falling back.

    Never the process temporary directory: that honours `TMPDIR`, and a lane
    points `TMPDIR` at its checkout to prove a guard.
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


def load_checker() -> ModuleType:
    """Import the real `tmpdir.py` so `main()` is called, not a copy of it."""
    if not CHECKER.exists():
        raise CannotRunError(f"{CHECKER} does not exist")
    spec = importlib.util.spec_from_file_location("replen_tmpdir_gate", CHECKER)
    if spec is None or spec.loader is None:
        raise CannotRunError(f"{CHECKER} could not be loaded as a module")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def make_fixture() -> Path:
    """Build a fresh tree holding only the helper: the clean case."""
    root = Path(tempfile.mkdtemp(prefix="fixture-", dir=scratch_root()))
    write(root, HELPER_FILE, HELPER)
    return root


def write(root: Path, relative: Path, text: str) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def run(
    module: ModuleType,
    root: Path,
    exempt: dict[tuple[Path, str], object],
    patches: dict[str, object] | None = None,
) -> tuple[int, str, str]:
    """Run the real `main()` over `root`, with the fixture's exemption table.

    `tmpdir.py` reads `crates/` relative to the current directory, exactly as it
    does from the gate, so the fixture is entered rather than passed as an
    argument. The table is a module global; it is replaced for the run and put
    back afterwards so one case cannot see another's.

    `patches` replaces a module attribute for the run, for the two cases where
    one scanner's refusal shadows another's and only the entry point can show
    which one answered. It is a seam, not a substitute: `main()` still runs and
    every other function it calls is the real one.
    """
    previous_cwd = Path.cwd()
    previous_exempt = module.NOT_EXECUTED
    setattr(module, "CRATES", Path("crates"))  # noqa: B010 (a seam)
    setattr(module, "NOT_EXECUTED", exempt)  # noqa: B010
    saved = {name: getattr(module, name) for name in (patches or {})}
    for name, value in (patches or {}).items():
        setattr(module, name, value)
    out, err = io.StringIO(), io.StringIO()
    os.chdir(root)
    try:
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = int(module.main())
    finally:
        os.chdir(previous_cwd)
        setattr(module, "NOT_EXECUTED", previous_exempt)  # noqa: B010
        for name, value in saved.items():
            setattr(module, name, value)
    return code, out.getvalue(), err.getvalue()


def exempt(
    module: ModuleType,
    path: Path,
    function: str,
    sites: tuple[tuple[str, int], ...],
) -> dict[tuple[Path, str], object]:
    """Return a one-entry table naming `path` and `function` with its sites."""
    return {
        (path, function): module.Exempt(
            sites, "the fixture's classified launcher, executed by nothing"
        )
    }


def expect_red(
    module: ModuleType,
    root: Path,
    table: dict[tuple[Path, str], object],
    path: Path,
    function: str,
) -> str:
    """Run and require exit 1 whose message names the file and the function."""
    code, out, err = run(module, root, table)
    text = out + err
    assert code == 1, f"exit {code}, not the violation 1: {text}"
    assert f"{path}:" in text, f"the refusal does not name the file {path}: {text}"
    assert function in text, (
        f"the refusal does not name the function {function}: {text}"
    )
    return text


TESTS: list[tuple[str, Callable[[ModuleType, Path], None]]] = []


def test(
    name: str,
) -> Callable[[Callable[[ModuleType, Path], None]], Callable[[ModuleType, Path], None]]:
    def register(
        function: Callable[[ModuleType, Path], None],
    ) -> Callable[[ModuleType, Path], None]:
        TESTS.append((name, function))
        return function

    return register


@test("a clean tree passes (control)")
def _(module: ModuleType, root: Path) -> None:
    code, out, err = run(module, root, {})
    assert code == 0, f"exit {code}: {out}{err}"
    assert "one use of the process temporary directory" in out, out
    assert "all classified" in out, out


@test("a launcher in an unclassified file is red")
def _(module: ModuleType, root: Path) -> None:
    write(
        root,
        NEW,
        HEADER
        + """
pub fn plant(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::process::Command::new(path).status().unwrap();
}
""",
    )
    text = expect_red(module, root, {}, NEW, "plant")
    assert "belongs in" in text, text


@test("the same launcher named in the table is green")
def _(module: ModuleType, root: Path) -> None:
    """Prove the exemption works: the tree the previous case reds is green here."""
    write(
        root,
        NEW,
        HEADER
        + """
pub fn plant(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::process::Command::new(path).status().unwrap();
}
""",
    )
    table = exempt(module, NEW, "plant", (("path", 1),))
    code, out, err = run(module, root, table)
    assert code == 0, f"the exemption did not hold: exit {code}: {out}{err}"
    assert "all classified" in out, out


@test("a launcher in a different function of a classified file is red")
def _(module: ModuleType, root: Path) -> None:
    write(
        root,
        TURN,
        HEADER
        + """
pub fn write_exec(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn write_second(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
""",
    )
    table = exempt(module, TURN, "write_exec", (("path", 1),))
    expect_red(module, root, table, TURN, "write_second")


@test("a second launcher inside a classified function is red")
def _(module: ModuleType, root: Path) -> None:
    """H8.127's residual hole: the entry names the function but not this path."""
    write(
        root,
        TURN,
        HEADER
        + """
pub fn write_exec(path: &Path, second: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(second, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(second, std::fs::Permissions::from_mode(0o755)).unwrap();
}
""",
    )
    table = exempt(module, TURN, "write_exec", (("path", 1),))
    text = expect_red(module, root, table, TURN, "write_exec")
    assert "does not name it" in text, text
    assert "second" in text, text


@test("File::create plus write_all plus set_mode is red")
def _(module: ModuleType, root: Path) -> None:
    write(
        root,
        NEW,
        HEADER
        + """
pub fn spawn_helper(path: &Path) {
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::process::Command::new(path).status().unwrap();
}
""",
    )
    expect_red(module, root, {}, NEW, "spawn_helper")


@test("a mode held in a const is red")
def _(module: ModuleType, root: Path) -> None:
    write(
        root,
        NEW,
        HEADER
        + """
const LAUNCHER_MODE: u32 = 0o755;

pub fn plant(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(LAUNCHER_MODE)).unwrap();
    std::process::Command::new(path).status().unwrap();
}
""",
    )
    expect_red(module, root, {}, NEW, "plant")


@test("an OpenOptions write chain is red")
def _(module: ModuleType, root: Path) -> None:
    write(
        root,
        NEW,
        HEADER
        + """
pub fn install(path: &Path) {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .unwrap();
    file.write_all(b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::process::Command::new(path).status().unwrap();
}
""",
    )
    expect_red(module, root, {}, NEW, "install")


@test("an entry whose function writes nothing executable is red")
def _(module: ModuleType, root: Path) -> None:
    """Prove the rot guard: a classification that no longer describes the code."""
    write(
        root,
        TURN,
        HEADER
        + """
pub fn write_exec(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
}
""",
    )
    table = exempt(module, TURN, "write_exec", (("path", 1),))
    text = expect_red(module, root, table, TURN, "write_exec")
    assert "nothing there writes and chmods" in text, text


@test("an entry naming a path its function no longer chmods is red")
def _(module: ModuleType, root: Path) -> None:
    """Prove the other direction: the entry carries a site the code does not have."""
    write(
        root,
        TURN,
        HEADER
        + """
pub fn write_exec(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
""",
    )
    table = exempt(module, TURN, "write_exec", (("path", 1), ("gone", 1)))
    text = expect_red(module, root, table, TURN, "write_exec")
    assert "no longer does" in text, text
    assert "gone" in text, text


@test("a second write of a path the entry already names is red")
def _(module: ModuleType, root: Path) -> None:
    """Prove the count branch: same path, two sites, an entry that says one."""
    write(
        root,
        TURN,
        HEADER
        + """
pub fn write_exec(path: &Path) {
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(path, b"#!/bin/sh\\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
""",
    )
    table = exempt(module, TURN, "write_exec", (("path", 1),))
    text = expect_red(module, root, table, TURN, "write_exec")
    assert "at 2 sites" in text, text


# ------------------------------------------------- the temporary-directory rule

# A crate file that is not the helper and constructs the process temporary
# directory: the one occurrence the count rule is about.
LEAK = Path("crates/replen-tools/src/leak.rs")
LEAK_SOURCE = (
    HEADER
    + """
pub fn root() -> std::path::PathBuf {
    std::env::temp_dir()
}
"""
)

# The helper with the subdirectory dropped: the count is right, the rule is not.
NO_JOIN_HELPER = """\
use std::path::PathBuf;

pub fn root() -> PathBuf {
    std::env::temp_dir()
}
"""

# What a clean `occurrences()` returns, for the case that must reach the launcher
# scan: the helper's one line, in the form `main()` unpacks it.
HELPER_OCCURRENCE = (
    [(HELPER_FILE, 3, 'std::env::temp_dir().join("opencode")')],
    [],
)


@test("a second use of the temporary directory is red")
def _(module: ModuleType, root: Path) -> None:
    """Prove the count rule: exactly one, so a second file is a second leak."""
    write(root, LEAK, LEAK_SOURCE)
    code, out, err = run(module, root, {})
    text = out + err
    assert code == 1, f"exit {code}, not the violation 1: {text}"
    assert f"{LEAK}:" in text, f"the refusal does not name the file {LEAK}: {text}"
    assert "expected exactly 1 use" in text, text
    assert "found 2" in text, text


@test("a tree with no use of the temporary directory is red")
def _(module: ModuleType, root: Path) -> None:
    """Prove the count rule's other direction: zero is as wrong as two."""
    (root / HELPER_FILE).unlink()
    code, out, err = run(module, root, {})
    text = out + err
    assert code == 1, f"exit {code}, not the violation 1: {text}"
    assert "found 0" in text, text


@test("a use outside the helper is red with the helper-identity message")
def _(module: ModuleType, root: Path) -> None:
    """One occurrence, in the wrong file: the count passes, the identity does not.

    The helper is removed and the one use is planted elsewhere, so the count is
    exactly one and only the `path != HELPER` branch can answer. The assertion is
    that branch's message and not the join rule's, which also names the file.
    """
    (root / HELPER_FILE).unlink()
    write(root, LEAK, LEAK_SOURCE)
    code, out, err = run(module, root, {})
    text = out + err
    assert code == 1, f"exit {code}, not the violation 1: {text}"
    assert f"{LEAK}:" in text, f"the refusal does not name the file {LEAK}: {text}"
    assert "the one allowed use is in" in text, text
    assert "must join a subdirectory" not in text, text


@test("a helper that does not join a subdirectory is red")
def _(module: ModuleType, root: Path) -> None:
    """Prove the join assertion: the count and the file are right, the body is not."""
    write(root, HELPER_FILE, NO_JOIN_HELPER)
    code, out, err = run(module, root, {})
    text = out + err
    assert code == 1, f"exit {code}, not the violation 1: {text}"
    assert "must join a subdirectory" in text, text


def make_unreadable(path: Path) -> None:
    """Chmod `path` to 000, refusing to pretend on a uid that can still read it.

    A root host reads a 000 file, so the branch the case exists for would never
    run and the case would pass for the wrong reason. That is exit 2, named,
    never a printed pass.
    """
    path.chmod(0o000)
    try:
        path.read_text(encoding="utf-8")
    except OSError:
        return
    path.chmod(0o644)
    raise CannotRunError(
        f"{path} is still readable at mode 000 on this uid: the unreadable-file "
        "branch cannot be planted here, so nothing would prove it"
    )


@test("an unreadable crate file cannot run")
def _(module: ModuleType, root: Path) -> None:
    """End to end: a file nothing can read is not a file nothing was wrong with."""
    write(root, LEAK, HEADER)
    target = root / LEAK
    make_unreadable(target)
    try:
        code, out, err = run(module, root, {})
    finally:
        target.chmod(0o644)
    assert code == 2, f"exit {code}, not the cannot-run 2: {out}{err}"
    assert "cannot read" in err, err
    assert f"{LEAK}:" in err, err


@test("the first scanner's unreadable answer is 2 on its own")
def _(module: ModuleType, root: Path) -> None:
    """Prove the temporary-directory scan, with the launcher scan stubbed clean.

    `occurrences()` runs first, so its unreadable branch normally answers and
    the launcher scan's copy of the same refusal is never reached. Stubbing the
    *sibling* scanner to return nothing is what gives this branch its turn; the
    function under test is the real one.
    """
    write(root, LEAK, HEADER)
    target = root / LEAK
    make_unreadable(target)
    try:
        code, out, err = run(
            module, root, {}, patches={"executable_writes": lambda: ([], [])}
        )
    finally:
        target.chmod(0o644)
    assert code == 2, f"exit {code}, not the cannot-run 2: {out}{err}"
    assert "cannot read" in err, err
    assert f"{LEAK}:" in err, err


@test("the launcher scan's unreadable answer is 2 on its own")
def _(module: ModuleType, root: Path) -> None:
    """Prove the launcher scan, with the temporary-directory scan reporting clean.

    Same shadowing, the other way: `occurrences()` is stubbed to the one clean
    helper line so the run reaches `executable_writes()` and its unreadable
    branch is the only one left to answer. Without this case, deleting that
    branch leaves the suite green because the first scanner catches the file.
    """
    write(root, LEAK, HEADER)
    target = root / LEAK
    make_unreadable(target)
    try:
        code, out, err = run(
            module, root, {}, patches={"occurrences": lambda: HELPER_OCCURRENCE}
        )
    finally:
        target.chmod(0o644)
    assert code == 2, f"exit {code}, not the cannot-run 2: {out}{err}"
    assert "cannot read" in err, err
    assert f"{LEAK}:" in err, err


@test("a tree with no crates directory cannot run")
def _(module: ModuleType, root: Path) -> None:
    shutil.rmtree(root / "crates")
    code, out, err = run(module, root, {})
    assert code == 2, f"exit {code}, not the cannot-run 2: {out}{err}"
    assert "run this from the repository root" in err, err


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


def main(argv: list[str]) -> int:
    only = argv[0] if argv else None
    try:
        module = load_checker()
        scratch_root()
    except CannotRunError as error:
        print(f"cannot run: {error}", file=sys.stderr)
        return 2

    selected = [
        (name, function) for name, function in TESTS if only is None or only in name
    ]
    if not selected:
        print(f"cannot run: no case matches {only!r}", file=sys.stderr)
        return 2

    failures = 0
    for name, function in selected:
        root = make_fixture()
        try:
            function(module, root)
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

    total = len(selected)
    if failures:
        print(f"\n{failures} of {total} failed")
        return 1
    print(f"\n{total} cases pass")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
