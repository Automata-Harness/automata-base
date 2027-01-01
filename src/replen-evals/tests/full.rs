//! The full suite: every eval, the nightly run.
//!
//! This is the mock half, like the fast tier, and it is the evidence the item
//! names: the whole suite, a vector report, under five minutes. The report is
//! printed so a reader sees the vector even when every eval passes; the
//! assertions are on the vector, not on the text.

mod common;

use std::time::{Duration, Instant};

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_full_suite_passes_in_under_five_minutes() -> Fallible {
    let started = Instant::now();
    let report = common::run_all(&replen_base::replen_evals::suite::full())?;
    let elapsed = started.elapsed();
    println!("{}", report.render());
    println!("{} eval(s) in {} ms", report.len(), elapsed.as_millis());
    assert!(report.all_passed(), "{}", report.render());
    // The count is the catalogue's, not a literal: the catalogue test already
    // proves the file is what `catalogue::render(&suite::full())` produces, so
    // its line count is the suite's size. Adding an eval is then one edit to the
    // suite and one to the catalogue, and no third place to forget.
    let expected =
        replen_base::replen_evals::catalogue::render(&replen_base::replen_evals::suite::full())
            .lines()
            .count();
    assert_eq!(
        report.len(),
        expected,
        "the suite ran {} eval(s) and the catalogue records {expected}",
        report.len()
    );
    assert!(
        elapsed < Duration::from_mins(5),
        "the full suite took {} ms",
        elapsed.as_millis()
    );
    Ok(())
}
