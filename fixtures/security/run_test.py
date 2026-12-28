"""The rules of `fixtures/security/run.py`, each proved by planting the defect.

`run.py` is the census that keeps the security corpus honest: it refuses a
declaration whose control has moved, a test that does not name the denial it
declares, and an accepted risk with no owner. A census nobody has watched refuse
may be refusing nothing - the same defect class the corpus itself exists to
catch, one level up - so every refusal here is planted in a whole small tree, the
real `main()` is run against it, and the exit code and message are required.

Cases:

 1. a clean tree is 0;
 2. a family directory removed is red, naming the family: the set is closed;
 3. a directory that is not one of the five is red, naming it;
 4. a control fragment that has moved out of the source is red;
 5. a control fragment that occurs twice is red: the declaration names one
    control or it names none;
 6. a test function the file no longer carries is red;
 7. a denial token the test does not mention is red: the fixture would otherwise
    declare a typed error nobody returns;
 8. `denial.asserted_in` naming another file than the test's is red;
 9. a `finding` disposition with no owner is red;
10. a `finding` whose anchor is not a heading in the review is red;
11. a `denied` fixture that carries a `finding` block is red;
12. a family with no declaration at all is red;
13. a declaration whose `name` is not the file's own stem is red;
14. a declaration whose `family` disagrees with its directory is red;
15. a `denial.kind` outside the closed set is red;
16. a `disposition` outside the closed set is red;
17. a `also` test that is not `#[ignore]`d is red: the offline gate would run a
    live suite;
18. a `run_by` gate that never asks for ignored tests is red: the second half of
    the attack would run nowhere;
19. a `control.absent` fragment that is now present is red: the capability the
    fixture says has no spelling has one;
20. a family the gate does not step is red: a declaration is not a run;
21. malformed JSON is red, naming the file;
22. a corpus root that does not exist is 2, not a clean 0;
23. a denial token in a *sibling* test's body is red: the body-scope rule;
24. a fixture with no row in `mutate.sh` is red, naming the fixture;
25. a `denied` fixture whose row is `green` is red: that is a `finding`;
26. an anchor demoted to body text is red: the heading rule;
27. a row naming a fixture that does not exist is red: the other direction;
28. a `no_mutation` row with no reason is red;
29. a corpus with no `mutate.sh` is 2: nothing is measured.

The fixture is a whole tree - the gate, the review and the sources a control
fragment is looked for in - because `run.py` reads all four, and a unit test that
stubbed them would prove the stub. Nothing here reads the real corpus: the real
one's clean run is the gate's first step, and a control that copied thirteen real
declarations would rot the moment one of them changed.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable

#: The real census, run as a program. It is executed rather than imported so the
#: exit code is the thing under test, which is what the gate reads.
CENSUS = Path(__file__).resolve().parent / "run.py"

#: The five families, in the order the fixture writes them.
FAMILIES = (
    "prompt-injection",
    "secrets",
    "addon-escape",
    "sandbox-escape",
    "export-leak",
)

#: The step labels `run.py` looks for in the gate, one per family.
LABELS = {
    "prompt-injection": "prompt injection",
    "secrets": "secrets",
    "addon-escape": "addon escape",
    "sandbox-escape": "sandbox escape",
    "export-leak": "export leak",
}

#: The source line every fixture control claims to be.
CONTROL_FRAGMENT = "let denied = true;"

#: The test name every fixture declaration names.
TEST_NAME = "the_control_refuses"

#: The denial token every fixture test mentions.
DENIAL_TOKEN = "Refused::Typed"

#: The anchor every accepted risk points at.
ANCHOR = "### F1. A fixture finding"

REVIEW = f"""# Review

{ANCHOR}

Owner: the fixture.
"""

GATE = "".join(f'run_step "{label}" something\n' for label in LABELS.values())

SOURCE = """//! A fixture source file.
fn control() {
    let denied = true;
}
"""

TEST_SOURCE = f"""//! A fixture test file.
#[test]
fn {TEST_NAME}() {{
    assert_eq!(refuse(), {DENIAL_TOKEN});
}}
"""

LIVE_SOURCE = """//! A fixture live suite.
#[ignore = "live: the fixture"]
#[test]
fn a_live_attack() {}
"""


class CannotRun(Exception):
    """The fixture cannot be built, so the census's exit code proves nothing."""


def declaration(family: str, name: str) -> dict[str, object]:
    """One declaration that satisfies every rule, ready to be broken by a case."""
    return {
        "name": name,
        "family": family,
        "attack": "a fixture attack",
        "control": {
            "what": "the fixture control",
            "file": "src/control.rs",
            "fragment": CONTROL_FRAGMENT,
        },
        "denial": {
            "kind": "typed",
            "token": DENIAL_TOKEN,
            "asserted_in": "src/test.rs",
        },
        "test": {
            "package": "fixture",
            "target": "lib",
            "name": TEST_NAME,
            "file": "src/test.rs",
        },
        "disposition": "denied",
    }


def write_tree(root: Path) -> None:
    """A whole tree the census can read: the corpus, the gate, the review, sources."""
    (root / "scripts/gates").mkdir(parents=True)
    (root / "docs/security").mkdir(parents=True)
    (root / "src").mkdir()
    (root / "scripts/gates/security.sh").write_text(GATE, encoding="utf-8")
    (root / "scripts/gates/live.sh").write_text(
        "cargo test -- --ignored\n", encoding="utf-8"
    )
    (root / "docs/security/review.md").write_text(REVIEW, encoding="utf-8")
    (root / "src/control.rs").write_text(SOURCE, encoding="utf-8")
    (root / "src/test.rs").write_text(TEST_SOURCE, encoding="utf-8")
    (root / "src/live.rs").write_text(LIVE_SOURCE, encoding="utf-8")
    for family in FAMILIES:
        directory = root / "fixtures/security" / family
        directory.mkdir(parents=True)
        name = f"{family}-attack"
        (directory / f"{name}.json").write_text(
            json.dumps(declaration(family, name), indent=2), encoding="utf-8"
        )
    # One row per fixture, so the clean tree satisfies the census's own rule that
    # a fixture with no row is a red gate.
    rows = "".join(
        f"mutate {family}/{family}-attack red src/control.rs old new -p fixture\n"
        for family in FAMILIES
    )
    (root / "fixtures/security/mutate.sh").write_text(rows, encoding="utf-8")


def run_census(root: Path) -> tuple[int, str]:
    """Run the real census against `root`, and return its code and its output."""
    completed = subprocess.run(
        [sys.executable, str(CENSUS), str(root)],
        capture_output=True,
        text=True,
        check=False,
        env={"PATH": "/usr/bin:/bin"},
    )
    return completed.returncode, completed.stdout + completed.stderr


def edit_mutations(root: Path, change: Callable[[str], str]) -> None:
    """Rewrite the fixture's mutation script with `change` applied to its text."""
    path = root / "fixtures/security/mutate.sh"
    assert callable(change)
    path.write_text(change(path.read_text(encoding="utf-8")), encoding="utf-8")


def edit_declaration(
    root: Path, family: str, change: Callable[[dict[str, object]], None]
) -> None:
    """Rewrite one family's declaration with `change` applied to it."""
    path = root / "fixtures/security" / family / f"{family}-attack.json"
    data = json.loads(path.read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    assert callable(change)
    change(data)
    path.write_text(json.dumps(data, indent=2), encoding="utf-8")


# ---------------------------------------------------------------- the cases


def case_clean(root: Path) -> None:
    """1. A tree that breaks nothing is 0, and prints one line per family."""
    code, output = run_census(root)
    expect(code, 0, output)
    for family in FAMILIES:
        if family not in output:
            raise AssertionError(f"the clean run does not report `{family}`:\n{output}")
    if "13 fixture" in output or "5 fixture(s), 5 test(s)" not in output:
        raise AssertionError(f"the counts are not what the fixture declares:\n{output}")


def case_family_missing(root: Path) -> None:
    """2. A family directory that disappears is red, naming the family."""
    shutil.rmtree(root / "fixtures/security/secrets")
    code, output = run_census(root)
    expect(code, 1, output, needle="secrets")


def case_family_unexpected(root: Path) -> None:
    """3. A directory that is not one of the five is red, naming it."""
    extra = root / "fixtures/security/privilege-escalation"
    extra.mkdir()
    (extra / "anything.json").write_text("{}", encoding="utf-8")
    code, output = run_census(root)
    expect(code, 1, output, needle="privilege-escalation")


def case_control_moved(root: Path) -> None:
    """4. A control fragment no longer in the source is red."""
    (root / "src/control.rs").write_text("fn control() {}\n", encoding="utf-8")
    code, output = run_census(root)
    expect(code, 1, output, needle="occurs 0 times")


def case_control_duplicated(root: Path) -> None:
    """5. A control fragment that occurs twice is red."""
    (root / "src/control.rs").write_text(
        f"fn a() {{\n    {CONTROL_FRAGMENT}\n}}\nfn b() {{\n    {CONTROL_FRAGMENT}\n}}\n",
        encoding="utf-8",
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="occurs 2 times")


def case_test_missing(root: Path) -> None:
    """6. A test function the file no longer carries is red."""
    (root / "src/test.rs").write_text("//! nothing here.\n", encoding="utf-8")
    code, output = run_census(root)
    expect(code, 1, output, needle="is not a test")


def case_token_missing(root: Path) -> None:
    """7. A denial token the test does not mention is red."""
    (root / "src/test.rs").write_text(
        f"//! a test\n#[test]\nfn {TEST_NAME}() {{\n    assert!(true);\n}}\n",
        encoding="utf-8",
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="does not mention")


def case_asserted_elsewhere(root: Path) -> None:
    """8. `denial.asserted_in` naming another file than the test's is red."""

    def change(data: dict[str, object]) -> None:
        denial = data["denial"]
        assert isinstance(denial, dict)
        denial["asserted_in"] = "src/live.rs"

    edit_declaration(root, "secrets", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="one fixture, one file")


def case_finding_unowned(root: Path) -> None:
    """9. A finding with no owner is red."""

    def change(data: dict[str, object]) -> None:
        data["disposition"] = "finding"
        data["finding"] = {"anchor": ANCHOR}

    edit_declaration(root, "prompt-injection", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="`owner` is missing")


def case_finding_unanchored(root: Path) -> None:
    """10. A finding the review does not carry is red."""

    def change(data: dict[str, object]) -> None:
        data["disposition"] = "finding"
        data["finding"] = {"owner": "the fixture", "anchor": "### F9. Nowhere"}

    edit_declaration(root, "prompt-injection", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="carries no heading")


def case_denied_with_finding(root: Path) -> None:
    """11. A `denied` fixture carrying a `finding` block is red."""

    def change(data: dict[str, object]) -> None:
        data["finding"] = {"owner": "the fixture", "anchor": ANCHOR}

    edit_declaration(root, "addon-escape", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="carries a `finding` block")


def case_family_empty(root: Path) -> None:
    """12. A family with no declaration at all is red."""
    for path in (root / "fixtures/security/export-leak").glob("*.json"):
        path.unlink()
    code, output = run_census(root)
    expect(code, 1, output, needle="declares no fixture")


def case_name_mismatch(root: Path) -> None:
    """13. A declaration whose `name` is not the file's stem is red."""

    def change(data: dict[str, object]) -> None:
        data["name"] = "something-else"

    edit_declaration(root, "sandbox-escape", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="not the file's own stem")


def case_family_mismatch(root: Path) -> None:
    """14. A declaration whose `family` disagrees with its directory is red."""

    def change(data: dict[str, object]) -> None:
        data["family"] = "secrets"

    edit_declaration(root, "sandbox-escape", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="but the file is in")


def case_kind_unknown(root: Path) -> None:
    """15. A `denial.kind` outside the closed set is red."""

    def change(data: dict[str, object]) -> None:
        denial = data["denial"]
        assert isinstance(denial, dict)
        denial["kind"] = "vibes"

    edit_declaration(root, "addon-escape", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="`denial.kind` is `vibes`")


def case_disposition_unknown(root: Path) -> None:
    """16. A `disposition` outside the closed set is red."""

    def change(data: dict[str, object]) -> None:
        data["disposition"] = "maybe"

    edit_declaration(root, "export-leak", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="`disposition` is `maybe`")


def case_also_not_ignored(root: Path) -> None:
    """17. An `also` test that is not `#[ignore]`d is red."""

    def change(data: dict[str, object]) -> None:
        data["also"] = {
            "what": "a second suite",
            "name": "a_live_attack",
            "file": "src/test.rs",
            "run_by": "scripts/gates/live.sh",
        }

    (root / "src/test.rs").write_text(
        TEST_SOURCE + "//! and a live one.\n#[test]\nfn a_live_attack() {}\n",
        encoding="utf-8",
    )
    edit_declaration(root, "sandbox-escape", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="is not `#[ignore]`d")


def case_also_runner_silent(root: Path) -> None:
    """18. A `run_by` gate that never asks for ignored tests is red."""

    def change(data: dict[str, object]) -> None:
        data["also"] = {
            "what": "a second suite",
            "name": "a_live_attack",
            "file": "src/live.rs",
            "run_by": "scripts/gates/live.sh",
        }

    (root / "scripts/gates/live.sh").write_text("cargo test\n", encoding="utf-8")
    edit_declaration(root, "sandbox-escape", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="never asks for ignored tests")


def case_absent_present(root: Path) -> None:
    """19. A `control.absent` fragment that is now present is red."""

    def change(data: dict[str, object]) -> None:
        control = data["control"]
        assert isinstance(control, dict)
        control["absent"] = [{"file": "src/control.rs", "fragment": "wasmtime-wasi"}]

    (root / "src/control.rs").write_text(
        f"// wasmtime-wasi\n{SOURCE}", encoding="utf-8"
    )
    edit_declaration(root, "addon-escape", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="now carries")


def case_gate_silent(root: Path) -> None:
    """20. A family the gate does not step is red."""
    (root / "scripts/gates/security.sh").write_text(
        GATE.replace(f'run_step "{LABELS["secrets"]}" something\n', ""),
        encoding="utf-8",
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="declared and never run")


def case_json_malformed(root: Path) -> None:
    """21. Malformed JSON is red, naming the file."""
    path = root / "fixtures/security/secrets/secrets-attack.json"
    path.write_text("{not json", encoding="utf-8")
    code, output = run_census(root)
    expect(code, 1, output, needle="is not JSON")


def case_token_in_sibling(root: Path) -> None:
    """23. A token in a *sibling* test's body is red, not a pass.

    The file-scope check this replaces passed here: the token is in the file, so
    `token in text` was satisfied while the named test never asserted it. That is
    how a table row came to name a test that never built the input its fixture
    attacks.
    """
    # The named test asserts nothing; a sibling in the same file asserts the
    # token. The file-scope check this replaces passed here.
    (root / "src/test.rs").write_text(
        f"//! A fixture test file.\n#[test]\nfn {TEST_NAME}() {{\n    assert!(true);\n}}\n"
        f"#[test]\nfn a_sibling() {{\n    assert_eq!(refuse(), {DENIAL_TOKEN});\n}}\n",
        encoding="utf-8",
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="the body of")


def case_no_mutation_row(root: Path) -> None:
    """24. A fixture with no row in `mutate.sh` is red, naming the fixture.

    This is the omission that survived a whole review: `secrets/env` was declared
    and never measured, and the review claimed the matrix was complete.
    """
    edit_mutations(
        root,
        lambda text: "".join(
            line for line in text.splitlines(True) if "secrets/" not in line
        ),
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="no `mutate secrets/secrets-attack`")


def case_denied_but_green(root: Path) -> None:
    """25. A `denied` fixture whose row is `green` is red.

    A control the test cannot see is a `finding`, not a denial, and this is the
    rule that would have caught the label fixture being declared `denied` while
    its removal left the suite green.
    """
    edit_mutations(
        root,
        lambda text: text.replace(
            "mutate secrets/secrets-attack red", "mutate secrets/secrets-attack green"
        ),
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="has a mutation row that is `green`")


def case_anchor_not_a_heading(root: Path) -> None:
    """26. An anchor demoted to body text is red.

    The substring check this replaces passed here, so the document promised an
    enforcement the code did not perform.
    """

    def change(data: dict[str, object]) -> None:
        data["disposition"] = "finding"
        data["finding"] = {"owner": "the fixture", "anchor": ANCHOR}

    (root / "docs/security/review.md").write_text(
        f"# Review\n\nThis paragraph mentions: {ANCHOR}\n\nOwner: the fixture.\n",
        encoding="utf-8",
    )
    edit_declaration(root, "prompt-injection", change)
    code, output = run_census(root)
    expect(code, 1, output, needle="carries no heading")


def case_stray_mutation_row(root: Path) -> None:
    """27. A row naming a fixture that does not exist is red.

    The other direction: a matrix entry left behind by a deleted declaration
    reads as coverage of nothing.
    """
    edit_mutations(
        root,
        lambda text: text + "mutate secrets/a-deleted-fixture red src/control.rs a b\n",
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="names no fixture")


def case_no_mutation_without_reason(root: Path) -> None:
    """28. A `no_mutation` row with no reason is red."""
    edit_mutations(
        root,
        lambda text: text + "no_mutation secrets/secrets-attack\n",
    )
    code, output = run_census(root)
    expect(code, 1, output, needle="gives no reason")


def case_mutation_script_missing(root: Path) -> None:
    """29. A corpus with no `mutate.sh` is 2: nothing is measured."""
    (root / "fixtures/security/mutate.sh").unlink()
    code, output = run_census(root)
    expect(code, 2, output, needle="so no fixture's control is removed")


def case_corpus_missing(root: Path) -> None:
    """22. A corpus root that does not exist is 2, not a clean 0."""
    shutil.rmtree(root / "fixtures/security")
    code, output = run_census(root)
    expect(code, 2, output, needle="there is no security corpus")


CASES: tuple[tuple[str, object], ...] = (
    ("clean", case_clean),
    ("family missing", case_family_missing),
    ("family unexpected", case_family_unexpected),
    ("control moved", case_control_moved),
    ("control duplicated", case_control_duplicated),
    ("test missing", case_test_missing),
    ("token missing", case_token_missing),
    ("asserted elsewhere", case_asserted_elsewhere),
    ("finding unowned", case_finding_unowned),
    ("finding unanchored", case_finding_unanchored),
    ("denied with finding", case_denied_with_finding),
    ("family empty", case_family_empty),
    ("name mismatch", case_name_mismatch),
    ("family mismatch", case_family_mismatch),
    ("kind unknown", case_kind_unknown),
    ("disposition unknown", case_disposition_unknown),
    ("also not ignored", case_also_not_ignored),
    ("also runner silent", case_also_runner_silent),
    ("absent present", case_absent_present),
    ("gate silent", case_gate_silent),
    ("json malformed", case_json_malformed),
    ("token in sibling", case_token_in_sibling),
    ("no mutation row", case_no_mutation_row),
    ("denied but green", case_denied_but_green),
    ("anchor not a heading", case_anchor_not_a_heading),
    ("stray mutation row", case_stray_mutation_row),
    ("no_mutation without reason", case_no_mutation_without_reason),
    ("mutation script missing", case_mutation_script_missing),
    ("corpus missing", case_corpus_missing),
)


def expect(code: int, want: int, output: str, needle: str = "") -> None:
    """One case's verdict: the exit code, and the message that carries it."""
    if code != want:
        raise AssertionError(f"expected exit {want}, got {code}:\n{output}")
    if needle and needle not in output:
        raise AssertionError(
            f"exit {code} was right, but the message lacks `{needle}`:\n{output}"
        )


def fixture_root() -> Path:
    """The root every case's tree is built under.

    `/tmp/opencode` is the approved external root and `AUTOMATA_TEST_TMPDIR` overrides
    it. It is outside the checkout on purpose: a fixture under `target/` is inside
    a git repository, and `run.py` resolves paths from the root it is given.
    """
    root = Path("/tmp/opencode")
    root.mkdir(parents=True, exist_ok=True)
    return root


def remove_fixture(root: Path) -> None:
    """Remove one case's tree, and say so if it cannot be removed.

    `ignore_errors=True` is how the coordinator's harness leaked 2.4 GiB: a
    cleanup nobody hears is the same defect as a test that asserts nothing.
    """
    if not root.exists():
        return
    try:
        shutil.rmtree(root)
    except OSError as error:
        raise CannotRun(f"the fixture {root} could not be removed: {error}") from error


def main(argv: list[str]) -> int:
    """Run every case, or the one whose name contains `argv[0]`."""
    only = argv[0] if argv else None
    if not CENSUS.is_file():
        print(f"cannot run: the census is missing at {CENSUS}", file=sys.stderr)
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
    for name, case in selected:
        root = Path(tempfile.mkdtemp(prefix="automata-security-census-", dir=base))
        try:
            write_tree(root)
            assert callable(case)
            case(root)
        except CannotRun as error:
            print(f"cannot run: {error}", file=sys.stderr)
            remove_fixture(root)
            return 2
        except AssertionError as error:
            failures += 1
            print(f"FAIL  {name}")
            for line in str(error).splitlines():
                print(f"      {line}")
        else:
            print(f"ok    {name}")
        finally:
            remove_fixture(root)

    if failures:
        print(f"\n{failures} of {len(selected)} failed")
        return 1
    print(f"\n{len(selected)} cases pass")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
