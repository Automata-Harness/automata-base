//! The suite's own guards, and the tests that prove they bite.
//!
//! Three claims make this suite worth running, and each is a test here:
//!
//! - it is deterministic: the same suite rendered twice is the same bytes;
//! - a failing case keeps its numbers: a red eval still carries its trace,
//!   its stop reason and its counts;
//! - it is a vector, not a score: the report has one line per eval and no
//!   aggregate, and a suite that names no component is refused.
//!
//! Each of these was proved red by removing the guard and quoting the failure;
//! the probes are in the item's report and in `evals/README.md`.

mod common;

use replen_base::replen_evals::provider::{Call, ModelStep};
use replen_base::replen_evals::scenario::{Eval, Expect, Scenario, Tier};
use replen_base::replen_evals::suite;
use replen_base::replen_testkit::TempWorkspace;

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_suite_is_deterministic() -> Fallible {
    let first = common::run_all(&suite::full())?.render();
    let second = common::run_all(&suite::full())?.render();
    assert_eq!(first, second, "two runs of the same suite disagreed");
    assert_ne!(first, "");
    Ok(())
}

#[test]
fn a_failing_eval_keeps_its_numbers() -> Fallible {
    let scenario = Scenario::new("read once and then run out of room")
        .with_tools(&["fs.read"])
        .with_file("src/marker.txt", "fail")
        .with_script(vec![
            ModelStep::tools(vec![Call::new(
                "c1",
                "fs.read",
                r#"{"path":"src/marker.txt"}"#,
            )]),
            ModelStep::ended(replen_base::replen_provider::TurnEnd::Length),
        ])
        .with_expect(vec![Expect::Stop(
            replen_base::replen_agent::StopReason::Answer,
        )]);
    let eval = Eval::new(
        "deliberately-failing",
        "replen-evals::runner",
        Tier::Fast,
        scenario,
    );
    let workspace = TempWorkspace::empty("deliberately-failing")?;
    let result = replen_base::replen_evals::runner::run(&eval, workspace.root());
    assert!(!result.passed, "the eval was supposed to fail");
    assert_eq!(
        result.outcome.trace.len(),
        1,
        "a failing eval lost its trace"
    );
    assert_eq!(
        result.outcome.stop,
        Some(replen_base::replen_agent::StopReason::Length),
        "a failing eval lost its stop reason"
    );
    assert_eq!(result.outcome.tool_calls, 1);
    assert!(!result.checks.is_empty(), "a failing eval lost its checks");
    Ok(())
}

#[test]
fn validate_refuses_an_eval_that_names_no_component() {
    let scenario = Scenario::new("nothing")
        .with_script(vec![ModelStep::answer("done")])
        .with_expect(vec![Expect::Errored]);
    let eval = Eval::new("nameless", "", Tier::Fast, scenario);
    let problems = suite::validate(&[eval]).err();
    let Some(problems) = problems else {
        panic!("a nameless eval was accepted");
    };
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("names no component")),
        "{problems:?}"
    );
}

#[test]
fn validate_refuses_an_outcome_only_eval() {
    let scenario = Scenario::new("answer only")
        .with_script(vec![ModelStep::answer("note:alpha")])
        .with_expect(vec![Expect::AnsweredWith("note:alpha")]);
    let eval = Eval::new("prose-only", "replen-evals::runner", Tier::Fast, scenario);
    let problems = suite::validate(&[eval]).err();
    let Some(problems) = problems else {
        panic!("an outcome-only eval was accepted");
    };
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("asserts only an outcome")),
        "{problems:?}"
    );
}

#[test]
fn validate_refuses_a_duplicate_id() {
    let scenario = || {
        Scenario::new("nothing")
            .with_script(vec![ModelStep::answer("done")])
            .with_expect(vec![Expect::Turns(1)])
    };
    let first = Eval::new("twice", "replen-evals::runner", Tier::Fast, scenario());
    let second = Eval::new("twice", "replen-evals::runner", Tier::Full, scenario());
    let problems = suite::validate(&[first, second]).err();
    let Some(problems) = problems else {
        panic!("a duplicate id was accepted");
    };
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("appears twice")),
        "{problems:?}"
    );
}

#[test]
fn an_argument_assertion_reads_the_trace() -> Fallible {
    let scenario = |expect: Vec<Expect>| {
        Scenario::new("write the marker")
            .with_tools(&["fs.write"])
            .with_file("src/marker.txt", "fail")
            .with_script(vec![
                ModelStep::tools(vec![Call::new(
                    "c1",
                    "fs.write",
                    r#"{"path":"src/marker.txt","content":"pass"}"#,
                )]),
                ModelStep::answer("done"),
            ])
            .with_expect(expect)
    };
    let run = |expect: Vec<Expect>| {
        let eval = Eval::new(
            "argument-assertion",
            "replen-evals::runner",
            Tier::Fast,
            scenario(expect),
        );
        let workspace = TempWorkspace::empty("argument-assertion")?;
        Ok::<_, Box<dyn std::error::Error>>(replen_base::replen_evals::runner::run(
            &eval,
            workspace.root(),
        ))
    };

    // The call carried `content: pass`, so this passes and says what it read.
    let right = run(vec![Expect::CalledWith {
        tool: "fs.write",
        argument: ("content", "pass"),
    }])?;
    assert!(right.passed, "the argument the call carried was not read");
    assert!(
        right.checks[0].detail.contains("pass"),
        "a passing argument check did not say what it measured: {}",
        right.checks[0].detail
    );

    // The same call did not carry `content: fail`, and the failure names the
    // value it did carry rather than only the verdict.
    let wrong = run(vec![Expect::CalledWith {
        tool: "fs.write",
        argument: ("content", "fail"),
    }])?;
    assert!(!wrong.passed, "a wrong argument was accepted");
    assert!(
        wrong.checks[0].detail.contains("pass"),
        "a failing argument check did not say what was measured: {}",
        wrong.checks[0].detail
    );

    // A value the call did not carry is a failure whether the name is absent or
    // the value differs: the check is about the trace, and a wrong value proves
    // nothing about the argument the eval is named for.
    let missing = run(vec![Expect::CalledWith {
        tool: "fs.write",
        argument: ("path", "src/other.txt"),
    }])?;
    assert!(!missing.passed, "an argument the call never carried passed");
    Ok(())
}

#[test]
fn the_report_is_a_vector_not_a_score() -> Fallible {
    let report = common::run_all(&suite::fast())?;
    let rendered = report.render();
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(
        lines.len(),
        report.len() + 1,
        "a passing report must have a header and one line per eval"
    );
    for line in &lines[1..] {
        assert!(
            line.starts_with("ok  ") || line.starts_with("FAIL"),
            "an eval line is not a verdict: {line}"
        );
    }
    assert!(
        !rendered.to_lowercase().contains("score"),
        "the report grew a score"
    );
    assert_eq!(report.passed(), report.len());
    Ok(())
}
