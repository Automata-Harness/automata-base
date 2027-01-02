#!/usr/bin/env python3
"""Every tracked file names the workspace directory by its one name.

The flip (H8.115e) renamed the tree and H8.115g removed the old-name
fallback, so the workspace directory has one name. A tracked file that still
spells a path under the retired name is a reader of a directory that does not
exist: either a stale script that fails at run time or a document that sends a
reader to the wrong place. This is the census that keeps the old name from
coming back.

What it scans, and what it does not:

- Every file git tracks, from the repository root. An untracked file is not
  judged; a tracked one is, wherever it lives.
- The board, the records and the vault are exempt. An item row, an ADR and a
  vault note name the old tree as history, and history is not a reader.
- The needle is a path, not a bare name. A hostname URL is green because the
  character before the dot is part of the host, and an identifier such as
  `replen_runtime.ai` has no slash to match. The match requires the dot to begin
  at a path boundary: the start of the line, or a character outside the
  hostname set, then the retired name and a slash.
- A binary file - one holding a NUL byte, the test `grep -I` uses - is skipped
  rather than decoded.

Exit codes follow the gate contract:

  0  no tracked file outside the exempt roots names the retired name
  1  a file does; each is reported with its file and line
  2  the check could not run: git is absent, the tree is not a repository, the
     index cannot be read, a tracked file cannot be read, or the index is
     empty (a scan that read nothing has proven nothing)

`--self-test` builds small repositories under `REPLEN_TEST_TMPDIR` (or
`/tmp/opencode`) and drives `check` against them, because a guard nobody has
watched refuse may be refusing nothing.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

EXIT_CLEAN = 0
EXIT_VIOLATION = 1
EXIT_CANNOT_RUN = 2

# The retired name, assembled rather than spelled. This file is tracked, so a
# census that named the path it refuses would red on itself.
OLD = "." + "ai"

# The roots where the retired name is history rather than a reader: the board,
# the decision records and the durable vault. The trailing slash is the
# boundary: a file named like a root is not inside it. The legacy board path and
# its two retired helper scripts are historical checkout state, not live readers.
EXEMPT = (
    ".replen/todo/",
    ".replen/records/",
    ".replen/vault/",
    OLD + "/todo/",
    "bin/board",
    "bin/gate.sh",
)
NEEDLE = re.compile(r"(?<![A-Za-z0-9_.-])" + re.escape(OLD + "/"))


def fail(message: str) -> int:
    """Say the check could not run, and return the gate's cannot-run code."""
    print(f"workspace census: {message}", file=sys.stderr)
    return EXIT_CANNOT_RUN


def git(
    root: Path, *arguments: str, binary: str = "git"
) -> subprocess.CompletedProcess[str] | None:
    """Run one git command in `root`, or None when git is not installed."""
    try:
        return subprocess.run(
            [binary, "-C", str(root), *arguments],
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError:
        # A missing binary is the check's cannot-run, not a repository verdict.
        return None


def repository(root: Path, binary: str) -> tuple[Path, list[str]] | int:
    """Return the repository root and its tracked paths, or the cannot-run."""
    if not root.is_dir():
        return fail(f"{root} is not a directory: run this from a checkout")
    top = git(root, "rev-parse", "--show-toplevel", binary=binary)
    if top is None:
        return fail("git is not installed: the tracked set cannot be listed")
    if top.returncode:
        return fail(
            f"{root} is not a git repository: "
            f"{top.stderr.strip() or 'git rev-parse failed'}"
        )
    tracked_root = Path(top.stdout.strip())
    listed = git(tracked_root, "ls-files", "--cached", "-z", binary=binary)
    if listed is None:
        return fail("git is not installed: the tracked set cannot be listed")
    if listed.returncode:
        return fail(
            f"cannot list the files {tracked_root} tracks: "
            f"{listed.stderr.strip() or 'git ls-files failed'}"
        )
    paths = [entry for entry in listed.stdout.split("\0") if entry]
    if not paths:
        return fail(
            f"{tracked_root} tracks no files: a scan that read nothing has "
            "proven nothing"
        )
    return tracked_root, paths


def file_defects(root: Path, relative: str) -> tuple[list[str], str | None]:
    """Name every line of one tracked file that spells a retired path.

    A binary file is skipped, and a file that cannot be read is returned as a
    refusal rather than judged: a tree this check cannot see is a cannot-run.
    """
    path = root / relative
    try:
        data = path.read_bytes()
    except OSError as error:
        return [], f"cannot read {path}: {error}"
    if b"\0" in data:
        return [], None
    text = data.decode("utf-8", "replace")
    defects = [
        f"{relative}:{number}: names the retired workspace directory "
        f"({OLD}/) as a path: {line.strip()}"
        for number, line in enumerate(text.splitlines(), start=1)
        if NEEDLE.search(line)
    ]
    return defects, None


def check(root: Path, binary: str = "git") -> int:
    """Judge the tracked files under `root`; return the gate's exit code."""
    found = repository(root, binary)
    if isinstance(found, int):
        return found
    top, paths = found
    defects: list[str] = []
    scanned = 0
    for relative in paths:
        if any(relative.startswith(exempt) for exempt in EXEMPT):
            continue
        lines, refusal = file_defects(top, relative)
        if refusal is not None:
            return fail(refusal)
        scanned += 1
        defects.extend(lines)
    if defects:
        for defect in defects:
            print(defect)
        print(
            f"workspace census: {len(defects)} line(s) name the retired "
            f"workspace directory; {scanned} tracked file(s) scanned",
            file=sys.stderr,
        )
        return EXIT_VIOLATION
    print(
        f"workspace census: {scanned} tracked file(s) name no path under "
        f"{OLD}/; {len(EXEMPT)} root(s) exempt"
    )
    return EXIT_CLEAN


# ------------------------------------------------------------------ self-test

# A tracked file that names the retired name as a path. Assembled for the same
# reason `OLD` is: the fixture content is data, but this file is tracked.
PLANT = "the board moved from " + OLD + "/todo to .replen/todo\n"


def scratch_root() -> Path:
    """Return the approved fixture root: `REPLEN_TEST_TMPDIR`, else `/tmp/opencode`."""
    base = Path(
        os.environ.get("REPLEN_TEST_TMPDIR") or Path(tempfile.gettempdir()) / "opencode"
    )
    base.mkdir(parents=True, exist_ok=True)
    return base


def make_repo(base: Path, name: str) -> Path:
    """Create an empty repository for one self-test case."""
    root = base / name
    root.mkdir(parents=True)
    subprocess.run(
        ["git", "-C", str(root), "init", "-q"],
        capture_output=True,
        text=True,
        check=True,
    )
    return root


def track(root: Path, relative: str, content: str) -> None:
    """Write one file and add it to the index, the way a tracked file arrives."""
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    subprocess.run(
        ["git", "-C", str(root), "add", "--", relative],
        capture_output=True,
        text=True,
        check=True,
    )


def capture(root: Path, binary: str = "git") -> tuple[int, str]:
    """Run `check` over one tree and return its exit code and both streams."""
    out = io.StringIO()
    err = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = check(root, binary)
    return code, out.getvalue() + err.getvalue()


def judge(name: str, code: int, expected: int, output: str, carried: str) -> bool:
    """Print one case's result, and say whether it behaved as written."""
    ok = code == expected and carried in output
    print(f"{'ok  ' if ok else 'FAIL'} {name}: exit {code}, expected {expected}")
    if not ok:
        for line in output.strip().splitlines():
            print(f"       {line}")
    return ok


def green_cases(base: Path) -> list[bool]:
    """Cases the census must answer clean."""
    held: list[bool] = []
    clean = make_repo(base, "clean")
    track(clean, "README.md", "# a clean tree\n")
    code, output = capture(clean)
    held.append(judge("clean", code, EXIT_CLEAN, output, "name no path under"))

    # The narrowing: a hostname URL and an identifier are not paths. The
    # hostname is assembled so this source file carries no literal hit.
    host = make_repo(base, "host")
    track(
        host,
        "notes.md",
        "see https://opencode" + "." + "ai/docs/setup and replen_runtime.ai\n",
    )
    code, output = capture(host)
    held.append(judge("hostname", code, EXIT_CLEAN, output, "name no path under"))

    # A binary file is skipped rather than decoded, the `grep -I` rule.
    binary = make_repo(base, "binary")
    blob = binary / "blob.bin"
    blob.write_bytes(b"\0" + PLANT.encode("utf-8"))
    subprocess.run(
        ["git", "-C", str(binary), "add", "--", "blob.bin"],
        capture_output=True,
        text=True,
        check=True,
    )
    code, output = capture(binary)
    held.append(judge("binary", code, EXIT_CLEAN, output, "name no path under"))

    # The three exempt roots name the old tree as history and stay green.
    exempt = make_repo(base, "exempt")
    for relative in (
        ".replen/todo/H8.1.md",
        ".replen/records/adr/0001-example.md",
        ".replen/vault/note.md",
    ):
        track(exempt, relative, PLANT)
    code, output = capture(exempt)
    held.append(judge("exempt", code, EXIT_CLEAN, output, "name no path under"))
    return held


def red_cases(base: Path) -> list[bool]:
    """Cases the census must red, or refuse to judge."""
    held: list[bool] = []
    # The guard: a planted path reds with its file and line, and removing the
    # plant greens it. One fixture proves both directions.
    planted = make_repo(base, "planted")
    track(planted, "notes.md", PLANT)
    code, output = capture(planted)
    held.append(judge("planted", code, EXIT_VIOLATION, output, "notes.md:1:"))
    (planted / "notes.md").write_text("# the board moved\n", encoding="utf-8")
    code, output = capture(planted)
    held.append(judge("plant-removed", code, EXIT_CLEAN, output, "name no path under"))

    # The exemption is a directory prefix, not a string prefix: a file named
    # like a root is outside it.
    near = make_repo(base, "near-exempt")
    track(near, ".replen/todo.md", PLANT)
    code, output = capture(near)
    held.append(
        judge("near-exempt", code, EXIT_VIOLATION, output, ".replen/todo.md:1:")
    )

    # The cannot-run arms: no repository is a question this check cannot
    # answer, an empty index proved nothing, and a missing git is the gate's 2
    # rather than a green.
    no_repo = base / "no-repository"
    no_repo.mkdir()
    code, output = capture(no_repo)
    held.append(
        judge("no-repository", code, EXIT_CANNOT_RUN, output, "not a git repository")
    )

    empty = make_repo(base, "empty-index")
    code, output = capture(empty)
    held.append(judge("empty-index", code, EXIT_CANNOT_RUN, output, "tracks no files"))

    clean = make_repo(base, "git-missing")
    code, output = capture(clean, str(base / "no-such-git"))
    held.append(judge("no-git", code, EXIT_CANNOT_RUN, output, "git is not installed"))
    return held


def self_test() -> int:
    """Drive the checker against fixtures; 0 only if every case holds."""
    base = Path(
        tempfile.mkdtemp(prefix="workspace_census-selftest-", dir=scratch_root())
    )
    status = EXIT_CLEAN
    held: list[bool] = []
    try:
        held.extend(green_cases(base))
        held.extend(red_cases(base))
    except (OSError, subprocess.CalledProcessError) as error:
        return fail(f"the self-test fixture could not be built: {error}")
    finally:
        try:
            shutil.rmtree(base)
        except OSError as error:
            print(
                f"FAIL  self-test fixture not removed: {base}: {error}",
                file=sys.stderr,
            )
            status = EXIT_VIOLATION
    if not all(held):
        return EXIT_VIOLATION
    print(f"workspace census self-test: {len(held)} case(s) hold")
    return status


def main(argv: list[str] | None = None) -> int:
    """Check the tree, or drive the self-test; return the gate's exit code."""
    parser = argparse.ArgumentParser(
        description="No tracked file names the retired workspace directory."
    )
    parser.add_argument(
        "--check", action="store_true", help="check the tree under --root"
    )
    parser.add_argument(
        "--self-test", action="store_true", help="drive this script against fixtures"
    )
    parser.add_argument(
        "--root", type=Path, default=Path.cwd(), help="the checkout to judge"
    )
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if args.check:
        return check(args.root)
    parser.error("choose --check or --self-test")
    return EXIT_CANNOT_RUN


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
