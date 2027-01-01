#!/usr/bin/env python3
"""The controls for `scripts/gates/skills.py`, run as a step of the gate.

A gate whose refusals nobody has watched fire is a gate that might be refusing
nothing. That is the defect this repository keeps producing in its tests - a
test named for a guard whose body never builds the guarded case - and the
answer is the same here: trip each refusal on purpose and require it.

Every case builds a whole small tree under the fixture root - `REPLEN_TEST_TMPDIR`
when set, `/tmp/opencode` by default - a `.replen/todo` with one item, a `.replen/skills`
with the skill that item names, and a copy of the exception list - and runs the
real `skills.py` against it with that tree as the working directory. Nothing is
mocked: the script under test is the one the gate runs, and the only thing the
case controls is the tree it reads.

Why a tree rather than a fixture inside the checkout: the gate reads `.replen/`, so
a fixture would have to live in the repository's own `.replen/`, and a fixture
inside `.replen/todo` would be an item the board has to validate. The fixture root
is outside every repository, and `REPLEN_TEST_TMPDIR` is the same override
`replen_testkit::tempdir` honours.

Cases, and each one can fail:

1. a clean tree is 0;
2. a name with no declaration is 1 and the message names the item;
3. the same name, retired with a written reason, is 0;
4. a retirement whose reason is a shrug is 1;
5. a retirement whose name is installed is 1 - the contradiction in the other
   direction;
6. a skill directory with no `SKILL.toml` is 1;
7. a block list after a blank line is read, so both names are still checked;
8. an item with no `skills:` field is 1, because the field is what the gate
   exists to hold;
9. a tree where no item names any skill is 2, not 0: a checker that read the
   wrong place must not report a clean tree;
10. a missing exception list is 2, because nothing was proven about it;
11. a retirement reason that is a list is 1: `str()` used to turn it into a
    sentence long enough to pass;
12. a retirement whose reason names no path or test is 1;
13. a retirement whose reason names a path that does not exist is 1;
14. a retirement whose reason names an existing test is 0;
15. a `skills:` value that is a scalar is 1: the loader iterates it into
    characters, so this gate must not read it as one name;
16. a retirement whose reason names `README.md` is 0: an existing file, not a
    path-shaped string;
17. a retirement whose reason names a directory is 1: `docs` exists, but a
    directory is not guidance a reader can open;
18. a retirement whose reason names `/etc/passwd` is 1: a host path exists on
    the machine and proves nothing about this tree;
19. a retirement whose reason escapes through `..` is 1, even though the path
    it resolves to is a file in the tree;
20. a retirement whose reason names a Python test is 0: `python/tests` keeps
    tests too, and the scanner has to read them;
21. a retirement whose reason names build output under `target/` is 1: the
    file exists, but it is disposable and not a repository file;
22. a retirement whose reason names a repo-local symlink out of the tree is 1:
    `is_file()` follows it, so the root has to be resolved first;
23. a retirement whose reason names a derived store is 1: `.replen/index` is
    gitignored and disposable, so it is not a repository file;
24. a retirement whose reason names a log file is 1: `build.log` exists on
    disk and is not tracked;
25. a tree with no git on PATH is 2, the message names git, and no reason is
    reported as "not a file in the repository": an answer the gate could not
    get is not an answer it may refuse;
26. a tree whose git exists on PATH and cannot be executed is 2, and the
    message says git could not be started with its errno, not that git is not
    installed: a permission error wearing the missing-tool label is the same
    defect facing the other way;
27. a tree whose GIT_DIR is not a repository is 2, and the message carries
    git's own exit 128 and stderr: a git that started and refused is an
    inability too, and reporting it as "not a file in the repository" would
    invent a violation from a refusal to answer.

Usage
    python3 scripts/gates/skills_test.py [-v]

Exit codes
    0  every control behaves as it says
    1  a control did not
    2  the controls could not run
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING, TypedDict

if TYPE_CHECKING:
    from collections.abc import Callable

HERE = Path(__file__).resolve().parent
GATE = HERE / "skills.py"

VERBOSE = "-v" in sys.argv[1:]

# A declaration the parser would accept, cut down to what this check reads: it
# looks for the file's existence, and the parse is `replen skills validate`'s job.
SKILL = """[skill]
name = "{name}"
version = "0.1.0"
description = "A skill that exists, for the gate's own controls."
category = "testing"
visibility = "internal"
activation = "auto"
triggers = ["the control"]
instructions = \"\"\"
Present so that a name has a declaration behind it.
\"\"\"
"""

ITEM = """---
id: {id}
title: A control item
milestone: M0
size: S
effort: low
state: open
deps: []
scope: ["scripts/gates/**"]
exclusive: []
{skills}
evidence:
  - cmd: python3 scripts/gates/skills.py
---

# {id} - a control item

Nothing here is read by the gate but the front matter.
"""


def fixture_git(root: Path, *arguments: str) -> None:
    """Run one git command in a fixture, ignoring the operator's excludes."""
    subprocess.run(
        ["git", "-c", "core.excludesFile=/dev/null", *arguments],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    )


def build(
    root: Path,
    *,
    skills: str = "skills: [known-skill]",
    installed: tuple[str, ...] = ("known-skill",),
    allow: str | None = "[retired]\n",
    half: tuple[str, ...] = (),
    item: bool = True,
    extra_items: tuple[str, ...] = (),
    files: tuple[tuple[str, str], ...] = (),
    untracked: tuple[tuple[str, str], ...] = (),
    links: tuple[tuple[str, str], ...] = (),
) -> None:
    """Write one small tree the gate can be run against."""
    todo = root / ".replen" / "todo"
    todo.mkdir(parents=True)
    if item:
        (todo / "T.1.md").write_text(
            ITEM.format(id="T.1", skills=skills), encoding="utf-8"
        )
    for number, extra_skills in enumerate(extra_items, start=2):
        (todo / f"T.{number}.md").write_text(
            ITEM.format(id=f"T.{number}", skills=extra_skills), encoding="utf-8"
        )
    (todo / "INDEX.md").write_text("# not an item\n", encoding="utf-8")

    catalog = root / ".replen" / "skills"
    catalog.mkdir()
    for name in installed:
        directory = catalog / name
        directory.mkdir()
        (directory / "SKILL.toml").write_text(SKILL.format(name=name), encoding="utf-8")
    for name in half:
        (catalog / name).mkdir()

    for relative, content in files:
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    if allow is not None:
        gates = root / "scripts" / "gates"
        gates.mkdir(parents=True, exist_ok=True)
        (gates / "skills-allow.toml").write_text(allow, encoding="utf-8")

    # The gate asks git what the repository keeps, so the fixture is one. The
    # command-line config keeps a developer's global excludes from removing a
    # positive control. The negative artifacts below are written after the add
    # so they stay untracked, which is the property those controls exercise.
    fixture_git(root, "init", "-q")
    fixture_git(root, "add", "-A")

    for relative, content in untracked:
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    for relative, target in links:
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(target)


def run_with_env(root: Path, **environment: str) -> tuple[int, str]:
    """Run the real gate against `root`, with these variables replaced.

    The interpreter is `sys.executable`, which is absolute, so the gate still
    starts when the case replaces `PATH` with a directory that holds nothing.
    """
    finished = subprocess.run(
        [sys.executable, str(GATE)],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
        env=dict(os.environ, **environment),
    )
    return finished.returncode, finished.stdout + finished.stderr


def run(root: Path) -> tuple[int, str]:
    """Run the real gate against `root`, as the offline gate does."""
    return run_with_env(root)


def run_without_git(root: Path) -> tuple[int, str]:
    """Run the gate with a `PATH` on which git cannot be found.

    Emptying `PATH` on a relative `python3` would remove the interpreter too,
    and the case would prove nothing about the gate: it would be the harness
    that failed.
    """
    empty = root / "no-tools"
    empty.mkdir()
    return run_with_env(root, PATH=str(empty))


def run_with_non_executable_git(root: Path) -> tuple[int, str]:
    """Run the gate with a `git` on `PATH` that exists and cannot be executed.

    The file is the whole `PATH`, and the mode is the one an `install -m 644`
    leaves: git is found, so this is not `FileNotFoundError`, and the failure
    happens at `execve` with `EACCES`. That is the branch a lazy fix collapses
    into "git is not installed", hiding a permission error.
    """
    scratch = root / "no-exec-tools"
    scratch.mkdir()
    git = scratch / "git"
    git.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    git.chmod(0o644)
    return run_with_env(root, PATH=str(scratch))


def run_with_foreign_git_dir(root: Path) -> tuple[int, str]:
    """Run the gate with `GIT_DIR` naming a directory that is not a repository.

    Git starts and refuses: `ls-files` exits 128 with its own stderr. The gate
    has an answer from git only when the code is 0 or 1, so this is an
    inability too, and the message has to carry git's reason.
    """
    target = root / "not-a-repository"
    target.mkdir()
    return run_with_env(root, GIT_DIR=str(target))


def phrases(value: str | tuple[str, ...] | None) -> tuple[str, ...]:
    """One phrase or several, as a tuple a control can test membership against."""
    if value is None:
        return ()
    if isinstance(value, str):
        return (value,)
    return tuple(value)


def judge(
    name: str,
    code: int,
    expected: int,
    output: str,
    *,
    carried: str | tuple[str, ...] | None = None,
    absent: str | tuple[str, ...] | None = None,
) -> bool:
    """Print one control's result, and say whether it behaved as written."""
    ok = (
        code == expected
        and all(phrase in output for phrase in phrases(carried))
        and not any(phrase in output for phrase in phrases(absent))
    )
    if VERBOSE or not ok:
        print(f"{'ok  ' if ok else 'FAIL'} {name}: exit {code}, expected {expected}")
        for line in output.strip().splitlines():
            print(f"       {line}")
    return ok


# (name, keyword arguments for build, expected exit code, a phrase the output
# must carry, or None)


class BuildArgs(TypedDict, total=False):
    """The keyword arguments one `build` call may set."""

    skills: str
    installed: tuple[str, ...]
    allow: str | None
    half: tuple[str, ...]
    item: bool
    extra_items: tuple[str, ...]
    files: tuple[tuple[str, str], ...]
    untracked: tuple[tuple[str, str], ...]
    links: tuple[tuple[str, str], ...]


CASES: list[tuple[str, BuildArgs, int, str | None]] = [
    ("a clean tree", {}, 0, "ok:"),
    (
        "a name with no declaration",
        {"skills": "skills: [known-skill, phantom-skill]"},
        1,
        "phantom-skill: named by T.1",
    ),
    (
        "a name retired with a reason",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Its guidance is docs/errors.md, which is the contract it restated."\n',
            "files": (("docs/errors.md", "The error contract.\n"),),
        },
        0,
        "1 retired",
    ),
    (
        "a retirement that is a shrug",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "not written"\n',
        },
        1,
        "not a shrug",
    ),
    (
        "a retirement whose name is installed",
        {
            "allow": '[retired]\nknown-skill = "Superseded by docs/errors.md, which now owns the rule."\n',
            "files": (("docs/errors.md", "The error contract.\n"),),
        },
        1,
        "a name that exists needs no excuse",
    ),
    (
        "a skill directory with no manifest",
        {"half": ("half-built",)},
        1,
        "installed for nobody",
    ),
    (
        "a block list after a blank line is read, not skipped",
        {
            "skills": "skills:\n\n  - known-skill\n  - phantom-skill",
            "extra_items": ("skills: [known-skill]",),
        },
        1,
        "phantom-skill: named by T.1",
    ),
    (
        "an item with no skills field",
        {"skills": "notes: []"},
        1,
        "no `skills:` field",
    ),
    (
        "a skills field that is a scalar",
        {"skills": "skills: known-skill"},
        1,
        "not a list",
    ),
    (
        "a tree where nothing names a skill",
        {"skills": "skills: []"},
        2,
        "nothing was proven",
    ),
    ("no exception list", {"allow": None}, 2, "cannot read"),
    (
        "a retirement whose reason is a list",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = ["docs/errors.md", "which is the contract it restated"]\n',
        },
        1,
        "must be a string",
    ),
    (
        "a retirement whose reason names no artifact",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by the document that now owns it."\n',
        },
        1,
        "names no existing path or test",
    ),
    (
        "a retirement whose reason names a missing path",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by docs/missing.md, which now owns the rule."\n',
        },
        1,
        "docs/missing.md, which does not exist",
    ),
    (
        "a retirement whose reason names an existing test",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Exercised instead by a_control_test, which owns the rule."\n',
            "files": (
                (
                    "crates/fixture/tests/control.rs",
                    "#[test]\nfn a_control_test() {}\n",
                ),
            ),
        },
        0,
        "1 retired",
    ),
    (
        "a retirement whose reason names README.md, a file in the tree",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by README.md, which now owns the rule."\n',
            "files": (("README.md", "The contract.\n"),),
        },
        0,
        "1 retired",
    ),
    (
        "a retirement whose reason names a directory",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by docs in this tree, which now owns the rule."\n',
            "files": (("docs/README.md", "A file so the directory exists.\n"),),
        },
        1,
        "not a file in the repository",
    ),
    (
        "a retirement whose reason names a host path",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by /etc/passwd, which exists on this host."\n',
        },
        1,
        "outside the repository",
    ),
    (
        "a retirement whose reason escapes through ..",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by docs/../README.md, which now owns the rule."\n',
            "files": (
                ("README.md", "The contract.\n"),
                ("docs/README.md", "A file so the directory exists.\n"),
            ),
        },
        1,
        "outside the repository",
    ),
    (
        "a retirement whose reason names a Python test",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Exercised instead by test_a_snapshot_survives, which owns the rule."\n',
            "files": (
                (
                    "python/tests/test_snapshot.py",
                    "def test_a_snapshot_survives():\n    assert True\n",
                ),
            ),
        },
        0,
        "1 retired",
    ),
    (
        "a retirement whose reason names build output",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by target/gates/skills.log, which records the run."\n',
            "untracked": (("target/gates/skills.log", "a gate log\n"),),
        },
        1,
        "not a file in the repository",
    ),
    (
        "a retirement whose reason names a derived store",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by .replen/index/graph.sqlite, which records the graph."\n',
            "untracked": ((".replen/index/graph.sqlite", "a derived store\n"),),
        },
        1,
        "not a file in the repository",
    ),
    (
        "a retirement whose reason names a log file",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by build.log, which records the run."\n',
            "untracked": (("build.log", "a build log\n"),),
        },
        1,
        "not a file in the repository",
    ),
    (
        "a retirement whose reason names a symlink out of the tree",
        {
            "skills": "skills: [phantom-skill]",
            "allow": '[retired]\nphantom-skill = "Superseded by host-passwd, which exists on this host."\n',
            "links": (("host-passwd", "/etc/passwd"),),
        },
        1,
        "outside the repository",
    ),
]

# The tree the inability controls read. `build` still runs git to make the
# fixture a repository and to track `README.md`; only the gate's own run is
# denied a git it can ask. The tree is otherwise one the gate rightly calls
# clean, so each control proves that an inability did not become a refusal:
# with git present this is exit 0, and denied git it must be 2, never 1.
UNABLE_TREE: BuildArgs = {
    "skills": "skills: [phantom-skill]",
    "allow": (
        '[retired]\nphantom-skill = "Superseded by README.md, which now owns '
        'the rule."\n'
    ),
    "files": (("README.md", "The contract.\n"),),
}

# Cases that deny the gate a usable git instead of changing the tree it reads.
# (name, tree, runner, expected exit, phrases it must carry, phrases it must
# not carry) - the forbidden phrases are the point: the no-git fix is as much
# about the label as about the code, and a regression that relabelled a
# permission error or a git refusal as "git is not installed" would otherwise
# stay green.
ENVIRONMENT_CASES: list[
    tuple[
        str,
        BuildArgs,
        Callable[[Path], tuple[int, str]],
        int,
        str | tuple[str, ...],
        str | tuple[str, ...],
    ]
] = [
    (
        "a tree with no git to ask",
        UNABLE_TREE,
        run_without_git,
        2,
        "cannot ask git",
        "not a file in the repository",
    ),
    (
        "a tree whose git cannot be executed",
        UNABLE_TREE,
        run_with_non_executable_git,
        2,
        ("could not be started", "[Errno 13]"),
        "git is not installed",
    ),
    (
        "a tree whose GIT_DIR is not a repository",
        UNABLE_TREE,
        run_with_foreign_git_dir,
        2,
        ("exit 128", "fatal: not a git repository"),
        "not a file in the repository",
    ),
]


def scratch_root() -> Path:
    """Return the fixture root: `REPLEN_TEST_TMPDIR`, or `/tmp/opencode` by default.

    The default is fixed rather than the process temporary directory, which
    honours `TMPDIR`: a lane that points `TMPDIR` at its checkout would put the
    fixtures inside a git repository.
    """
    base = Path(os.environ.get("REPLEN_TEST_TMPDIR") or "/tmp/opencode")
    base.mkdir(parents=True, exist_ok=True)
    return base


def control(
    fixture: BuildArgs, runner: Callable[[Path], tuple[int, str]]
) -> tuple[int, str]:
    """Build one whole tree in a fresh fixture and run the gate on it."""
    with tempfile.TemporaryDirectory(
        prefix="skills-gate-", dir=scratch_root()
    ) as scratch:
        root = Path(scratch)
        build(root, **fixture)
        return runner(root)


def main() -> int:
    if not GATE.is_file():
        print(f"skills_test: no {GATE}", file=sys.stderr)
        return 2

    total = 0
    failures = 0
    for name, arguments, expected, phrase in CASES:
        total += 1
        with tempfile.TemporaryDirectory(
            prefix="skills-gate-", dir=scratch_root()
        ) as scratch:
            root = Path(scratch)
            build(root, **arguments)
            code, output = run(root)
        if not judge(name, code, expected, output, carried=phrase):
            failures += 1

    for name, fixture, runner, expected, carried, absent in ENVIRONMENT_CASES:
        total += 1
        code, output = control(fixture, runner)
        if not judge(
            name,
            code,
            expected,
            output,
            carried=carried,
            absent=absent,
        ):
            failures += 1

    if failures:
        print(f"skills_test: {failures} of {total} controls did not behave as written")
        return 1
    print(f"ok: {total} controls on scripts/gates/skills.py")
    return 0


if __name__ == "__main__":
    sys.exit(main())
