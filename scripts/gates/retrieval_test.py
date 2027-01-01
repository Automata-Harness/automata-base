#!/usr/bin/env python3
"""The controls for `scripts/gates/retrieval.sh`: one planted defect, one red.

`retrieval.sh` carries four guards that no test watched: the golden set must be
the set the commit carries (no untracked file, no file an ignore rule swallows,
no uncommitted query line), and no control may be `#[ignore]`d. `exit_codes_test.sh`
stubs the script, so deleting any of those guards reddened nothing. This is the
test of the test: each defect is planted in a whole small tree, the real gate is
run against that tree, and the case requires exit 1 with the planted thing
**named** in the output.

Cases:

1. a clean tree is 0;
2. `test regenerate ... ignored` is 0: the one deliberate skip stays allowed;
3. an untracked corpus file is 1, and the finding names it;
4. a corpus file an ignore rule swallows is 1, and the finding names it;
5. an uncommitted query line is 1, and the finding names it;
6. a bare `#[ignore]` on a control is 1, and the finding names the control;
7. `#[ignore = "reason"]` on a control is 1, and the finding names the control;
8. `grep` missing from `PATH` is 2, naming `grep`: the totals check would
   otherwise report "no totals", a violation it never found;
9. a `grep` that cannot read the log is 2, naming the log: the skipped-control
   guard must not read an unreadable list as an empty one;
10. a totals line carrying the harness's `test <name> ... ` prefix is 0:
    `--nocapture` interleaving puts the totals on the test's own status line;
11. a log with no totals line at all is 1, naming the missing totals: a run
    that printed nothing is a violation, not a quiet pass.

The fixture is a throwaway tree outside the checkout, under `REPLEN_TEST_TMPDIR`
when set and `/tmp/opencode` otherwise, the same rule `skills_test.py` and
`prompts_test.py` follow. It holds byte-identical copies of `lib.sh` and
`retrieval.sh`, a real git repository with one commit, and a `PATH` reduced to a
shim of symlinks plus a `cargo` stand-in.

The `cargo` stand-in is the one place this test departs from "run the real
thing". The gate's step is `cargo test -p replen-knowledge --test golden`, which
would build the workspace for every case and make the exit-code contract depend
on the host's toolchain cache; the guards under test read `git status` and the
step log, so a stand-in that writes a canned log exercises every one of them.
The retrieval measurement itself is proven by the gate's own evidence command,
which a reviewer runs on the merged tree.

The git repository is real, not a `git status` stand-in. The three input cases
are claims about what a commit carries, and a shim that printed a planted line
would prove that the gate reads a string rather than that a file is untracked.
`GIT_CONFIG_GLOBAL` and `GIT_CONFIG_SYSTEM` are pointed at `/dev/null` so the
operator's git configuration cannot decide this fixture's answer.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from functools import cache
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable

REPO = Path(__file__).resolve().parents[2]

CORPUS = "fixtures/golden/corpus"
QUERIES = "fixtures/golden/queries.jsonl"
STORE = f"{CORPUS}/core/src/store.rs"

# The corpus is real source, because the gate copies it and the fixture should
# be a tree the gate could measure. Its content is never scored here: the cargo
# stand-in writes the log.
SOURCE = """pub struct Store;

impl Store {
    pub fn open() -> Self {
        Store
    }
}
"""

QUERY = (
    '{"id":"store-open","category":"task","language":"rust","query":"store open",'
    '"expected":["core:src/store.rs#Store::open"],"min_precision":1.0,'
    '"min_recall":1.0,"note":"The fixture query."}\n'
)

# The rule the ignore case needs, committed with the tree so the clean control
# has it too and proves that a rule with nothing to swallow is not a red.
GITIGNORE = "ignored.rs\n"

# Every tool the gate resolves through `PATH`, except `cargo`, which is the
# stand-in, and `sh`, which starts the gate itself. An omitted tool makes the
# clean control red, which is how the missing-`grep` case is built.
SHIM_TOOLS = ("cat", "dirname", "env", "git", "grep", "mkdir", "sed", "tail", "tr")

TOTAL = (
    "retrieval total recall 1.0000 precision 1.0000 queries 1 expected 1 "
    "found 1 returned 1 floors met 1 xfail 0 below 0"
)


@cache
def host(tool: str) -> str:
    """Return the host's path to `tool`, or this test's own cannot-run (2).

    A tool this test cannot find is 2, not the 127 the next use would exit with:
    the shim is built from these paths, and a missing one is the test unable to
    ask its question rather than a case that went red.
    """
    path = shutil.which(tool)
    if path is None:
        print(
            f"CANNOT RUN  {tool} is not installed: the retrieval controls "
            "cannot build their fixture",
            file=sys.stderr,
        )
        raise SystemExit(2)
    return path


def scratch_root() -> Path:
    """Return the fixture root: `REPLEN_TEST_TMPDIR` when set, `/tmp/opencode` otherwise."""
    base = Path(os.environ.get("REPLEN_TEST_TMPDIR") or "/tmp/opencode")
    base.mkdir(parents=True, exist_ok=True)
    return base


def git(root: Path, *arguments: str) -> None:
    """Run git in the fixture, with the operator's configuration out of the way."""
    environment = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": os.environ.get("HOME", "/nonexistent"),
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_SYSTEM": os.devnull,
    }
    subprocess.run(
        [
            host("git"),
            "-c",
            "user.name=retrieval controls",
            "-c",
            "user.email=retrieval@example.invalid",
            *arguments,
        ],
        cwd=root,
        env=environment,
        check=True,
        capture_output=True,
        text=True,
    )


def make_tree(root: Path) -> None:
    """Write the gate tree, committed: the scripts, the corpus and the query set."""
    gates = root / "scripts/gates"
    gates.mkdir(parents=True)
    for script in ("lib.sh", "retrieval.sh"):
        shutil.copy2(REPO / "scripts/gates" / script, gates / script)
    corpus = root / CORPUS / "core/src"
    corpus.mkdir(parents=True)
    (root / STORE).write_text(SOURCE)
    (root / QUERIES).write_text(QUERY)
    (root / ".gitignore").write_text(GITIGNORE)
    git(root, "init", "-q", "-b", "main")
    git(root, "add", "-A")
    git(root, "commit", "-q", "-m", "fixture")


def log_with(
    *skipped: tuple[str, str],
    prefixed_total: bool = False,
    include_total: bool = True,
) -> str:
    """Return the step log the `cargo` stand-in writes.

    Each entry is a control `cargo test` reports as skipped, with the reason text
    that follows `ignored` - empty for a bare `#[ignore]`, `, <reason>` for the
    form that carries one. The totals line is what the gate greps for, so a
    case that reds must red on its own guard, not on "no totals".

    `prefixed_total` writes the totals the way `--nocapture` interleaving does:
    after the harness's newline-less `test <name> ... ` prefix, which the gate
    must still read. `include_total=False` writes a log with no totals at all,
    the shape the gate must refuse.
    """
    lines = "".join(f"test {name} ... ignored{reason}\n" for name, reason in skipped)
    if not include_total:
        total_line = ""
    elif prefixed_total:
        total_line = f"test {CONTROL} ... {TOTAL}\n"
    else:
        total_line = f"{TOTAL}\n"
    return (
        f"running {len(skipped) + 1} tests\n"
        "test golden_corpus_answers_the_queries ... ok\n"
        f"{lines}\n"
        "test result: ok. 1 passed; 0 failed; "
        f"{len(skipped)} ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
        f"{total_line}"
    )


def build_shim(path: Path, *, cargo_log: str, grep: str) -> None:
    """Build the gate's whole `PATH`: symlinks to the host's tools and the stand-ins.

    `grep` is `host` (a symlink), `missing` (no entry at all, the exit-2 case) or
    `broken` (a wrapper that answers the totals check and refuses the
    skipped-control read, the way a read error does).
    """
    path.mkdir(parents=True)
    for tool in SHIM_TOOLS:
        if tool == "grep" and grep != "host":
            continue
        (path / tool).symlink_to(host(tool))
    if grep == "broken":
        wrapper = path / "grep"
        wrapper.write_text(
            "#!/bin/sh\n"
            "# The skipped-control read cannot answer. `-v` is the invocation the\n"
            "# gate uses to drop `regenerate` from the list; the totals check uses\n"
            "# `-q` and is answered normally, so the case reaches the guard it is\n"
            "# about instead of stopping at the check above it.\n"
            'case " $* " in\n'
            '    *" -v "*) echo "grep: the step log could not be read" >&2; exit 2 ;;\n'
            "esac\n"
            f'exec {host("grep")} "$@"\n'
        )
        wrapper.chmod(0o755)
    cargo = path / "cargo"
    cargo.write_text(
        "#!/bin/sh\n"
        "# The stand-in: the log `cargo test --test golden` would print, verbatim.\n"
        "# A here-document, not a run of `echo` lines: the log is prose and a\n"
        "# line of it is not a command.\n"
        "cat <<'GOLDEN_LOG'\n"
        f"{cargo_log}"
        "GOLDEN_LOG\n"
        "exit 0\n"
    )
    cargo.chmod(0o755)


def run_gate(root: Path, shim: Path) -> tuple[int, str]:
    """Run the fixture's `retrieval.sh` and return its exit code and output."""
    completed = subprocess.run(
        [host("sh"), str(root / "scripts/gates/retrieval.sh")],
        cwd=root,
        env={
            "PATH": str(shim),
            "HOME": os.environ.get("HOME", "/nonexistent"),
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_SYSTEM": os.devnull,
        },
        capture_output=True,
        text=True,
        check=False,
    )
    return completed.returncode, completed.stdout + completed.stderr


def plant_nothing(root: Path) -> None:
    """Plant the clean control: the tree the commit carries, and nothing else."""


def plant_untracked(root: Path) -> None:
    """Plant a corpus file the commit does not carry: measured here, absent at review."""
    (root / CORPUS / "core/src/planted.rs").write_text(SOURCE)


def plant_ignored(root: Path) -> None:
    """Plant a corpus file an ignore rule swallows: the same defect one step away."""
    (root / CORPUS / "core/src/ignored.rs").write_text(SOURCE)


def plant_uncommitted_query(root: Path) -> None:
    """Plant a query line edited and not committed: a question the reviewer never sees."""
    with (root / QUERIES).open("a") as handle:
        handle.write(QUERY.replace("store-open", "store-open-planted"))


@dataclass(frozen=True)
class Case:
    """One planted defect, and what the gate must say about it."""

    name: str
    plant: Callable[[Path], None]
    grep: str
    cargo: str
    exit: int
    needle: str | None


CONTROL = "golden_control_a_wrong_baseline_is_red"

CASES: list[Case] = [
    Case("clean", plant_nothing, "host", log_with(), 0, None),
    Case(
        "regenerate allowed",
        plant_nothing,
        "host",
        log_with(
            ("regenerate", ", rewrites the committed baseline; run it on purpose")
        ),
        0,
        None,
    ),
    Case(
        "untracked corpus file",
        plant_untracked,
        "host",
        log_with(),
        1,
        f"?? {CORPUS}/core/src/planted.rs",
    ),
    Case(
        "ignored corpus file",
        plant_ignored,
        "host",
        log_with(),
        1,
        f"!! {CORPUS}/core/src/ignored.rs",
    ),
    Case(
        "uncommitted query line",
        plant_uncommitted_query,
        "host",
        log_with(),
        1,
        f"M {QUERIES}",
    ),
    Case(
        "bare ignore on a control",
        plant_nothing,
        "host",
        log_with((CONTROL, "")),
        1,
        CONTROL,
    ),
    Case(
        "reasoned ignore on a control",
        plant_nothing,
        "host",
        log_with((CONTROL, ', planted by "a case that wants it green"')),
        1,
        CONTROL,
    ),
    Case(
        "prefixed totals line",
        plant_nothing,
        "host",
        log_with(prefixed_total=True),
        0,
        None,
    ),
    Case(
        "totals absent",
        plant_nothing,
        "host",
        log_with(include_total=False),
        1,
        "the golden test ran but reported no totals",
    ),
    Case(
        "grep missing from PATH",
        plant_nothing,
        "missing",
        log_with(),
        2,
        "grep is not installed",
    ),
    Case(
        "skipped list cannot be read",
        plant_nothing,
        "broken",
        log_with(),
        2,
        "the skipped-control list could not be read",
    ),
]


def main() -> int:
    failures = 0
    for case in CASES:
        with tempfile.TemporaryDirectory(
            prefix="retrieval-gate-", dir=scratch_root()
        ) as scratch:
            root = Path(scratch)
            make_tree(root)
            case.plant(root)
            build_shim(root / "shim", cargo_log=case.cargo, grep=case.grep)
            code, output = run_gate(root, root / "shim")
        carried = case.needle is None or case.needle in output
        if code != case.exit or not carried:
            failures += 1
            print(
                f"FAIL {case.name}: exit {code}, expected {case.exit}; "
                f"named {case.needle!r}: {carried}; output: {output!r}"
            )
        else:
            print(f"  {case.name:<28} exit {code}")

    if failures:
        print(
            f"retrieval_test: {failures} of {len(CASES)} controls did not behave "
            "as written"
        )
        return 1
    print(f"ok: {len(CASES)} controls on scripts/gates/retrieval.sh")
    return 0


if __name__ == "__main__":
    sys.exit(main())
