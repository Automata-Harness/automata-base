//! Shared fixtures for the store's integration tests.
//!
//! Every identifier and every timestamp in a fixture is fixed. A fixture that
//! changed between runs would make a golden fingerprint impossible and would
//! hide the drift these tests exist to catch, so nothing here mints an
//! identifier with `generate` or reads a clock.
//!
//! The one piece of host state a file-backed test cannot avoid is a temporary
//! directory. [`automata_testkit::TempDir`] owns it: the root is `AUTOMATA_TEST_TMPDIR`
//! when set and `/tmp/opencode` otherwise, and each test gets its own directory
//! named from its label, the process id, a counter and the clock, so two
//! concurrent runs cannot collide. The guard is shared with every other crate
//! in this tree rather than copied, because four copies of it is how the
//! fixtures ended up in `/tmp` in the first place.
//!
//! `dead_code` is allowed because each test file includes this module and uses
//! a different part of it; the crate denies warnings, so the alternative is
//! four near-copies of the same fixture.

#![allow(dead_code)]

use std::error::Error;

use automata_core::{NodeId, PlanId, RunId, SessionId};
use automata_events::{
    Actor, Correlation, Event, EventDraft, IdempotencyKey, ItemState, Payload, Seq, Timestamp,
};
use automata_store::Store;

/// A fixed timestamp, so a fixture log is identical on every machine.
pub const fn ts(n: i64) -> Timestamp {
    Timestamp::from_millis(1_700_000_000_000 + n)
}

/// A fixed log position.
pub fn seq(n: u64) -> Seq {
    Seq::new(n).unwrap_or_else(|error| panic!("{n} should be a position: {error}"))
}

/// A fixed session identifier.
pub fn session(n: usize) -> SessionId {
    SessionId::parse(&format!("sess_{}", body(n)))
        .unwrap_or_else(|error| panic!("session {n} should parse: {error}"))
}

/// A fixed run identifier.
pub fn run(n: usize) -> RunId {
    RunId::parse(&format!("run_{}", body(n)))
        .unwrap_or_else(|error| panic!("run {n} should parse: {error}"))
}

/// A fixed plan identifier.
pub fn plan(n: usize) -> PlanId {
    PlanId::parse(&format!("plan_{}", body(n)))
        .unwrap_or_else(|error| panic!("plan {n} should parse: {error}"))
}

/// A fixed plan item identifier.
pub fn node(n: usize) -> NodeId {
    NodeId::parse(&format!("node_{}", body(n)))
        .unwrap_or_else(|error| panic!("node {n} should parse: {error}"))
}

/// A 26-character Crockford base32 body, right aligned.
fn body(n: usize) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut text = String::from("0000000000000000000000000");
    text.push(char::from(ALPHABET[n % ALPHABET.len()]));
    text
}

/// The fixture log: one session, one run, one plan, one permission refusal.
///
/// Fifteen events, in causal order, every one of them carrying the same
/// correlation and its own idempotency key. That makes the whole fixture
/// replay-safe: appending it twice is a no-op, which is what the idempotency
/// test relies on.
pub fn fixture() -> Vec<EventDraft> {
    let correlation = Correlation::new("cor_fixture");
    let mut drafts = Vec::new();
    push_created(&mut drafts, &correlation);
    push_run(&mut drafts, &correlation);
    push_plan_start(&mut drafts, &correlation);
    push_permission(&mut drafts, &correlation);
    push_plan_review(&mut drafts, &correlation);
    push_resume(&mut drafts, &correlation);
    drafts
}

/// Push one draft at the next position, caused by `cause`.
///
/// The key and the timestamp come from the event's own position, not from its
/// cause: two events caused by the same parent are still two events, and a key
/// shared with the parent would make the child look like a retry of it.
fn push(drafts: &mut Vec<EventDraft>, correlation: &Correlation, payload: Payload, cause: u64) {
    let position = u64::try_from(drafts.len()).unwrap_or(0) + 1;
    drafts.push(
        EventDraft::new(
            ts(i64::try_from(position).unwrap_or(0)),
            Actor::User,
            payload,
        )
        .correlated(correlation.clone())
        .caused_by(seq(cause))
        .idempotent(key(position)),
    );
}

/// The only event that may start a chain.
fn push_created(drafts: &mut Vec<EventDraft>, correlation: &Correlation) {
    drafts.push(
        EventDraft::new(
            ts(1),
            Actor::User,
            Payload::SessionCreated {
                session: session(0),
                title: String::from("fixture session"),
            },
        )
        .correlated(correlation.clone())
        .idempotent(key(1)),
    );
}

/// The prompt, its budget and the first model and tool calls.
fn push_run(drafts: &mut Vec<EventDraft>, correlation: &Correlation) {
    push(
        drafts,
        correlation,
        Payload::PromptSubmitted {
            session: session(0),
            run: run(0),
            text: String::from("build the spine"),
        },
        1,
    );
    push(
        drafts,
        correlation,
        Payload::BudgetReserved {
            session: session(0),
            run: run(0),
            amount: 1_000,
        },
        2,
    );
    push(
        drafts,
        correlation,
        Payload::ModelCallStarted {
            run: run(0),
            provider: String::from("mock"),
            model: String::from("mock-1"),
        },
        2,
    );
    push(
        drafts,
        correlation,
        Payload::ToolCallStarted {
            run: run(0),
            tool: String::from("repl"),
            arguments: String::from("{\"code\":\"1 + 1\"}"),
        },
        4,
    );
    push(
        drafts,
        correlation,
        Payload::ToolCallFinished {
            run: run(0),
            tool: String::from("repl"),
            ok: true,
            summary: String::from("2"),
        },
        5,
    );
    push(
        drafts,
        correlation,
        Payload::ModelCallFinished {
            run: run(0),
            provider: String::from("mock"),
            model: String::from("mock-1"),
            input_tokens: 120,
            output_tokens: 30,
            stop_reason: String::from("stop"),
        },
        4,
    );
    push(
        drafts,
        correlation,
        Payload::BudgetSettled {
            session: session(0),
            run: run(0),
            reserved: 1_000,
            actual: 640,
        },
        3,
    );
}

/// The plan gains an item and starts it.
fn push_plan_start(drafts: &mut Vec<EventDraft>, correlation: &Correlation) {
    push(
        drafts,
        correlation,
        Payload::PlanItemCreated {
            plan: plan(0),
            node: node(0),
            title: String::from("the event store"),
        },
        2,
    );
    push(
        drafts,
        correlation,
        Payload::PlanItemTransitioned {
            plan: plan(0),
            node: node(0),
            from: ItemState::Open,
            to: ItemState::InProgress,
        },
        9,
    );
}

/// A permission is asked for, refused, and the refusal is recorded.
fn push_permission(drafts: &mut Vec<EventDraft>, correlation: &Correlation) {
    push(
        drafts,
        correlation,
        Payload::PermissionAsked {
            session: session(0),
            run: run(0),
            tool: String::from("shell"),
            reason: String::from("writes outside the worktree"),
        },
        2,
    );
    push(
        drafts,
        correlation,
        Payload::PermissionAnswered {
            session: session(0),
            run: run(0),
            tool: String::from("shell"),
            allowed: false,
        },
        11,
    );
    push(
        drafts,
        correlation,
        Payload::ErrorRecorded {
            session: session(0),
            run: Some(run(0)),
            code: String::from("tool.denied"),
            message: String::from("refused by policy"),
        },
        12,
    );
}

/// The item moves to review.
fn push_plan_review(drafts: &mut Vec<EventDraft>, correlation: &Correlation) {
    push(
        drafts,
        correlation,
        Payload::PlanItemTransitioned {
            plan: plan(0),
            node: node(0),
            from: ItemState::InProgress,
            to: ItemState::InReview,
        },
        10,
    );
}

/// The session is resumed after a restart.
fn push_resume(drafts: &mut Vec<EventDraft>, correlation: &Correlation) {
    push(
        drafts,
        correlation,
        Payload::SessionResumed {
            session: session(0),
        },
        14,
    );
}

/// One event that is not part of the fixture, used by the crash test.
///
/// It is a valid append: a session resume caused by the last fixture event.
pub fn abandoned_event(cause: Seq) -> EventDraft {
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

/// An idempotency key derived from the position it is used at.
fn key(n: u64) -> IdempotencyKey {
    IdempotencyKey::new(format!("fixture:{n}"))
}

/// The fixture, appended to an in-memory store and read back.
pub fn committed_log() -> Result<Vec<Event>, Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    append_fixture(&mut store)?;
    Ok(store.read_all()?)
}

/// Append the whole fixture.
pub fn append_fixture(store: &mut Store) -> Result<(), Box<dyn Error>> {
    for draft in fixture() {
        store.append(&draft)?;
    }
    Ok(())
}

/// A directory that deletes itself when the test ends, and raises when it
/// cannot: a cleanup that cannot fail is a leak that reports as a pass.
pub use automata_testkit::TempDir;
