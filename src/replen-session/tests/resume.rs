//! Resuming a session, from the outside.
//!
//! These are the crate's public properties, exercised through the API a daemon
//! would use: fold a log that was written by someone else, read back what it
//! says, and refuse the shapes that are not a session. The tests that need a
//! file - a restart, a corrupt log, a namespace snapshot - live in
//! `src/session.rs`, where the fixture guard is.
//!
//! # What "no model" means here
//!
//! There is nothing to mock and no counter to check, and that is the point:
//! `replen-session` declares no dependency on `replen-provider`, `replen-agent` or
//! `replen-kernel`, so a resume path has no transport to call. What is asserted
//! instead is the observable half of the same claim: resuming writes nothing to
//! the log, so it cannot have recorded a call either.

use replen_base::replen_core::{RunId, SessionId};
use replen_base::replen_events::{Actor, EventDraft, Payload, Seq, Timestamp};
use replen_base::replen_session::{Entry, Notice, Session};
use replen_base::replen_store::Store;

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A directory that is not there. An in-memory log has no file, so the
/// namespace beside it is reported as lost; nothing is created here.
const NO_DIRECTORY: &str = "/tmp/opencode/replen-session-no-such-directory";

fn session() -> Result<SessionId, Box<dyn std::error::Error>> {
    Ok(SessionId::parse("sess_0000000000000000000000000a")?)
}

fn other_session() -> Result<SessionId, Box<dyn std::error::Error>> {
    Ok(SessionId::parse("sess_0000000000000000000000000b")?)
}

fn run() -> Result<RunId, Box<dyn std::error::Error>> {
    Ok(RunId::parse("run_0000000000000000000000000a")?)
}

const fn ts() -> Timestamp {
    Timestamp::from_millis(1_700_000_000_000)
}

/// Append one fact, caused by `cause`.
fn append(
    store: &mut Store,
    actor: Actor,
    payload: Payload,
    cause: Option<Seq>,
) -> Result<Seq, Box<dyn std::error::Error>> {
    let mut draft = EventDraft::new(ts(), actor, payload);
    if let Some(cause) = cause {
        draft = draft.caused_by(cause);
    }
    Ok(store.append(&draft)?.seq)
}

/// A log of one session that did some work and then stopped.
///
/// Six facts, and every one of them is something a resumed session has to
/// restore: the title, the prompt, a model call with its usage, a tool call
/// with its verdict, a reservation, and a compaction boundary.
fn worked_log() -> Result<(Store, SessionId), Box<dyn std::error::Error>> {
    let session = session()?;
    let run = run()?;
    let mut store = Store::open_in_memory()?;

    let mut cause = Some(append(
        &mut store,
        Actor::User,
        Payload::SessionCreated {
            session,
            title: String::from("first light"),
        },
        None,
    )?);
    for (actor, payload) in [
        (
            Actor::User,
            Payload::PromptSubmitted {
                session,
                run,
                text: String::from("list the files"),
            },
        ),
        (
            Actor::Model {
                model: String::from("mock-model"),
            },
            Payload::ModelCallStarted {
                run,
                provider: String::from("mock"),
                model: String::from("mock-model"),
            },
        ),
        (
            Actor::Model {
                model: String::from("mock-model"),
            },
            Payload::ModelCallFinished {
                run,
                provider: String::from("mock"),
                model: String::from("mock-model"),
                input_tokens: 120,
                output_tokens: 30,
                stop_reason: String::from("tool_calls"),
            },
        ),
        (
            Actor::Tool {
                tool: String::from("repl"),
            },
            Payload::ToolCallStarted {
                run,
                tool: String::from("repl"),
                arguments: String::from("import os"),
            },
        ),
        (
            Actor::Tool {
                tool: String::from("repl"),
            },
            Payload::ToolCallFinished {
                run,
                tool: String::from("repl"),
                ok: true,
                summary: String::from("cell-1 ok 2"),
            },
        ),
        (
            Actor::System,
            Payload::BudgetReserved {
                session,
                run,
                amount: 4_096,
            },
        ),
        (
            Actor::System,
            Payload::ContextCompacted {
                session,
                dropped: 6,
                elided: 2,
                bytes_withheld: 8_192,
                kept: vec![String::from("crates/replen-session/src/lib.rs")],
                restored: Vec::new(),
                lost: Vec::new(),
                identifiers_withheld: 0,
                summary_lines_withheld: 0,
            },
        ),
    ] {
        cause = Some(append(&mut store, actor, payload, cause)?);
    }
    Ok((store, session))
}

#[test]
fn a_resumed_session_projects_what_replay_projects() -> Fallible {
    // The property the whole item rests on: a resume is the same fold as a
    // replay, not a second implementation that agrees today.
    let (store, session) = worked_log()?;
    let replayed = store.replay()?;
    let resumed = Session::resume_open(store, NO_DIRECTORY, session)?;

    assert_eq!(resumed.projections(), &replayed);
    assert_eq!(resumed.projections().fingerprint(), replayed.fingerprint());
    assert_eq!(
        resumed.cursor(),
        replayed.head().ok_or("the log has a head")?
    );
    Ok(())
}

#[test]
fn the_transcript_restores_what_was_said() -> Fallible {
    let (store, session) = worked_log()?;
    let resumed = Session::resume_open(store, NO_DIRECTORY, session)?;

    let transcript = resumed.transcript();
    assert_eq!(
        transcript.iter().map(Entry::kind).collect::<Vec<_>>(),
        [
            "prompt.submitted",
            "model_call.finished",
            "tool_call.finished",
            "context.compacted",
        ],
        "the transcript is the log's facts that said something, in order"
    );
    let Entry::Prompt { text, .. } = &transcript[0] else {
        return Err("the first entry is the prompt".into());
    };
    assert_eq!(text, "list the files");
    let Entry::Compaction { dropped, kept, .. } = &transcript[3] else {
        return Err("the fourth entry is the compaction boundary".into());
    };
    assert_eq!(*dropped, 6);
    assert_eq!(kept, &["crates/replen-session/src/lib.rs".to_owned()]);
    Ok(())
}

#[test]
fn the_plan_and_the_budget_come_back_with_the_session() -> Fallible {
    let (store, session) = worked_log()?;
    let resumed = Session::resume_open(store, NO_DIRECTORY, session)?;

    let budget = resumed.budget().ok_or("the reservation opened a budget")?;
    assert_eq!(budget.reserved, 4_096);
    assert_eq!(budget.outstanding(), 4_096, "nothing was settled");
    // No plan fact is in this log, and an empty plan is a fact about the log
    // rather than a plan that failed to load.
    assert!(resumed.plan().is_empty());
    let summary = resumed.summary().ok_or("the session was created")?;
    assert_eq!(summary.title, "first light");
    assert_eq!(summary.prompts, 1);
    Ok(())
}

#[test]
fn a_resume_writes_nothing_and_so_asks_no_model() -> Fallible {
    // The observable half of "a resume calls no model": it appends no fact at
    // all, so it records no call and spends no token. The structural half is
    // the manifest - this crate has no provider to call.
    let (store, session) = worked_log()?;
    let before = store.read_all()?;
    let resumed = Session::resume_open(store, NO_DIRECTORY, session)?;

    assert_eq!(
        resumed.projections().head(),
        Some(Seq::new(u64::try_from(before.len())?)?),
        "the fold reached the last row"
    );
    let calls = before
        .iter()
        .filter(|event| event.kind() == replen_base::replen_events::kinds::MODEL_CALL_STARTED)
        .count();
    assert_eq!(calls, 1, "the log holds the one call the run made");
    assert_eq!(
        resumed.projections().runs.iter().count(),
        1,
        "no second run was opened"
    );
    Ok(())
}

#[test]
fn a_log_with_no_creation_for_the_session_is_refused() -> Fallible {
    let (store, _) = worked_log()?;
    let refused = Session::resume_open(store, NO_DIRECTORY, other_session()?);
    assert!(
        matches!(
            refused,
            Err(replen_base::replen_session::ResumeError::UnknownSession { .. })
        ),
        "unexpected: {:?}",
        refused.err()
    );
    Ok(())
}

#[test]
fn an_empty_log_is_not_an_empty_session() -> Fallible {
    let store = Store::open_in_memory()?;
    let refused = Session::resume_open(store, NO_DIRECTORY, session()?);
    assert!(
        matches!(
            refused,
            Err(replen_base::replen_session::ResumeError::UnknownSession { .. })
        ),
        "unexpected: {:?}",
        refused.err()
    );
    Ok(())
}

#[test]
fn a_fact_about_another_session_is_refused() -> Fallible {
    let (store, session) = worked_log()?;
    let mut resumed = Session::resume_open(store, NO_DIRECTORY, session)?;
    let refused = resumed.append(
        Actor::User,
        ts(),
        Payload::PromptSubmitted {
            session: other_session()?,
            run: run()?,
            text: String::from("someone else's work"),
        },
    );
    assert!(
        matches!(
            refused,
            Err(replen_base::replen_session::ResumeError::Foreign { .. })
        ),
        "unexpected: {:?}",
        refused.err()
    );
    assert_eq!(resumed.cursor().get(), 8, "nothing was appended");
    Ok(())
}

#[test]
fn the_namespace_of_a_directory_that_is_not_there_is_named() -> Fallible {
    let (store, session) = worked_log()?;
    let resumed = Session::resume_open(store, NO_DIRECTORY, session)?;

    assert!(!resumed.namespace().is_snapshot());
    assert!(
        resumed
            .namespace()
            .path()
            .ends_with(replen_base::replen_session::SNAPSHOT_FILE),
        "the report names the file"
    );
    let notices = resumed.notices();
    assert_eq!(notices.len(), 1, "unexpected: {notices:?}");
    assert!(
        matches!(&notices[0], Notice::KernelLost { .. }),
        "unexpected: {notices:?}"
    );
    assert!(
        notices[0].to_string().contains("empty namespace"),
        "{}",
        notices[0]
    );
    Ok(())
}
