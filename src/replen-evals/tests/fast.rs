//! The fast tier: the subset that runs on every commit.
//!
//! This is the mock half. It plays a recorded transcript through the real
//! adapter and the real turn loop, and it asserts that the fast tier passes in
//! under five seconds. A fast tier that creeps past the bound is a tier that
//! stops being run, so the bound is a test rather than a hope.

mod common;

use std::time::{Duration, Instant};

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_fast_tier_passes_in_under_five_seconds() -> Fallible {
    let started = Instant::now();
    let report = common::run_all(&replen_base::replen_evals::suite::fast())?;
    let elapsed = started.elapsed();
    assert!(report.all_passed(), "{}", report.render());
    assert_eq!(
        report.len(),
        replen_base::replen_evals::suite::fast().len(),
        "a result went missing"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the fast tier took {} ms",
        elapsed.as_millis()
    );
    Ok(())
}

#[test]
fn every_fast_eval_is_also_in_the_full_tier() -> Fallible {
    let full = replen_base::replen_evals::suite::full();
    for eval in replen_base::replen_evals::suite::fast() {
        assert!(
            full.iter().any(|candidate| candidate.id == eval.id),
            "`{}` is fast but not full",
            eval.id
        );
    }
    assert!(
        full.len() > replen_base::replen_evals::suite::fast().len(),
        "the full tier adds nothing to the fast one"
    );
    Ok(())
}
