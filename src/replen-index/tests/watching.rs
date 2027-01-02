//! The watcher, exercised against a real filesystem.
//!
//! # No sleep, anywhere
//!
//! A watcher test that sleeps is a test that guesses how long the platform takes
//! to deliver an event, and a test that polls is a second implementation of the
//! thing under test. Neither appears here. The waiting is
//! [`Watcher::next_batch`], which parks the thread in a channel until a batch
//! arrives or a deadline the test chose expires - so the failure mode is a
//! deadline named in the assertion message ("a debounced batch for src/a.rs
//! within ten seconds") rather than a hang.
//!
//! # What the coalescing proof is worth
//!
//! Five hundred writes to one file are not five hundred work units. The
//! debouncer holds the burst for its window and the coalescer keeps one unit per
//! file, so what arrives is a handful of batches each holding one unit.
//!
//! **The count bound in that test is a smoke check, and it cannot fail from a
//! `Coalescer` defect.** Measured, the count is 1: `notify-debouncer-full`
//! alone collapses per path inside one 250 ms window, so the coalescer is handed
//! one event per path and a `Coalescer` that kept a unit per event would still
//! pass. The real guards are the two unit tests in `watch.rs`, which push into
//! `Coalescer` directly and assert `len()` and `dropped()` against the cap with
//! no debouncer in front of them. What this file proves is the path: an event
//! becomes a unit naming the right file and project, and nothing multiplies on
//! the way.

#[path = "common/watching.rs"]
mod common;

use std::time::Duration;

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_index::{WatchSettings, Watcher, WorkUnit};

use common::{Fixture, RootFixture, TestResult};

/// How long a test waits for the watcher to report something.
///
/// Ten seconds is not a timing assertion: it is the deadline after which a
/// missing event is a failure rather than a slower machine.
const WAIT: Duration = Duration::from_secs(10);

/// How long the test waits for silence before deciding the burst is over.
///
/// Longer than the debounce window, so a batch still being assembled is not
/// mistaken for a quiet watcher.
const QUIET: Duration = Duration::from_millis(750);

#[test]
fn a_storm_of_writes_is_coalesced_into_bounded_units() -> TestResult {
    let fixture = Fixture::with(&[("src/a.rs", "sym a\n")])?;
    let watcher = Watcher::start(&fixture.registry, &WatchSettings::default())?;

    // Five hundred saves of one file, as fast as the test can make them.
    for index in 0..500 {
        fixture.write("src/a.rs", &format!("sym a\nsym s{index}\n"))?;
    }

    let mut units = Vec::new();
    let mut deadline = WAIT;
    while let Some(batch) = watcher.next_batch(deadline) {
        units.extend(batch.units().iter().cloned());
        deadline = QUIET;
    }
    watcher.stop();

    assert!(
        !units.is_empty(),
        "the watcher reported the writes within {WAIT:?}"
    );
    assert!(
        units
            .iter()
            .all(|unit| unit.key().path() == "src/a.rs" && unit.key().project().as_str() == "core"),
        "every unit names the file that changed: {units:?}"
    );
    assert!(
        units.len() <= 32,
        "500 writes for one file produced {} work units, which is more than the debouncer's \
         own window can explain. This is a smoke check: the guards on the coalescer's cap are \
         its unit tests in watch.rs",
        units.len()
    );
    Ok(())
}

#[test]
fn a_file_in_a_nested_project_belongs_to_the_inner_project() -> TestResult {
    let fixture = Fixture::with(&[("src/a.rs", "sym a\n")])?;
    let watcher = Watcher::start(&fixture.registry, &WatchSettings::default())?;

    fixture.write("inner/src/inner.rs", "sym inner\n")?;

    let mut units = Vec::new();
    let mut deadline = WAIT;
    while let Some(batch) = watcher.next_batch(deadline) {
        units.extend(batch.units().iter().cloned());
        deadline = QUIET;
    }
    watcher.stop();

    assert!(
        !units.is_empty(),
        "the watcher reported the write within {WAIT:?}"
    );
    assert!(
        units.iter().all(|unit| {
            unit.key().project().as_str() == "inner" && unit.key().path() == "src/inner.rs"
        }),
        "the inner project owns the file, not its parent: {units:?}"
    );
    assert!(
        units.len() <= 3,
        "one write produced {} units, which is more than the debouncer's own \
         window can explain: {units:?}",
        units.len()
    );
    Ok(())
}

#[test]
fn the_workspace_directory_is_not_watched() -> TestResult {
    // The project root is the workspace root, which is what this repository's
    // own `.replen/projects.toml` declares. Any other fixture makes this test a
    // tautology: `.replen/` is then outside every watched root, so it is dropped by
    // the root match and the handler's own predicate is never reached.
    let fixture = RootFixture::with(&[("src/a.rs", "sym a\n")])?;
    let watcher = Watcher::start(&fixture.registry, &WatchSettings::default())?;

    // Liveness first. A handler that delivered nothing at all would pass the
    // assertion below for the wrong reason, so the same watcher, on the same
    // fixture, must report an ordinary write.
    fixture.write("src/b.rs", "sym b\n")?;
    let delivered = drain(&watcher, WAIT)?;
    assert!(
        delivered.iter().any(|unit| unit.key().path() == "src/b.rs"),
        "the watcher reports a write inside the project within {WAIT:?}: {delivered:?}"
    );

    // `.replen/` holds the graph, the sessions and the worktrees. A write there is
    // the graph's own write, and reporting it would wake the indexer that made
    // it - the feedback loop that never settles.
    fixture.write(
        &format!("{WORKSPACE_MARKER}/index/graph.db"),
        "not a database",
    )?;
    let woken = drain(&watcher, QUIET)?;
    watcher.stop();
    assert!(
        woken.is_empty(),
        "a write under `{WORKSPACE_MARKER}/` must not wake the indexer: {woken:?}"
    );
    Ok(())
}

/// Every unit the watcher reports until it has been quiet for [`QUIET`].
///
/// The first deadline is the caller's: a test that is waiting for an event that
/// must arrive waits [`WAIT`], and a test that is waiting for silence waits
/// [`QUIET`]. Neither is a sleep: the thread is parked in the channel and a
/// deadline that expires returns `None`, so the failure mode is an assertion
/// with a named deadline rather than a hang.
fn drain(watcher: &Watcher, first: Duration) -> Result<Vec<WorkUnit>, Box<dyn std::error::Error>> {
    let mut units = Vec::new();
    let mut deadline = first;
    while let Some(batch) = watcher.next_batch(deadline) {
        units.extend(batch.units().iter().cloned());
        deadline = QUIET;
    }
    Ok(units)
}
