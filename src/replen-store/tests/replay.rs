//! Replay determinism: the same log yields the same state, twice.
//!
//! This is the property ADR-0002 makes binding and SPEC.md section 4 states:
//! "A run is reproducible when the same event log yields the same state,
//! twice." It is a property, not a claim, so it is tested by comparing two
//! replays of one log.
//!
//! Two comparisons are made, and the weaker one is not enough on its own:
//!
//! - the canonical text of the projections, compared exactly, so equality is
//!   equality and not a hash that happened to collide;
//! - the fingerprint of that text, because that is the cheap comparison a
//!   caller and a log line actually use.
//!
//! Every test here also asserts that the state is not empty. A comparison of
//! two empty states passes and proves nothing.

mod common;

use std::error::Error;
use std::path::PathBuf;

use common::{TempDir, append_fixture};
use replen_base::replen_events::Event;
use replen_base::replen_store::{Projections, Store};

/// The fixture, appended to an in-memory store and read back.
fn committed_log() -> Result<Vec<Event>, Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    append_fixture(&mut store)?;
    Ok(store.read_all()?)
}

/// The variable that turns the child test into the replaying half.
const CHILD_ENV: &str = "REPLEN_STORE_REPLAY_CHILD";

/// The child half of [`replay_across_two_processes_is_identical`]. Ignored, so
/// a normal run never executes it.
#[test]
#[ignore = "spawned by replay_across_two_processes_is_identical"]
fn replay_child_entry() -> Result<(), Box<dyn Error>> {
    let path = std::env::var_os(CHILD_ENV)
        .ok_or("replay_child_entry is only run by replay_across_two_processes_is_identical")?;
    let store = Store::open(&path)?;
    let projections = store.replay()?;
    let report = format!(
        "{}\n{}",
        projections.fingerprint(),
        projections.canonical_text()
    );
    std::fs::write(report_path(&PathBuf::from(path)), report)?;
    Ok(())
}

fn report_path(database: &std::path::Path) -> PathBuf {
    PathBuf::from(format!("{}.replay", database.display()))
}

#[test]
fn replay_is_deterministic() -> Result<(), Box<dyn Error>> {
    let log = committed_log()?;
    let first = Projections::rebuild(&log)?;
    let second = Projections::rebuild(&log)?;

    // The state is real: a comparison of two empty states would pass and prove
    // nothing, so assert what is in it before comparing.
    assert_eq!(log.len(), 15, "the fixture is fifteen events");
    assert_eq!(first.audit.len(), 15);
    assert_eq!(first.sessions.len(), 1);
    assert_eq!(first.runs.len(), 1);
    assert_eq!(first.plan.len(), 1);

    assert_eq!(
        first.canonical_text(),
        second.canonical_text(),
        "two replays of one log rendered differently"
    );
    assert_eq!(first.fingerprint(), second.fingerprint());
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn replay_twice_through_the_store_is_deterministic() -> Result<(), Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    append_fixture(&mut store)?;

    let first = store.replay()?;
    let second = store.replay()?;
    assert_eq!(first.audit.len(), 15);
    assert_eq!(first.canonical_text(), second.canonical_text());
    assert_eq!(first.fingerprint(), second.fingerprint());
    Ok(())
}

#[test]
fn replay_across_two_processes_is_identical() -> Result<(), Box<dyn Error>> {
    // The in-process comparisons above are necessary and not sufficient: two
    // projections built in one process share a hash seed, so a projection that
    // iterated a `HashMap` would agree with itself and disagree with the next
    // run. Replaying the same file in a second process is what makes "same
    // log, same state, twice" mean twice.
    let directory = TempDir::new("replay-process")?;
    let path = directory.join("events.sqlite");

    let mine = {
        let mut store = Store::open(&path)?;
        append_fixture(&mut store)?;
        store.replay()?
    };
    assert_eq!(mine.audit.len(), 15);

    let status = std::process::Command::new(std::env::current_exe()?)
        .arg("--ignored")
        .arg("--exact")
        .arg("replay_child_entry")
        .env(CHILD_ENV, &path)
        .status()?;
    assert!(status.success(), "the child replay failed: {status:?}");

    let report = std::fs::read_to_string(report_path(&path))?;
    let (fingerprint, text) = report
        .split_once('\n')
        .ok_or("the child's report is malformed")?;
    assert_eq!(fingerprint, mine.fingerprint().to_string());
    assert_eq!(text, mine.canonical_text());
    Ok(())
}

#[test]
fn replay_of_a_file_backed_log_is_identical_after_a_reopen() -> Result<(), Box<dyn Error>> {
    // The strongest form the test can take without a second process: the state
    // is rebuilt from the bytes on disk, not from anything still in memory.
    let directory = TempDir::new("replay")?;
    let path = directory.join("events.sqlite");

    let first = {
        let mut store = Store::open(&path)?;
        assert_eq!(store.journal_mode(), "wal", "a file store must use WAL");
        append_fixture(&mut store)?;
        store.replay()?
    };

    let second = {
        let store = Store::open(&path)?;
        store.replay()?
    };

    assert_eq!(first.audit.len(), 15);
    assert_eq!(first.canonical_text(), second.canonical_text());
    assert_eq!(first.fingerprint(), second.fingerprint());
    Ok(())
}

#[test]
fn the_projection_is_what_the_fixture_recorded() -> Result<(), Box<dyn Error>> {
    // Expected values read off the fixture by hand, not produced by a second
    // fold: comparing `rebuild` against `for event { apply }` runs the same
    // code path twice and only fails on nondeterminism. These constants fail
    // if a sub-projection drops, double-counts or invents a fact the log names.
    let log = committed_log()?;
    let state = Projections::rebuild(&log)?;

    assert_eq!(state.audit.len(), 15);
    assert_eq!(state.head(), Some(common::seq(15)));

    let session = state
        .sessions
        .get(common::session(0))
        .ok_or("the fixture's session is missing")?;
    assert_eq!(session.title, "fixture session");
    assert_eq!(session.created_at, common::ts(1));
    assert_eq!(session.resumes, 1);
    assert_eq!(session.prompts, 1);

    let totals = state
        .budget
        .session(common::session(0))
        .copied()
        .unwrap_or_default();
    assert_eq!(totals.reserved, 1_000);
    assert_eq!(totals.settled_reserved, 1_000);
    assert_eq!(totals.settled_actual, 640);

    let run = state
        .runs
        .get(common::run(0))
        .ok_or("the fixture's run is missing")?;
    assert_eq!(run.model_calls, 1);
    assert_eq!(run.tool_calls, 1);
    assert_eq!(run.tools_failed, 0);
    assert_eq!(run.input_tokens, 120);
    assert_eq!(run.output_tokens, 30);
    assert_eq!(run.errors, 1);

    let plan = state
        .plan
        .get(common::plan(0))
        .ok_or("the fixture's plan is missing")?;
    let node = plan
        .nodes
        .get(&common::node(0))
        .ok_or("the fixture's plan item is missing")?;
    assert_eq!(node.title, "the event store");
    assert_eq!(node.state, replen_base::replen_events::ItemState::InReview);
    assert_eq!(node.transitions, 2);
    Ok(())
}

#[test]
fn a_different_log_has_a_different_fingerprint() -> Result<(), Box<dyn Error>> {
    // The other half of the determinism claim: the fingerprint is not a
    // constant. A hash that never changes would make the test above vacuous.
    let log = committed_log()?;
    let full = Projections::rebuild(&log)?;
    let partial = Projections::rebuild(&log[..log.len() - 1])?;
    assert_ne!(full.fingerprint(), partial.fingerprint());
    assert_ne!(full.canonical_text(), partial.canonical_text());
    Ok(())
}

#[test]
fn replay_reports_only_what_the_log_says() -> Result<(), Box<dyn Error>> {
    // Comparing two rebuilds catches nondeterminism, and it cannot catch a fold
    // that reads a clock or a socket: both reads would agree with themselves.
    // The structural check is what rules that out - every audit entry is the
    // log's own row, field for field, so a state that added a fact the log does
    // not hold would red here.
    let log = committed_log()?;
    let state = Projections::rebuild(&log)?;

    assert_eq!(state.audit.len(), log.len(), "one audit entry per event");
    for (entry, event) in state.audit.entries().iter().zip(&log) {
        assert_eq!(entry.seq, event.seq, "the audit renumbered an event");
        assert_eq!(entry.ts, event.ts, "the audit changed a timestamp");
        assert_eq!(&entry.actor, &event.actor, "the audit changed an actor");
        assert_eq!(
            entry.kind.as_str(),
            event.kind(),
            "the audit changed a kind"
        );
        assert_eq!(
            &entry.causation, &event.causation,
            "the audit changed a cause"
        );
        assert_eq!(
            &entry.correlation, &event.correlation,
            "the audit changed a correlation"
        );
    }

    // And the state records what the log said rather than what a clock would
    // say: the head is the last position in the log, and the creation time is
    // the one the fixture wrote.
    assert_eq!(state.head(), Some(common::seq(15)));
    let created = state.sessions.iter().next().map(|(_, summary)| summary);
    assert_eq!(
        created.map(|summary| summary.created_at),
        Some(common::ts(1))
    );
    Ok(())
}
