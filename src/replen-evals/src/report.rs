//! The report: a vector of eval results, never a score.
//!
//! `SPEC.md` section 12 asks a gate for a pass or a fail, and a suite of
//! behavioural evals cannot honestly answer that with one number. A composite
//! score lets a broken eval hide behind the green ones, and it is gamed by
//! deleting the case that fails: the score barely moves. So
//! [`Report`] is a list, one [`EvalResult`] per eval, and each result carries
//! its own [`Check`]s and its own [`crate::replen_evals::runner::Outcome`].
//!
//! # A failing case keeps its numbers
//!
//! [`EvalResult::outcome`] is populated on every path, including a failure: the
//! trace, the stop reason, the request count and the workspace snapshot are
//! what a reader needs to understand a red eval. The result type has no way to
//! drop them, and `tests/guards.rs` asserts that a deliberately failing eval
//! still carries its trace.
//!
//! # Render is deterministic
//!
//! [`Report::render`] prints ids, tiers, components and verdicts, and nothing
//! that depends on the host: no elapsed wall time, no workspace path, no
//! address. Two runs of the same suite therefore render the same bytes, which
//! is what `tests/guards.rs` compares.

use core::fmt;
use core::fmt::Write as _;

use crate::replen_evals::runner::Outcome;
use crate::replen_evals::scenario::Tier;

/// One expectation, and what the run did about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// What the eval expected, in words.
    pub label: String,
    /// Whether the run did it.
    pub passed: bool,
    /// What was measured.
    pub detail: String,
}

/// One eval's result: its identity, its verdict, its checks and its numbers.
#[derive(Clone, Debug)]
pub struct EvalResult {
    /// The eval's id.
    pub id: &'static str,
    /// The component it guards.
    pub component: &'static str,
    /// The tier it runs in.
    pub tier: Tier,
    /// Whether every check passed.
    pub passed: bool,
    /// One check per expectation.
    pub checks: Vec<Check>,
    /// What the run did, kept on failure.
    pub outcome: Outcome,
}

impl EvalResult {
    /// The checks that failed.
    pub fn failures(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| !check.passed)
    }
}

/// Every eval's result, in the order the suite ran them.
#[derive(Clone, Debug, Default)]
pub struct Report {
    results: Vec<EvalResult>,
}

impl Report {
    /// A report over `results`.
    #[must_use]
    pub const fn new(results: Vec<EvalResult>) -> Self {
        Self { results }
    }

    /// The results, in order.
    #[must_use]
    pub fn results(&self) -> &[EvalResult] {
        &self.results
    }

    /// How many evals ran.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.results.len()
    }

    /// Whether no eval ran.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.results.is_empty()
    }

    /// How many passed.
    #[must_use]
    pub fn passed(&self) -> usize {
        self.results.iter().filter(|result| result.passed).count()
    }

    /// Whether every eval passed.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        !self.results.is_empty() && self.passed() == self.results.len()
    }

    /// The results that failed.
    pub fn failures(&self) -> impl Iterator<Item = &EvalResult> {
        self.results.iter().filter(|result| !result.passed)
    }

    /// The vector, as a report a reader can paste into a review.
    ///
    /// One line per eval; a failing eval's line is followed by one line per
    /// failed check with what was measured. Deterministic: see the module
    /// documentation.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = format!(
            "vector {} eval(s): {} pass, {} fail\n",
            self.len(),
            self.passed(),
            self.len() - self.passed()
        );
        for result in &self.results {
            let _ = writeln!(
                text,
                "{} {:>4}  {:<22} {}",
                if result.passed { "ok  " } else { "FAIL" },
                result.tier.label(),
                result.component,
                result.id
            );
            for check in result.failures() {
                let _ = writeln!(text, "      - {}: {}", check.label, check.detail);
            }
        }
        text
    }
}

impl fmt::Display for Report {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.render())
    }
}
