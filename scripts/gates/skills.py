#!/usr/bin/env python3
"""Every skill a work item names exists as a `SKILL.toml`, or is retired in writing.

Every item carries a `skills:` field naming what an implementer should load.
For the whole of M0 to M5 that field was decorative: 122 of the 124 distinct
names had no declaration anywhere in the tree. Implementers kept reporting it -
"`artifact-management` is not installed", "neither `ripgrep-crates` nor
`ast-grep` is installed" - and each one then worked from the SPEC instead.

A field naming a document nobody wrote is worse than no field. A reader trusts
it, finds nothing, and cannot tell whether the skill was never written or was
lost. So the field is now a claim, and this is the check that holds it.

Three assertions, and each can fail:

1. every name an item declares has a `SKILL.toml` under the workspace's
   `skills/<name>/`, unless `scripts/gates/skills-allow.toml` retires it with
   a written reason;
2. a directory under the workspace's `skills/` carries a `SKILL.toml`.
   Discovery reads `<name>/SKILL.toml`, so a directory without one is a skill
   that exists for its author and for nobody else;
3. the exception list tells the truth in the other direction: a name retired
   there that does exist is a contradiction, and a reason that is short, is not
   a string, or names no file in this repository and no test is a shrug wearing
   the shape of a decision.

Assertion 3 asks git which files the repository keeps, so git is a prerequisite
like any other. A gate that cannot tell "git says no" from "git could not be
asked" reports the second as the first: with git absent, every file reason came
out as "not a file in the repository" and the gate exited 1, a violation it had
not found. `tracked` raises for the inability and returns False only for the
refusal, and `main` turns the raise into exit 2.

The `skills:` field is read by `dispatch.parse_front_matter`, the board's own
reader, rather than by a second parser here. The first version of this check
had its own loop and stopped a block list at the first blank line: `skills:`,
a blank line, then two names made this gate exit 0 while the board saw both,
so a phantom could pass. One field, one parser.

The exception list is a file, not an inference. `--allow` is not a flag and
there is no way to silence a name for one run: a skill that is deliberately
retired is retired in the repository, for everybody, with the sentence that
says why.

Exit codes follow the gate convention: 0 clean, 1 a violation, 2 could not run.
A tree where no item names any skill is exit 2, not 0: that is the field having
moved, and a checker that reads the wrong place must not report a clean tree.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tomllib
from pathlib import Path

# The board's parser is reused rather than reimplemented. Two readers of one
# format drift, and these two did: the loop that used to live here broke at the
# first blank line, so a block list written after one was empty to this gate and
# full to the board. The board's reader is already tested by
# `scripts/coord/dispatch_test.py`; this check reads the field the same way.
COORD = Path(__file__).resolve().parent.parent / "coord"
if str(COORD) not in sys.path:
    sys.path.insert(0, str(COORD))

from dispatch import BoardError, parse_front_matter  # noqa: E402 (the import needs COORD on sys.path)
from workspace import workspace_dir  # noqa: E402 (the import needs COORD on sys.path)

ALLOW = Path("scripts/gates/skills-allow.toml")
MANIFEST = "SKILL.toml"

# The gate runs from the repository root, where `git ls-files` answers for the
# checkout. A path token is a repository file only when git tracks it; the
# resolved root still rejects a tracked symlink that points outside.
ROOT = Path.cwd()

# The two files under the workspace's `todo/` that are not items, skipped the
# way `dispatch.py` skips them. A checker with a wider glob than the loader is
# a checker that fails on prose.
NOT_ITEMS = ("INDEX.md", "SPEC.md")

# A reason is a sentence. Fewer than four words is a shrug.
REASON_MIN_WORDS = 4

# A retirement says where the guidance went, so the reason has to name a place
# a reader can go and check: a file in this repository, or a test function that
# exists. Without that, a long sentence is the length check's twin - impossible
# to verify and impossible to delete when the thing it should point at changes.
# A directory and a host path are not places in this tree: `docs` exists in the
# checkout and `/etc/passwd` exists on the machine, and neither is guidance the
# repository ships.
PATH_TOKEN = re.compile(r"[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)+")
IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
RUST_TEST = re.compile(
    r"#\[(?:[A-Za-z_][A-Za-z0-9_]*::)*test(?:\([^)]*\))?\]"
    r"(?:\s*#\[[^\]]*\])*\s*(?:pub\s+)?(?:async\s+)?fn\s+"
    r"([A-Za-z_][A-Za-z0-9_]*)"
)
PYTHON_TEST = re.compile(r"def\s+(test_[A-Za-z0-9_]*)\s*\(")


class CannotAskError(Exception):
    """git could not be asked, so the tracked-file rule has no answer.

    An inability is not a refusal. `tracked` returns False when git answers
    "no", and that becomes a reported violation; when git cannot be run at all,
    this is raised and `main` returns 2, the gate's "could not run". Returning
    False there would invent a violation, and swallowing the error would hide
    which one it was.
    """


def test_names() -> set[str]:
    """The test functions in the tree, so a reason can name one.

    Every `.rs` is scanned because a unit test can sit inline in `src`, and
    every Python file under `scripts` whose name says `test` and under `python`
    because the runtime's tests live there. A file that cannot be read is
    skipped: it cannot be an anchor, and one unreadable source file must not
    stop this check from reading the board.
    """
    names: set[str] = set()
    sources = (
        (Path("crates"), "**/*.rs", RUST_TEST),
        (Path("scripts"), "**/*test*.py", PYTHON_TEST),
        (Path("python"), "**/*.py", PYTHON_TEST),
    )
    for root, pattern, finder in sources:
        if not root.is_dir():
            continue
        for path in root.glob(pattern):
            try:
                text = path.read_text(encoding="utf-8")
            except OSError, UnicodeDecodeError:
                continue
            names.update(finder.findall(text))
    return names


def tokens(reason: str) -> list[str]:
    """Split a reason into words, without the punctuation prose puts around them."""
    found: list[str] = []
    for raw in reason.split():
        token = raw.strip("`\"'(),;:[]<>").rstrip(".")
        if not token or "://" in token:
            continue
        found.append(token)
    return found


def resolves_outside(token: str) -> bool:
    """Whether `token` is absolute, climbs out, or resolves past the root."""
    path = Path(token)
    if path.is_absolute() or ".." in path.parts:
        return True
    try:
        return not path.resolve().is_relative_to(ROOT)
    except OSError, RuntimeError:
        return False


def tracked(token: str) -> bool:
    """Whether git tracks `token` as an entry of this repository.

    `git ls-files --error-unmatch` is the predicate the README always meant by
    "in this repository": build output under `target/`, git's own `.git/`, the
    derived workspace stores, a `*.log` and an untracked symlink are all
    outside
    it, and no list of directories has to grow when another is added.
    `--literal-pathspecs` keeps a token such as `*.log` from becoming a glob.

    False means git answered "not tracked" - a violation this gate reports.
    The two ways of getting no answer raise `CannotAskError` instead, and they are
    told apart in the message rather than collapsed:

    - `FileNotFoundError` is git not installed: nothing could be run;
    - any other `OSError` is git failing to start, such as `PermissionError`
      on an executable that exists but cannot be executed. Folding this into
      "not installed" would hide the real cause.
    """
    try:
        finished = subprocess.run(
            [
                "git",
                "--literal-pathspecs",
                "ls-files",
                "--error-unmatch",
                "--",
                token,
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
    except FileNotFoundError as error:
        msg = (
            f"cannot ask git whether {token} is tracked: git is not installed "
            f"({error.strerror or error}); the tracked-file rule needs git on PATH"
        )
        raise CannotAskError(msg) from error
    except OSError as error:
        msg = (
            f"cannot ask git whether {token} is tracked: git could not be "
            f"started ({error})"
        )
        raise CannotAskError(msg) from error
    # `ls-files --error-unmatch` answers 0 (tracked) or 1 (not tracked). Any
    # other code is git failing before it answered - outside a repository, a
    # dubious-ownership refusal, a corrupt index - and this gate reports that
    # as an inability, not as a file the repository does not keep.
    if finished.returncode not in (0, 1):
        msg = (
            f"cannot ask git whether {token} is tracked: exit "
            f"{finished.returncode} ({finished.stderr.strip()})"
        )
        raise CannotAskError(msg)
    return finished.returncode == 0


def in_repo_file(token: str) -> bool:
    """Whether `token` names a tracked file inside the checkout.

    The tracked predicate is the rule, and the two guards around it are about
    what a pathspec means, not a list of disposable places. `is_file()` keeps a
    directory prefix from passing, because `git ls-files docs` matches every
    file under `docs`; the resolved-root check keeps a tracked symlink from
    naming a host file. Nothing else is excluded: if git does not track it, it
    is not a promise this repository keeps to a reader.
    """
    path = Path(token)
    if path.is_absolute() or ".." in path.parts:
        return False
    try:
        resolved = path.resolve()
    except OSError, RuntimeError:
        return False
    if not resolved.is_relative_to(ROOT) or not resolved.is_file():
        return False
    return tracked(token)


def unresolved(reason: str, tests: set[str]) -> str | None:
    """Why the reason points at nothing, or None when it points somewhere.

    Raises `CannotAskError` when a path token reached git and git did not answer:
    the reason is not wrong, it is unchecked, and the two need different exits.
    """
    words = tokens(reason)
    for token in words:
        if in_repo_file(token):
            return None
    for token in IDENTIFIER.findall(reason):
        if token in tests:
            return None
    outside = [token for token in words if resolves_outside(token)]
    if outside:
        return f"names {', '.join(outside)}, which is outside the repository"
    present = [token for token in words if Path(token).exists()]
    if present:
        return f"names {', '.join(present)}, which is not a file in the repository"
    missing = [token for token in words if PATH_TOKEN.fullmatch(token)]
    if missing:
        return f"names {', '.join(missing)}, which does not exist"
    return "names no existing path or test"


def catalog(skills: Path) -> tuple[dict[str, Path], list[str]]:
    """Read the installed skills, and the directories that declare nothing."""
    if not skills.is_dir():
        return {}, []
    installed: dict[str, Path] = {}
    half: list[str] = []
    for entry in sorted(skills.iterdir()):
        if not entry.is_dir():
            continue
        manifest = entry / MANIFEST
        if manifest.is_file():
            installed[entry.name] = manifest
        else:
            half.append(entry.name)
    return installed, half


def retired(problems: list[str]) -> dict[str, str] | None:
    """Read the exception list, or None when it cannot be read.

    A value that is not a string is refused here rather than coerced: `str()`
    turned a list into a long sentence that passed both the word count and the
    eye, which is the allow-list silencing itself with a shape the parser never
    promised.
    """
    try:
        raw = ALLOW.read_bytes()
    except OSError as error:
        print(f"skills: cannot read {ALLOW}: {error}", file=sys.stderr)
        return None
    try:
        table = tomllib.loads(raw.decode("utf-8"))
    except (tomllib.TOMLDecodeError, UnicodeDecodeError) as error:
        print(f"skills: {ALLOW} is not TOML: {error}", file=sys.stderr)
        return None
    entries = table.get("retired", {})
    if not isinstance(entries, dict):
        print(
            f"skills: `retired` in {ALLOW} is not a table of name = reason",
            file=sys.stderr,
        )
        return None
    reasons: dict[str, str] = {}
    for name, reason in entries.items():
        if not isinstance(reason, str):
            problems.append(
                f"{name}: retired in {ALLOW} with a {type(reason).__name__} "
                f"reason; the value must be a string sentence, not {reason!r}"
            )
            continue
        reasons[str(name)] = reason
    return reasons


def main() -> int:
    """Check the named skills and their manifests; return the exit code."""
    # The workspace name is resolved by `workspace.py`, the one implementation
    # of it. An absent workspace is a cannot-run, not an empty catalog that
    # reports a clean tree.
    workspace = workspace_dir(ROOT)
    if workspace is None:
        print(
            f"skills: no workspace directory under {ROOT}; run this from the "
            "repository root that holds .replen",
            file=sys.stderr,
        )
        return 2
    todo = workspace / "todo"
    skills = workspace / "skills"
    if not todo.is_dir():
        print(
            f"skills: no {todo}/ directory; run this from the repository root",
            file=sys.stderr,
        )
        return 2

    if not skills.is_dir():
        print(
            f"skills: no {skills}/ directory; the catalog has nowhere to live",
            file=sys.stderr,
        )
        return 2
    installed, half = catalog(skills)
    problems: list[str] = []
    retired_names = retired(problems)
    if retired_names is None:
        return 2

    problems.extend(
        f"{skills / name}/ has no {MANIFEST}; discovery reads "
        f"`<name>/{MANIFEST}`, so this skill is installed for nobody"
        for name in half
    )

    users: dict[str, list[str]] = {}
    items = 0
    named_items = 0
    empty_items = 0
    for path in sorted(todo.glob("*.md")):
        if path.name in NOT_ITEMS:
            continue
        try:
            data, _body = parse_front_matter(path)
        except BoardError as error:
            # The board's own reader refused the file, so this check cannot
            # claim to have read the field. Report the refusal as a violation
            # rather than turning it into a traceback.
            problems.append(f"{path}: {error.code}: {error.message}")
            continue
        except (OSError, UnicodeDecodeError) as error:
            print(f"skills: cannot read {path}: {error}", file=sys.stderr)
            return 2
        if "skills" not in data:
            problems.append(
                f"{path}: no `skills:` field; write `skills: []` when there is none"
            )
            continue
        raw = data["skills"]
        if raw is None:
            names = []
        elif isinstance(raw, list):
            names = [str(name) for name in raw]
        else:
            # The board's loader iterates a scalar into its characters, so a
            # gate that read it as one name would disagree with the board about
            # the same field. The shape is a board bug; refuse it rather than
            # pick an interpretation the loader does not share.
            problems.append(
                f"{path}: `skills:` is a {type(raw).__name__}, not a list; write "
                "`skills: [name]` or `skills: []`"
            )
            items += 1
            continue
        items += 1
        if names:
            named_items += 1
        else:
            empty_items += 1
        for name in names:
            users.setdefault(str(name), []).append(path.stem)

    for name, items_naming in sorted(users.items()):
        if name in installed:
            continue
        if name in retired_names:
            continue
        problems.append(
            f"{name}: named by {', '.join(items_naming)} and there is no "
            f"{skills / name / MANIFEST}\n"
            f"    author it, or remove it from those items and record the removal, "
            f"or retire it in {ALLOW} with the reason"
        )

    tests = test_names() if retired_names else set()
    for name, reason in sorted(retired_names.items()):
        if name in installed:
            problems.append(
                f"{name}: retired in {ALLOW} and installed at {installed[name]}; "
                "delete the exception, a name that exists needs no excuse"
            )
        if len(reason.split()) < REASON_MIN_WORDS:
            problems.append(
                f"{name}: retired in {ALLOW} with `{reason}`; a retirement is a "
                f"reason, not a shrug - at least {REASON_MIN_WORDS} words"
            )
        else:
            try:
                problem = unresolved(reason, tests)
            except CannotAskError as error:
                # 2, not 1: the reason was not judged. The gate could not ask
                # the question, and "names nothing" would be an invented
                # violation on a host that is missing its own prerequisite.
                print(f"skills: {error}", file=sys.stderr)
                return 2
            if problem is not None:
                problems.append(
                    f"{name}: retired in {ALLOW} with `{reason}`; the reason "
                    f"{problem} - say where the guidance went, so a reader can "
                    "go and check it"
                )

    if problems:
        for problem in problems:
            print(f"skills: {problem}")
        return 1

    # The check measured something. A tree where no item names a skill is the
    # field having moved, and a green report from a checker that read nothing is
    # the vacuous pass `scripts/coord/evidence.py` exists to refuse.
    if items == 0 or not users:
        print(
            f"skills: no item under {todo}/ declares a skill; the `skills:` field "
            "this check reads has moved or been renamed, so nothing was proven",
            file=sys.stderr,
        )
        return 2

    unused = sorted(name for name in retired_names if name not in users)
    note = f", {len(unused)} retired name(s) no item names" if unused else ""
    print(
        f"ok: {len(installed)} skill(s) installed, {named_items} item(s) name a "
        f"skill, {empty_items} item(s) declare an empty list, "
        f"{len(retired_names)} retired{note}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
