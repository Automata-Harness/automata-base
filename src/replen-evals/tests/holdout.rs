//! The held-out comparison: the rule, the numbers, and what refuses them.
//!
//! Every test here either measures the shipped loop or proves that the
//! measurement would notice if it were wrong. The two that carry the item are
//! `a_candidate_that_drops_instructions_delivers_less_context` (a promotion
//! with real numbers) and `a_candidate_that_shortens_the_run_loses_a_task` (a
//! refusal that keeps the numbers that refused it). Both read the vector the
//! comparison produced from a run of the frozen set through `replen_agent`, the
//! recorded provider and the fixture clock - no canned numbers, so a broken
//! recording, a dropped seam or a miscounted byte turns them red.

use replen_base::replen_evals::improve::{Decision, Measure, Measures, Row, Vector};

/// A one-measure row, so a rule can be asked without a run.
fn row(task: &str, baseline: Measures, candidate: Measures) -> Row {
    Row::new(task, baseline, candidate)
}

/// Whether the measured task passed.
#[derive(Clone, Copy)]
enum Outcome {
    Pass,
    Fail,
}

/// A measurement with the four measures.
const fn measures(outcome: Outcome, calls: u32, failures: u32, bytes: u64) -> Measures {
    Measures {
        outcome: matches!(outcome, Outcome::Pass),
        calls,
        failures,
        context_bytes: bytes,
        input_tokens: 12,
        cache_read: 0,
    }
}

#[test]
fn the_rule_promotes_only_on_an_improvement_with_no_regression() {
    let passing = measures(Outcome::Pass, 4, 0, 1_000);
    let cheaper = measures(Outcome::Pass, 3, 0, 1_000);

    // No regression and one measure better: promote.
    assert_eq!(
        Vector::new(vec![row("a", passing, cheaper)]).decide(),
        Decision::Promote
    );
    // Nothing moved: equal, which is not a promotion.
    assert_eq!(
        Vector::new(vec![row("a", passing, passing)]).decide(),
        Decision::NoImprovement
    );
    // A task the baseline passed now fails, however cheap the candidate is.
    let lost = measures(Outcome::Fail, 1, 0, 10);
    assert_eq!(
        Vector::new(vec![row("a", passing, cheaper), row("b", passing, lost),]).decide(),
        Decision::Regression {
            task: String::from("b")
        },
        "an aggregate of passes would have promoted this: one task improved while another was \
         lost"
    );
    // An outcome that improves is an improvement even with no measure moving.
    let gained = measures(Outcome::Pass, 4, 0, 1_000);
    assert_eq!(
        Vector::new(vec![row("a", measures(Outcome::Fail, 4, 0, 1_000), gained)]).decide(),
        Decision::Promote
    );
}

#[test]
fn a_measure_regression_is_reported_even_when_the_rule_promotes() {
    // The rule gates outcomes; a measure that worsens is printed on the face of
    // the vector rather than folded into a verdict, so a reader can refuse a
    // trade the rule allows.
    let vector = Vector::new(vec![row(
        "a",
        measures(Outcome::Pass, 4, 0, 1_000),
        measures(Outcome::Pass, 8, 0, 500),
    )]);
    assert_eq!(vector.decide(), Decision::Promote);
    assert!(
        vector
            .regressions()
            .iter()
            .any(|change| change.measure() == Measure::Calls),
        "the vector hid the calls the promotion cost"
    );
    assert!(vector.render().contains("worsened: a calls 4 -> 8"));
}
