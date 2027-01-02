#!/usr/bin/env python3
"""Both directions of `scripts/gates/unsafe.py`, proved on scratch trees.

A census that only ever ran over a clean tree proves that it can print `ok`, not
that it can refuse anything. This test builds a small tree per case - a
`crates/replen-sandbox-exec` manifest with the exemption, a demo crate whose source
the case controls - and runs the real script against it. Nothing is mocked: the
script under test is the one the gate runs.

The cases are the two directions the census has to get right:

- a keyword list in a normal or byte string is clean, because a string is a
  value and not an `unsafe` block;
- a raw string - `r#"..."#` and `br#"..."#` - is clean for the same reason;
- a real `unsafe { ... }` block is a violation, and the refusal names its path
  and line;
- a doc comment that spells `unsafe` is still a violation, because comments
  count;
- a `'"'` character literal or an unmatched quote in a comment does not hide the
  block behind it;
- an exemption declared by the wrong crate, or by two crates, is a violation;
- a missing `crates/` directory, an unreadable source or an unreadable crate
  manifest is a cannot-run (exit 2), never a clean tree.

The fixture root follows the harness's scratch helper: `REPLEN_TEST_TMPDIR` when it
is set (and it must exist), `/tmp/opencode` otherwise, never the checkout and
never the process temporary directory, which honours `TMPDIR`. Each case gets
its own `mkdtemp` under that root, and every fixture is removed; a cleanup that
cannot remove its directory raises instead of being ignored.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed, 2
could not run (the script is missing or the fixture root cannot be acquired).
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
UNSAFE = HERE / "unsafe.py"
SCRATCH_NAME = "replen-unsafe-test"

DENY = '[lints.rust]\nunsafe_code = "deny"\n'
CLEAN = "pub fn open() {}\n"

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

    The same rule `deps_test.py` and `skills_test.py` follow, so one variable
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


def make_fixture() -> Path:
    """Build a tree with one exempt crate, one demo crate and no unsafe anywhere."""
    try:
        root = Path(tempfile.mkdtemp(prefix="fixture-", dir=scratch_root()))
    except OSError as error:
        raise CannotRunError(f"the fixture could not be created: {error}") from error
    sandbox = root / "crates" / "replen-sandbox-exec"
    (sandbox / "src").mkdir(parents=True)
    (sandbox / "Cargo.toml").write_text(DENY, encoding="utf-8")
    (sandbox / "src" / "lib.rs").write_text("pub fn rules() {}\n", encoding="utf-8")
    demo = root / "crates" / "demo"
    (demo / "src").mkdir(parents=True)
    (demo / "Cargo.toml").write_text('[package]\nname = "demo"\n', encoding="utf-8")
    (demo / "src" / "lib.rs").write_text(CLEAN, encoding="utf-8")
    return root


def demo_source(root: Path) -> Path:
    return root / "crates" / "demo" / "src" / "lib.rs"


def write_source(root: Path, text: str) -> None:
    demo_source(root).write_text(text, encoding="utf-8")


def run(root: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(UNSAFE)],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )


def check(result: subprocess.CompletedProcess[str], expected: int) -> None:
    """Assert a result's exit code, with both streams in the failure message."""
    assert result.returncode == expected, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )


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


@case("a normal or byte string naming the keyword is clean")
def _(root: Path) -> None:
    write_source(
        root,
        'const KEYWORDS: [&str; 4] = ["async", "const", "unsafe", "mut"];\n'
        'const QUOTED: &str = "unsafe \\"inside a string\\"";\n'
        'const BYTES: &[u8] = b"unsafe";\n'
        # U+2028 is a line boundary to `str.splitlines` but a normal character
        # to Rust; the census must count lines by `\\n` or a blanked string
        # makes the original and scanned sides disagree.
        'const SEPARATOR: &str = "a\u2028b";\n',
    )
    result = run(root)
    check(result, 0)
    assert "ok: no unsafe outside" in result.stdout, result.stdout


@case("a raw string naming the keyword is clean")
def _(root: Path) -> None:
    write_source(
        root,
        'const RAW: &str = r#"say "unsafe" now"#;\n'
        'const BYTE_RAW: &[u8] = br##"unsafe { }"##;\n',
    )
    result = run(root)
    check(result, 0)
    assert "ok: no unsafe outside" in result.stdout, result.stdout


@case("a real unsafe block reds and names its path and line")
def _(root: Path) -> None:
    write_source(
        root,
        "pub fn danger() {\n"
        "    unsafe {\n"
        "        core::hint::unreachable_unchecked();\n"
        "    }\n"
        "}\n",
    )
    result = run(root)
    check(result, 1)
    assert "crates/demo/src/lib.rs:2:" in result.stdout, result.stdout
    assert "unsafe {" in result.stdout, result.stdout


@case("a doc comment spelling unsafe reds")
def _(root: Path) -> None:
    write_source(
        root,
        "/// Safety: this documents unsafe behavior.\npub fn danger() {}\n",
    )
    result = run(root)
    check(result, 1)
    assert "crates/demo/src/lib.rs:1:" in result.stdout, result.stdout


@case("a quote character does not hide the block after it")
def _(root: Path) -> None:
    write_source(
        root,
        "const QUOTE: char = '\"';\n// a stray \" in prose\nunsafe {}\n",
    )
    result = run(root)
    check(result, 1)
    # The comment's quote must not have opened a string that swallows line 3.
    assert "crates/demo/src/lib.rs:3:" in result.stdout, result.stdout


@case("an exemption in the wrong crate reds")
def _(root: Path) -> None:
    (root / "crates" / "replen-sandbox-exec" / "Cargo.toml").write_text(
        '[lints.rust]\nunsafe_code = "warn"\n', encoding="utf-8"
    )
    other = root / "crates" / "other"
    other.mkdir()
    (other / "Cargo.toml").write_text(DENY, encoding="utf-8")
    result = run(root)
    check(result, 1)
    assert "is not replen-sandbox-exec" in result.stderr, result.stderr


@case("a duplicate exemption reds")
def _(root: Path) -> None:
    other = root / "crates" / "other"
    other.mkdir()
    (other / "Cargo.toml").write_text(DENY, encoding="utf-8")
    result = run(root)
    check(result, 1)
    assert "expected exactly 1" in result.stderr, result.stderr


@case("a missing crates directory cannot run")
def _(root: Path) -> None:
    shutil.rmtree(root / "crates")
    result = run(root)
    check(result, 2)
    assert "no crates/" in result.stderr, result.stderr


@case("an unreadable source cannot run")
def _(root: Path) -> None:
    (root / "crates" / "demo" / "src" / "broken.rs").write_bytes(b"\xff\xfe")
    result = run(root)
    check(result, 2)
    assert "cannot read" in result.stderr, result.stderr


@case("an unreadable crate manifest cannot run")
def _(root: Path) -> None:
    manifest = root / "crates" / "demo" / "Cargo.toml"
    manifest.write_bytes(b"\xff\xfe")
    result = run(root)
    check(result, 2)
    assert "cannot read" in result.stderr, result.stderr
    assert "crates/demo/Cargo.toml" in result.stderr, result.stderr


def main() -> int:
    if not UNSAFE.exists():
        print(f"cannot run: {UNSAFE} does not exist", file=sys.stderr)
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
