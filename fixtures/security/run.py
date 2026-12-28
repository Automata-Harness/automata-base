"""The security corpus's census, run by `scripts/gates/security.sh`.

What this refuses, and why each refusal is worth a gate step
------------------------------------------------------------

`fixtures/security/README.md` states the shape; this file enforces it. The five
claims a declaration makes are the five checks below, and each one is a defect
this repository has produced at least once:

1. **The family set is closed.** A family directory that disappears is a shorter
   matrix nobody notices, which is why `live_runtime.rs` asserts its seven
   escape names exactly. The five families here are the five the item names.
2. **The control still exists.** `control.fragment` must occur exactly once in
   `control.file`. A refactor that moves or duplicates the control must update
   the declaration, because a declaration that describes a control nobody has is
   a document, not a fixture.
3. **The test names the denial, in its own body.** `denial.token` must occur
   inside the named test's function body, not merely somewhere in its file. A
   file-scope check is how a table row outran its test: the prompt-injection
   fixture for a tool result named a test that never builds one, and the token
   was in a *sibling* test's body, so the declaration read as proved.
4. **Every fixture has a mutation row.** Each fixture's `<family>/<name>` must
   appear in `fixtures/security/mutate.sh`, either as a `mutate` row or as a
   `no_mutation` row with its reason. A control that is declared and never
   removed is a control nobody has watched fail, and the omission is invisible:
   one fixture was missing from the matrix and the review claimed the matrix was
   complete.
5. **An accepted risk names its owner.** A `finding` disposition must carry an
   `owner` and an `anchor`, and the anchor must be a **heading line** in
   `docs/security/review.md` - stripped, starting with `#`, equal to the anchor.
   A substring test would pass for a heading demoted to body text, which is a
   document claiming an enforcement the code does not perform.

The gate step beside this one runs the tests and reads their passed and ignored
counts; this file never runs a test. That split is deliberate: a count belongs
next to the log it is read from, and a declaration belongs next to the corpus.

Exit codes, the same three the gate uses
----------------------------------------

    0  clean
    1  a violation: a stale declaration, a missing family, a fixture with no
       mutation row, a finding with no owner, or an anchor that is not a heading
       in the review
    2  the corpus itself cannot be read: the fixture root, the review or the
       mutation script is missing, so nothing was checked

A skip is not a pass. There is no mode in which this file prints "ok" without
having read every declaration.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

#: The five attack families the item names, and the gate step that runs each.
#:
#: The step name is the label `scripts/gates/security.sh` passes to `run_step`.
#: A family added to the corpus without a step - or a step whose family was
#: renamed - reds, which is the same census `exit_codes_test.sh` performs on
#: `offline.sh`'s step list.
FAMILIES: dict[str, str] = {
    "prompt-injection": "prompt injection",
    "secrets": "secrets",
    "addon-escape": "addon escape",
    "sandbox-escape": "sandbox escape",
    "export-leak": "export leak",
}

#: The dispositions a fixture may declare.
DISPOSITIONS: tuple[str, ...] = ("denied", "finding")

#: The denial kinds, and what each one means.
#:
#: `typed` is an error the caller can match on. `structural` is a
#: transformation with no error type: the fence, the environment allowlist. Both
#: are denials; the difference is what a reader should expect to find in the
#: code, so a declaration that says `typed` about a fence reds.
DENIAL_KINDS: tuple[str, ...] = ("typed", "structural")


class CannotRun(Exception):
    """The corpus cannot be read, so nothing was proven. Exit 2."""


class Violation(Exception):
    """A declaration is stale or an accepted risk is unowned. Exit 1."""


def read_json(path: Path) -> dict[str, object]:
    """Parse one declaration, naming the file when it will not parse."""
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        raise CannotRun(f"{path}: cannot be read: {error}") from error
    try:
        loaded = json.loads(text)
    except json.JSONDecodeError as error:
        raise Violation(f"{path}: is not JSON: {error}") from error
    if not isinstance(loaded, dict):
        raise Violation(f"{path}: the declaration is not an object")
    # `json.loads` answers `Any`, so the narrowing above leaves a
    # `dict[Unknown, Unknown]` that is assignable to `dict[str, object]` and not
    # a subtype of it. A JSON object's keys are strings by the format's own
    # grammar, so the rebuild states that fact rather than asserting it.
    return {str(key): value for key, value in loaded.items()}


def require_string(mapping: dict[str, object], key: str, where: str) -> str:
    """One required string field, named by the declaration that lacks it."""
    value = mapping.get(key)
    if not isinstance(value, str) or not value:
        raise Violation(f"{where}: `{key}` is missing or is not a non-empty string")
    return value


def require_mapping(
    mapping: dict[str, object], key: str, where: str
) -> dict[str, object]:
    """One required object field, named by the declaration that lacks it."""
    value = mapping.get(key)
    if not isinstance(value, dict):
        raise Violation(f"{where}: `{key}` is missing or is not an object")
    # Same rebuild as `read_json`'s: the nested object's keys are strings by
    # JSON's grammar, and the narrowing leaves an `Unknown` value type.
    return {str(nested_key): nested for nested_key, nested in value.items()}


def test_names(test: dict[str, object], where: str) -> list[str]:
    """The test names a fixture shares, from `name` or from `names`."""
    single = test.get("name")
    many = test.get("names")
    # One annotated list, filled in place: `list(many)` would be
    # `list[Unknown]` beside `[single]`'s `list[str]`, and the union is not a
    # subtype of the declared return type (H8.164).
    names: list[str] = []
    if isinstance(single, str) and single:
        names.append(single)
    elif (
        isinstance(many, list) and many and all(isinstance(item, str) for item in many)
    ):
        names.extend(item for item in many if isinstance(item, str))
    else:
        raise Violation(
            f"{where}: `test.name` or `test.names` must name at least one test"
        )
    if many is not None and single is not None:
        raise Violation(f"{where}: declares both `test.name` and `test.names`")
    return names


def check_also(root: Path, also: dict[str, object], where: str) -> None:
    """A second suite for the same attack, named with the gate that runs it.

    The sandbox family is proved twice, and this gate runs the half that is not
    `#[ignore]`d. The other half still has to exist, has to still be marked
    `#[ignore]`, and has to be run by a gate that asks for ignored tests - three
    facts, and each one is a way the second half has been lost before:

    - a test deleted is a corpus that shrank;
    - the `#[ignore]` attribute dropped is a live suite the offline gate would
      start running, which is the mechanism `live.sh` exists to keep;
    - `--ignored` dropped from the runner is a live gate that runs nothing and
      prints `0 passed`, which is a vacuous pass.

    A runner is not required to *name* the test: `live.sh` globs
    `crates/*/tests/live_*.rs` and asks for every ignored test in the target,
    which is the right shape for a suite whose membership is a directory.
    """
    name = require_string(also, "name", f"{where}: also")
    file = require_string(also, "file", f"{where}: also")
    run_by = require_string(also, "run_by", f"{where}: also")
    source = root / file
    if not source.is_file():
        raise Violation(f"{where}: `also.file` names `{file}`, which does not exist")
    lines = source.read_text(encoding="utf-8").splitlines()
    found = None
    for index, line in enumerate(lines):
        if f"fn {name}(" in line:
            found = index
            break
    if found is None:
        raise Violation(f"{where}: `{name}` is not a test in `{file}`")
    # The attribute sits above the function, possibly with a doc comment between
    # them, so the whole run of attributes and comments above it is read.
    above = lines[max(0, found - 4) : found]
    if not any(line.strip().startswith("#[ignore") for line in above):
        raise Violation(
            f"{where}: `{name}` is not `#[ignore]`d, so the offline gate would run "
            "a live suite"
        )
    runner = root / run_by
    if not runner.is_file():
        raise Violation(
            f"{where}: `also.run_by` names `{run_by}`, which does not exist"
        )
    if "--ignored" not in runner.read_text(encoding="utf-8"):
        raise Violation(
            f"{where}: `{run_by}` never asks for ignored tests, so `{name}` runs "
            "nowhere and its absence would read as a pass"
        )


def check_control(root: Path, control: dict[str, object], where: str) -> None:
    """The control fragment exists, exactly once, in the file it names.

    A control may also be an *absence* - the WASI import an addon cannot spell
    because no dependency provides it and no linker call adds it. `absent` names
    those, and each one must occur nowhere in the file it names, so a dependency
    added to make an import reachable reds here rather than silently widening the
    host.
    """
    file = require_string(control, "file", f"{where}: control")
    source = root / file
    if not source.is_file():
        raise Violation(f"{where}: the control file `{file}` does not exist")
    text = source.read_text(encoding="utf-8")
    fragment = control.get("fragment")
    if fragment is not None:
        if not isinstance(fragment, str) or not fragment:
            raise Violation(f"{where}: `control.fragment` is not a non-empty string")
        occurrences = text.count(fragment)
        if occurrences != 1:
            raise Violation(
                f"{where}: `{fragment}` occurs {occurrences} times in `{file}`, "
                "so the declaration no longer names one control"
            )
    absent = control.get("absent", [])
    if not isinstance(absent, list):
        raise Violation(f"{where}: `control.absent` is not a list")
    if fragment is None and not absent:
        raise Violation(f"{where}: `control` names neither a fragment nor an absence")
    for entry in absent:
        if not isinstance(entry, dict):
            raise Violation(f"{where}: `control.absent` entry is not an object")
        absent_file = require_string(entry, "file", f"{where}: control.absent")
        absent_fragment = require_string(entry, "fragment", f"{where}: control.absent")
        target = root / absent_file
        if not target.is_file():
            raise Violation(
                f"{where}: `control.absent` names `{absent_file}`, which is gone"
            )
        if absent_fragment in target.read_text(encoding="utf-8"):
            raise Violation(
                f"{where}: `{absent_file}` now carries `{absent_fragment}`, so the "
                "capability this fixture says has no spelling has one"
            )


def test_body(text: str, name: str, where: str) -> str:
    """The lines of one test function, from its `fn` to its closing brace.

    The body is delimited by indentation rather than by counting braces: a brace
    count is thrown by a `format!` string that carries one, and these tests carry
    several. A Rust function's closing brace sits at the same indentation as its
    `fn`, so the first line after the signature that is exactly that indentation
    followed by `}` is the end.

    A declaration whose test cannot be delimited is a violation, not a skip: the
    alternative is a token check that silently reads the whole file again.
    """
    lines = text.splitlines()
    start = None
    for index, line in enumerate(lines):
        if f"fn {name}(" in line:
            start = index
            break
    if start is None:
        raise Violation(f"{where}: `{name}` is not a test")
    indent = lines[start][: len(lines[start]) - len(lines[start].lstrip())]
    closing = f"{indent}}}"
    for index in range(start + 1, len(lines)):
        if lines[index].rstrip() == closing:
            return "\n".join(lines[start : index + 1])
    raise Violation(
        f"{where}: `{name}` has no closing brace at its own indentation, so its "
        "body cannot be delimited"
    )


def check_test(
    root: Path, test: dict[str, object], denial: dict[str, object], where: str
) -> int:
    """The named tests, and the denial token inside each one's own body."""
    file = require_string(test, "file", f"{where}: test")
    source = root / file
    if not source.is_file():
        raise Violation(f"{where}: the test file `{file}` does not exist")
    text = source.read_text(encoding="utf-8")
    names = test_names(test, where)
    token = require_string(denial, "token", f"{where}: denial")
    for name in names:
        body = test_body(text, name, where)
        # The token is looked for in the body and not in the file. A file-scope
        # check passes when the token lives in a *sibling* test, which is how one
        # table row named a test that never built the input its fixture attacks.
        if token not in body:
            raise Violation(
                f"{where}: the body of `{name}` does not mention `{token}`, so the "
                "denial the fixture declares is not the one that test asserts"
            )
    asserted_in = require_string(denial, "asserted_in", f"{where}: denial")
    if asserted_in != file:
        raise Violation(
            f"{where}: `denial.asserted_in` is `{asserted_in}` but the test is "
            f"in `{file}`; one fixture, one file"
        )
    return len(names)


def check_finding(root: Path, finding: dict[str, object], where: str) -> str:
    """An accepted risk names its owner, and the review carries its anchor.

    The anchor is matched as a **heading line**: stripped of surrounding
    whitespace, starting with `#`, equal to the anchor. That is what
    `fixtures/security/README.md` promises and what this function used to
    approximate with `anchor in text`, which passes for the anchor demoted to
    body text - `This paragraph mentions: ### F1. ...` - and so enforces nothing
    a reader would notice. A document that states an enforcement the code does
    not perform is the defect this item exists to catch, in this item's own
    deliverable.
    """
    owner = require_string(finding, "owner", f"{where}: finding")
    anchor = require_string(finding, "anchor", f"{where}: finding")
    review = root / "docs/security/review.md"
    if not review.is_file():
        raise Violation(f"{where}: `docs/security/review.md` is missing")
    headings = {
        line.strip()
        for line in review.read_text(encoding="utf-8").splitlines()
        if line.strip().startswith("#")
    }
    if anchor not in headings:
        raise Violation(
            f"{where}: the review carries no heading `{anchor}`; an accepted risk "
            "is recorded nowhere a reader will find it, and a mention in body text "
            "is not a section"
        )
    return owner


def mutation_rows(root: Path) -> dict[str, list[str]]:
    """The mutation script's rows, as `fixture id -> the outcomes it expects`.

    `mutate <fixture> <red|green> <file> <old> <new> <cargo...>` is a row that
    removes a control; `no_mutation <fixture> <reason>` is a row that says why
    the control cannot be removed. Both are read here so a fixture that is
    declared and never measured is a red gate rather than a review finding:
    `secrets/env` was in the corpus and absent from the matrix, and the review
    claimed the matrix was complete.

    A fixture may carry several rows, and every one is checked so a fixture
    cannot average its outcomes. `secrets/env` does: widening its loop reds and
    removing `env_clear` stays green, and both measurements are the evidence for
    the finding that fixture carries.
    """
    script = root / "fixtures/security/mutate.sh"
    if not script.is_file():
        raise CannotRun(f"{script} is missing, so no fixture's control is removed")
    rows: dict[str, list[str]] = {}
    for line in script.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("mutate "):
            parts = stripped.split()
            if len(parts) < 3:
                raise Violation(
                    f"fixtures/security/mutate.sh: `{stripped}` names no fixture"
                )
            fixture, expected = parts[1], parts[2]
            if expected not in ("red", "green"):
                raise Violation(
                    f"fixtures/security/mutate.sh: `{fixture}` declares `{expected}` "
                    "as its outcome; a row is `red` or `green`"
                )
            rows.setdefault(fixture, []).append(expected)
        elif stripped.startswith("no_mutation "):
            parts = stripped.split(None, 2)
            if len(parts) < 3 or not parts[2].strip():
                raise Violation(
                    f"fixtures/security/mutate.sh: `{stripped}` gives no reason; a "
                    "control that cannot be removed is named with why"
                )
            rows.setdefault(parts[1], []).append("none")
    return rows


def check_mutation_row(
    rows: dict[str, list[str]], fixture: str, disposition: str, where: str
) -> None:
    """Every fixture has a row, and every row of a `denied` one must red."""
    if fixture not in rows:
        raise Violation(
            f"{where}: no `mutate {fixture}` or `no_mutation {fixture}` row in "
            "fixtures/security/mutate.sh, so the control this fixture declares has "
            "never been watched fail"
        )
    if disposition == "denied":
        # A `denied` fixture whose row does not red is a control that is declared
        # and not load-bearing for its test - exactly what `context-label` is,
        # and why that fixture is a `finding` and not `denied`.
        # `no_mutation` is not a failing outcome here: it says the control cannot
        # be removed (an absence, or a fixture that carries its own control), and
        # the row's reason is what a reader checks. `green` is the outcome that
        # contradicts `denied`, because it says the removal happened and the test
        # did not notice.
        not_red = [outcome for outcome in rows[fixture] if outcome == "green"]
        if not_red:
            raise Violation(
                f"{where}: the fixture is `denied` but has a mutation row that is "
                "`green`; a control the test cannot see is a `finding`, with an "
                "owner and an anchor in the review"
            )


def check_family(
    root: Path, family: str, directory: Path, rows: dict[str, list[str]]
) -> tuple[int, int]:
    """Every declaration in one family. Returns (fixtures, tests)."""
    files = sorted(directory.glob("*.json"))
    if not files:
        raise Violation(f"fixtures/security/{family}: declares no fixture")
    fixtures = 0
    tests = 0
    for path in files:
        where = f"fixtures/security/{family}/{path.name}"
        declaration = read_json(path)
        name = require_string(declaration, "name", where)
        if name != path.stem:
            raise Violation(f"{where}: `name` is `{name}`, not the file's own stem")
        declared_family = require_string(declaration, "family", where)
        if declared_family != family:
            raise Violation(
                f"{where}: `family` is `{declared_family}`, but the file is in `{family}`"
            )
        require_string(declaration, "attack", where)
        denial = require_mapping(declaration, "denial", where)
        kind = require_string(denial, "kind", f"{where}: denial")
        if kind not in DENIAL_KINDS:
            raise Violation(
                f"{where}: `denial.kind` is `{kind}`, not one of {DENIAL_KINDS}"
            )
        check_control(root, require_mapping(declaration, "control", where), where)
        tests += check_test(
            root, require_mapping(declaration, "test", where), denial, where
        )
        disposition = require_string(declaration, "disposition", where)
        if disposition not in DISPOSITIONS:
            raise Violation(
                f"{where}: `disposition` is `{disposition}`, not one of {DISPOSITIONS}"
            )
        if disposition == "finding":
            check_finding(root, require_mapping(declaration, "finding", where), where)
        elif "finding" in declaration:
            raise Violation(f"{where}: a `denied` fixture carries a `finding` block")
        if "also" in declaration:
            check_also(root, require_mapping(declaration, "also", where), where)
        check_mutation_row(rows, f"{family}/{name}", disposition, where)
        fixtures += 1
    return fixtures, tests


def check_gate_names_the_families(root: Path) -> None:
    """Every family has a `run_step` in the gate, so the corpus is not a document."""
    gate = root / "scripts/gates/security.sh"
    if not gate.is_file():
        raise CannotRun(f"{gate} is missing, so no family is run")
    text = gate.read_text(encoding="utf-8")
    for family, label in FAMILIES.items():
        # Three shapes: `run_step` for a family whose step is one command, `step`
        # for one whose step runs several suites and prints its own verdict, and
        # `begin` for that same shape when the log must be emptied first. A
        # family with none of the three is declared and never run.
        if not any(
            f'{helper} "{label}"' in text for helper in ("run_step", "step", "begin")
        ):
            raise Violation(
                f"scripts/gates/security.sh: no `run_step`, `step` or `begin` for "
                f'"{label}", so the `{family}` family is declared and never run'
            )


def main(argv: list[str]) -> int:
    """Check the corpus and print one line per family."""
    root = Path(__file__).resolve().parent.parent.parent
    if len(argv) > 1:
        root = Path(argv[1]).resolve()
    corpus = root / "fixtures/security"
    if not corpus.is_dir():
        raise CannotRun(f"{corpus} is missing: there is no security corpus to check")
    present = sorted(
        entry.name
        for entry in corpus.iterdir()
        if entry.is_dir() and not entry.name.startswith(".")
    )
    unexpected = sorted(set(present) - set(FAMILIES))
    missing = sorted(set(FAMILIES) - set(present))
    if missing:
        raise Violation(
            f"fixtures/security: the family set is short: {', '.join(missing)}"
        )
    if unexpected:
        raise Violation(
            f"fixtures/security: `{', '.join(unexpected)}` is not one of the five families"
        )
    check_gate_names_the_families(root)
    rows = mutation_rows(root)

    fixtures = 0
    tests = 0
    findings = 0
    for family in FAMILIES:
        directory = corpus / family
        family_fixtures, family_tests = check_family(root, family, directory, rows)
        fixtures += family_fixtures
        tests += family_tests
        finding_count = sum(
            1
            for path in directory.glob("*.json")
            if read_json(path).get("disposition") == "finding"
        )
        findings += finding_count
        print(
            f"  {family:<18}{family_fixtures} fixture(s), {family_tests} test(s), "
            f"{finding_count} finding(s)"
        )
    print(
        f"  {'corpus':<18}{fixtures} fixture(s), {tests} test(s), {findings} finding(s)"
    )
    # A row that names no fixture is the other direction: a matrix entry for a
    # declaration that was deleted, which reads as coverage of nothing.
    declared = {
        f"{family}/{path.stem}"
        for family in FAMILIES
        for path in (corpus / family).glob("*.json")
    }
    stray = sorted(set(rows) - declared)
    if stray:
        raise Violation(
            f"fixtures/security/mutate.sh: `{', '.join(stray)}` names no fixture, so "
            "the matrix measures something the corpus does not declare"
        )
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv))
    except CannotRun as error:
        print(f"CANNOT RUN  {error}", file=sys.stderr)
        sys.exit(2)
    except Violation as error:
        print("FAIL  security fixtures", file=sys.stderr)
        print(f"      {error}", file=sys.stderr)
        sys.exit(1)
