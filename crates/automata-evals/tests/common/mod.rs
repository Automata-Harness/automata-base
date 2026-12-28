//! Shared wiring for the eval tests.
//!
//! One helper, because the three test files must run the suite the same way:
//! each eval gets a fresh [`TempWorkspace`], and the result is collected into a
//! [`Report`] rather than asserted one test at a time. A per-eval `#[test]` would
//! let one eval's panic hide the rest; a report shows every failure at once.

#![allow(dead_code)]

use std::error::Error;

use automata_evals::report::Report;
use automata_evals::runner;
use automata_evals::scenario::Eval;
use automata_testkit::TempWorkspace;

/// Run `evals`, one fresh workspace each, and collect the report.
///
/// # Errors
///
/// A workspace that cannot be created, which is a broken host rather than a
/// broken eval: the suite itself never fails here.
pub fn run_all(evals: &[Eval]) -> Result<Report, Box<dyn Error>> {
    let mut results = Vec::with_capacity(evals.len());
    for eval in evals {
        let workspace = TempWorkspace::empty(eval.id)?;
        results.push(runner::run(eval, workspace.root()));
    }
    Ok(Report::new(results))
}
