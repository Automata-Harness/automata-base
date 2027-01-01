//! The crash test: kill a process mid-append and prove nothing partial is left.
//!
//! The claim under test is "an append is atomic". SQLite gives that only if the
//! write is one transaction, `synchronous` is `FULL`, and nothing is committed
//! early, so the test kills a real process rather than simulating a failure: a
//! simulation would pass even if the commit boundary were in the wrong place.
//!
//! How it works. The parent fills a store, then spawns this same test binary
//! with [`CHILD_ENV`] set, and the child runs the ignored `crash_child_entry`:
//! it opens the store, writes the next event's row through the same code path
//! `Store::append` uses, and then exits with a code that means "the row was
//! written and the transaction was still open". The parent then reopens the
//! file and checks what is in it.
//!
//! What the test proves: the commit boundary is the atomicity boundary. The
//! child's exit code 70 is the evidence that a row really was written before
//! the process died, so the absence of that row afterwards is the property and
//! not an artefact of a test that never wrote anything.

mod common;

use std::error::Error;

use common::{TempDir, append_fixture, session, ts};
use replen_base::replen_events::{Actor, Correlation, EventDraft, IdempotencyKey, Payload, Seq};
use replen_base::replen_store::Store;

/// One event that is not part of the fixture, used by the crash test.
fn abandoned_event(cause: Seq) -> EventDraft {
    EventDraft::new(
        ts(99),
        Actor::Daemon,
        Payload::SessionResumed {
            session: session(0),
        },
    )
    .correlated(Correlation::new("cor_crash"))
    .caused_by(cause)
    .idempotent(IdempotencyKey::new("crash:1"))
}

/// The variable that turns the child test into the crashing half.
const CHILD_ENV: &str = "REPLEN_STORE_CRASH_CHILD";

/// The exit code `Store::append_then_die` uses once the row is written.
const ROW_WRITTEN_THEN_DIED: i32 = 70;

/// The child half. Ignored, so a normal run never executes it.
#[test]
#[ignore = "spawned by crash_mid_append_leaves_no_partial_event"]
fn crash_child_entry() -> Result<(), Box<dyn Error>> {
    let path = std::env::var_os(CHILD_ENV)
        .ok_or("crash_child_entry is only run by crash_mid_append_leaves_no_partial_event")?;
    let mut store = Store::open(path)?;
    let head = store.head()?.ok_or("the child needs a non-empty log")?;
    store.append_then_die(&abandoned_event(head));
}

#[test]
fn crash_mid_append_leaves_no_partial_event() -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new("crash")?;
    let path = directory.join("events.sqlite");

    let committed = {
        let mut store = Store::open(&path)?;
        append_fixture(&mut store)?;
        let count = store.len()?;
        assert_eq!(count, 15);
        count
    };
    let head = common::seq(15);

    let status = std::process::Command::new(std::env::current_exe()?)
        .arg("--ignored")
        .arg("--exact")
        .arg("crash_child_entry")
        .env(CHILD_ENV, &path)
        .status()?;
    assert_eq!(
        status.code(),
        Some(ROW_WRITTEN_THEN_DIED),
        "the child must die with the row written and the transaction open, \
         not exit cleanly and not fail before writing; it returned {status:?}"
    );

    // Reopen the file the dead process left behind.
    let mut store = Store::open(&path)?;
    assert_eq!(store.quick_check()?, "ok", "the file must be intact");

    assert_eq!(
        store.len()?,
        committed,
        "an abandoned append left a row behind"
    );
    assert_eq!(store.head()?, Some(head), "the head moved without a commit");
    let events = store.read_all()?;
    assert_eq!(events.len(), usize::try_from(committed)?);
    assert!(
        events.iter().all(|event| event.seq <= head),
        "an event past the committed head survived the kill"
    );

    // The log is still writable, and the very event that was abandoned lands at
    // the position it would have taken. A duplicate here would mean the
    // abandoned write had committed.
    let receipt = store.append(&abandoned_event(head))?;
    assert!(
        !receipt.duplicate,
        "the abandoned append must not have landed"
    );
    assert_eq!(receipt.seq, head.next()?);
    assert_eq!(store.len()?, committed + 1);
    assert_eq!(store.quick_check()?, "ok");
    Ok(())
}
