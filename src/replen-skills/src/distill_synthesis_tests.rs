//! Synthesis tests: the validator is the feature, so every test plants a
//! defect a model would plausibly ship.

use crate::replen_testkit::TempDir;

use crate::replen_skills::author::Author;
use crate::replen_skills::catalog::Layers;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The node under synthesis: a helper whose one magic literal is `3`.
fn node() -> CandidateNode {
    CandidateNode::of(
        "scale",
        "def scale(value):\n    adjusted = value * 3\n    return adjusted\n",
    )
}

/// A proposal that generalizes `3` into `scale` and replays one example.
fn proposal() -> Synthesis {
    let mut proposal = Synthesis::package(
        "scaled-value",
        "Scale a value when a caller needs the session's factor.",
    );
    proposal.module = String::from(
        "\
def run(args: dict[str, object]) -> dict[str, object]:
    \"\"\"Scale one value by the caller's factor.\"\"\"
    value = args[\"value\"]
    factor = args[\"scale\"]
    adjusted = value * factor
    return {\"value\": adjusted}
",
    );
    proposal.tests = String::from(
        "\
from scaled_value import run


def test_case_one() -> None:
    assert run({\"value\": 2, \"scale\": 3}) == {\"value\": 6}
",
    );
    proposal.examples = vec![CapturedExample {
        id: String::from("case_one"),
        call: String::from("scale(2)"),
        expected: String::from("6"),
    }];
    proposal.generalizations = vec![Generalization {
        hardcoded: String::from("3"),
        parameter: String::from("scale"),
    }];
    proposal.fixtures = vec![Fixture {
        name: String::from("case_one.json"),
        contents: String::from("{\"call\": \"scale(2)\", \"expected\": 6}\n"),
    }];
    proposal
}

/// A hermetic author: every layer is a directory the test names.
fn author(directory: &TempDir) -> Author {
    let layers = Layers::new().with_workspace(
        directory
            .path()
            .join(crate::replen_skills::catalog::skills_dir()),
    );
    Author::new(directory.path(), layers)
}

#[test]
fn distill_synthesis_generalizes_every_magic_literal() -> TestResult {
    let directory = TempDir::new("distill-synthesis-literal")?;
    let mut proposal = proposal();
    proposal.generalizations.clear();
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("a hardcoded value that stayed hardcoded must be refused");
    };
    assert_eq!(error.code(), "SYNTHESIS_UNGENERALIZED");
    assert!(error.to_string().contains('3'));

    proposal.generalizations = vec![Generalization {
        hardcoded: String::from("3"),
        parameter: String::from("scale"),
    }];
    let outcome = synthesize(&author(&directory), &node(), &proposal)?;
    assert!(matches!(outcome, SynthesisOutcome::Draft(_)));
    Ok(())
}

#[test]
fn distill_synthesis_rejects_a_literal_it_did_not_replace() -> TestResult {
    let directory = TempDir::new("distill-synthesis-not-replaced")?;
    let mut proposal = proposal();
    proposal.module = String::from(
        "\
def run(args: dict[str, object]) -> dict[str, object]:
    value = args[\"value\"]
    adjusted = value * 3
    return {\"value\": adjusted}
",
    );
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("a claimed generalization that is still written must be refused");
    };
    assert_eq!(error.code(), "SYNTHESIS_NOT_REPLACED");
    Ok(())
}

#[test]
fn distill_synthesis_needs_a_test_for_every_captured_example() -> TestResult {
    let directory = TempDir::new("distill-synthesis-untested-example")?;
    let mut proposal = proposal();
    proposal.tests = String::from("def test_something_else() -> None:\n    assert True\n");
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("an example no test replays must be refused");
    };
    assert_eq!(error.code(), "SYNTHESIS_UNTESTED_EXAMPLE");
    assert!(error.to_string().contains("case_one"));
    Ok(())
}

#[test]
fn distill_synthesis_needs_a_captured_example() -> TestResult {
    let directory = TempDir::new("distill-synthesis-no-examples")?;
    let mut proposal = proposal();
    proposal.examples.clear();
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("with no example there is nothing to preserve");
    };
    assert_eq!(error.code(), "SYNTHESIS_NO_EXAMPLES");
    Ok(())
}

#[test]
fn distill_synthesis_validates_the_module_defines_run() -> TestResult {
    let directory = TempDir::new("distill-synthesis-no-tool")?;
    let mut proposal = proposal();
    proposal.module = String::from(
        "\
def other(args: dict[str, object]) -> dict[str, object]:
    return args
",
    );
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("a module without run cannot back [tools.run]");
    };
    assert_eq!(error.code(), "SYNTHESIS_NO_TOOL");
    Ok(())
}

#[test]
fn distill_synthesis_declares_dependencies() -> TestResult {
    let directory = TempDir::new("distill-synthesis-dependency")?;
    let mut proposal = proposal();
    proposal.module = format!("import rapidfuzz\n\n{}", proposal.module);
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("an undeclared third-party import must be refused");
    };
    assert_eq!(error.code(), "SYNTHESIS_DEPENDENCY");
    assert!(error.to_string().contains("rapidfuzz"));

    proposal.requirements = vec![String::from("rapidfuzz==3.0.0")];
    let outcome = synthesize(&author(&directory), &node(), &proposal)?;
    assert!(matches!(outcome, SynthesisOutcome::Draft(_)));
    Ok(())
}

#[test]
fn distill_synthesis_declares_permissions() -> TestResult {
    let directory = TempDir::new("distill-synthesis-permission")?;
    let mut proposal = proposal();
    proposal.permissions = vec![String::from("execute:all")];
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("a capability nobody knows must be refused");
    };
    assert_eq!(error.code(), "SYNTHESIS_PERMISSION");

    proposal.permissions = vec![String::from("network")];
    let outcome = synthesize(&author(&directory), &node(), &proposal)?;
    let SynthesisOutcome::Draft(package) = outcome else {
        panic!("a declared network permission packages");
    };
    let manifest = std::fs::read_to_string(&package.manifest)?;
    assert!(manifest.contains("[permissions]"), "{manifest}");
    assert!(manifest.contains("network = true"), "{manifest}");
    assert!(manifest.contains("pure = false"), "{manifest}");
    Ok(())
}

#[test]
fn distill_synthesis_can_stay_a_session_helper() -> TestResult {
    let directory = TempDir::new("distill-synthesis-helper")?;
    let proposal = Synthesis::session_helper("scale", "it only fits this session's table");
    let outcome = synthesize(&author(&directory), &node(), &proposal)?;
    let SynthesisOutcome::StaySessionHelper { reason } = outcome else {
        panic!("the answer must stay a session helper");
    };
    assert_eq!(reason, "it only fits this session's table");
    assert!(
        !directory
            .path()
            .join(crate::replen_skills::author::drafts_dir())
            .exists(),
        "a session-helper answer writes no draft"
    );
    Ok(())
}

#[test]
fn distill_synthesis_refuses_an_unsafe_fixture_name() -> TestResult {
    let directory = TempDir::new("distill-synthesis-fixture")?;
    let mut proposal = proposal();
    proposal.fixtures = vec![Fixture {
        name: String::from("../escape.json"),
        contents: String::from("{}"),
    }];
    let Err(error) = synthesize(&author(&directory), &node(), &proposal) else {
        panic!("a fixture that escapes the draft must be refused");
    };
    assert_eq!(error.code(), "SYNTHESIS_FIXTURE");
    Ok(())
}

#[test]
fn distill_synthesis_writes_a_valid_draft_package() -> TestResult {
    let directory = TempDir::new("distill-synthesis-package")?;
    let outcome = synthesize(&author(&directory), &node(), &proposal())?;
    let SynthesisOutcome::Draft(package) = outcome else {
        panic!("a clean proposal packages");
    };
    assert!(package.manifest.is_file());
    assert!(package.module.is_file());
    assert!(package.test.is_file());
    assert_eq!(package.fixtures.len(), 1);
    assert!(package.fixtures[0].is_file());

    let author = author(&directory);
    let report = author.validate("scaled-value")?;
    assert!(report.is_clean(), "the draft must validate: {report:?}");
    assert!(author.draft("scaled-value")?.manifest().is_file());
    // The draft is not installed: the catalog's directory is untouched.
    assert!(
        !directory
            .path()
            .join(crate::replen_skills::catalog::skills_dir())
            .join("scaled-value")
            .exists()
    );
    Ok(())
}

/// A fake clean-room verdict, so the mapping is proven without an interpreter.
struct FakeVerdict(bool);

impl Verdict for FakeVerdict {
    fn is_clean(&self) -> bool {
        self.0
    }
}

#[test]
fn distill_clean_room_decides_whether_a_draft_is_tested() {
    assert_eq!(test_state(None::<&FakeVerdict>), TestState::Untested);
    assert_eq!(test_state(Some(&FakeVerdict(true))), TestState::Tested);
    assert_eq!(test_state(Some(&FakeVerdict(false))), TestState::Failed);
}

#[test]
fn distill_tested_reports_a_passing_clean_room_run() -> TestResult {
    // The other direction: the same package with its test asserting the right
    // value must come back `Tested`, so a `tested` that never asks the room -
    // or one that hardcodes the failing answer - is caught by the pair.
    let directory = TempDir::new("distill-tested-passed")?;
    let proposal = proposal();
    let SynthesisOutcome::Draft(package) = synthesize(&author(&directory), &node(), &proposal)?
    else {
        panic!("a package with a passing test is still a valid draft");
    };
    assert!(package.test.is_file());
    assert_eq!(
        tested(
            &author(&directory),
            "scaled-value",
            directory.path().join("room"),
        )?,
        TestState::Tested,
        "a draft whose test passes is tested"
    );
    Ok(())
}

#[test]
fn distill_tested_reports_a_failed_clean_room_run() -> TestResult {
    // A real draft whose test asserts the wrong value: only running the room
    // can tell that apart from the green package, so this proves `tested`
    // wires the room to the state rather than returning a constant.
    let directory = TempDir::new("distill-tested-failed")?;
    let mut proposal = proposal();
    proposal.tests = String::from(
        "\
from scaled_value import run


def test_case_one() -> None:
    assert run({\"value\": 2, \"scale\": 3}) == {\"value\": 7}
",
    );
    let SynthesisOutcome::Draft(package) = synthesize(&author(&directory), &node(), &proposal)?
    else {
        panic!("a package with a failing test is still a valid draft");
    };
    assert!(package.test.is_file());
    assert_eq!(
        tested(
            &author(&directory),
            "scaled-value",
            directory.path().join("room"),
        )?,
        TestState::Failed,
        "a draft whose test fails is not tested"
    );
    Ok(())
}
