//! The four things an external runner asks of one workspace.
//!
//! `ai-manager` drives `replen` daemons from another repository, over the same
//! protocol the terminal client speaks. It needs four operations and no more,
//! and this module is the harness's half of that contract: one function per
//! operation, each a thin wrapper over `SocketClient::call` or a fold over the
//! events the daemon already publishes.
//!
//! | verb | what it is | where it lives |
//! |---|---|---|
//! | [`report`] | hand the harness a unit of work to do | `session.prompt` |
//! | [`evidence`] | what a run actually executed | `tool_call.*`, `job.finished` |
//! | [`ask`] | a decision only a person may make | `session.question` |
//! | [`status`] | where the work is, and what it has cost | `session.resume`, `budget.get`, `workflow.graph` |
//!
//! # What this module is not
//!
//! It adds **no method, no frame and no state store**. The method table, the
//! params structs and the refusal vocabulary are [`crate::replen_proto`]'s, and
//! `docs/protocol.md` is the contract. A verb whose shape is not one of those
//! four is a runner's own concern, and a runner that needs a fifth asks for a
//! protocol method rather than growing a private one here.
//!
//! `evidence` is a fold, not a call: the daemon already publishes what each run
//! executed, so a runner that kept its own evidence table would be a second
//! store of a fact the log already holds. [`Evidence`] is that fold, and it is
//! pure, so a runner can replay a session's log through it and get the same
//! rows it got live.
//!
//! # The version and the fixture
//!
//! `integration/ai-manager/contract.json` is the machine-readable form of this
//! table, versioned so an external consumer can pin it. It is checked against
//! the code by `tests/ai_manager_contract.rs`, so it cannot drift into a
//! description of a protocol this tree does not serve.

use crate::replen_core::{RunId, SessionId};
use crate::replen_proto::client::ClientError;
use crate::replen_proto::event::EventEnvelope;
use crate::replen_proto::method::{
    AskAnswerParams, AskAnswerReply, AskAnswerResult, BudgetGet, BudgetReport, Method,
    PromptAccepted, QuestionAnswer, SessionList, SessionListResult, SessionPrompt, SessionQuestion,
    SessionQuestionResult, SessionResume, SessionResumed, WorkflowGraph, WorkflowGraphView,
};
use crate::replen_proto::{Value, serde_json};

use crate::replen_client::SocketClient;

/// Hand one unit of work to a session, and answer with the run that carries it.
///
/// The turn itself arrives on the event stream: the prompt call returns before
/// the turn ends, which is what lets a runner watch the run while it happens.
///
/// # Errors
///
/// The daemon's refusal - `protocol.unknown_session`, `budget.exhausted`,
/// `provider.not_admitted`, `protocol.invalid_request` when another run holds
/// the session - or a transport failure: [`ClientError`].
pub fn report(
    client: &mut SocketClient,
    session: SessionId,
    text: impl Into<String>,
) -> Result<PromptAccepted, ClientError> {
    client.call(
        Method::SessionPrompt,
        &SessionPrompt {
            session,
            text: text.into(),
        },
    )
}

/// Read the session's open question, if it has one.
///
/// A read is the same method with no `question` and no `answer`: the daemon
/// answers with the question it is waiting on, or none.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn question(
    client: &mut SocketClient,
    session: SessionId,
) -> Result<SessionQuestionResult, ClientError> {
    client.call(
        Method::SessionQuestion,
        &SessionQuestion {
            session,
            question: None,
            answer: None,
        },
    )
}

/// Answer the session's open question.
///
/// `answer` names the option by its position in the question's `options`, or
/// declines. An index outside the set is the daemon's refusal, never a clamp: a
/// runner that guessed would record a decision nobody made.
///
/// # Errors
///
/// The daemon's refusal, including `protocol.invalid_params` for an index the
/// question does not offer, or a transport failure: [`ClientError`].
pub fn ask(
    client: &mut SocketClient,
    session: SessionId,
    question: impl Into<String>,
    answer: QuestionAnswer,
) -> Result<SessionQuestionResult, ClientError> {
    client.call(
        Method::SessionQuestion,
        &SessionQuestion {
            session,
            question: Some(question.into()),
            answer: Some(answer),
        },
    )
}

/// Answer the question an agent put to the operator.
///
/// This is the only way an ask is answered: it is the client-only `ask.answer`
/// method, and no capability is declared for it, so the agent cannot answer the
/// question it asked. The reply is an option index, a decline, or free text for
/// an open question.
///
/// # Errors
///
/// The daemon's refusal, including `protocol.invalid_params` for an index the
/// ask does not offer, or a transport failure: [`ClientError`].
pub fn answer_ask(
    client: &mut SocketClient,
    session: SessionId,
    question: impl Into<String>,
    answer: AskAnswerReply,
) -> Result<AskAnswerResult, ClientError> {
    client.call(
        Method::AskAnswer,
        &AskAnswerParams {
            session,
            question: question.into(),
            answer,
        },
    )
}

/// One session's position: its cursor, its spend and its workflow.
///
/// Three reads, one answer. They are three methods because they have three
/// owners in the daemon - the session registry, the ledger and the workflow
/// host - and composing them here keeps the protocol at one method per fact.
#[derive(Clone, Debug)]
pub struct Status {
    /// The session that was asked for.
    pub session: SessionId,
    /// Its title, when it has one.
    pub title: Option<String>,
    /// The highest sequence the daemon holds for it.
    pub last_seq: u64,
    /// What it has spent, and against which pool.
    pub budget: BudgetReport,
    /// The workflow the session's current run is at.
    pub workflow: WorkflowGraphView,
}

/// Read where a session is.
///
/// # Errors
///
/// The daemon's refusal - `protocol.unknown_session` when the session does not
/// exist - or a transport failure: [`ClientError`]. A daemon that does not
/// serve the ledger or the workflow yet refuses with
/// `protocol.unsupported_method`, which is the build's state and not the
/// session's.
pub fn status(client: &mut SocketClient, session: SessionId) -> Result<Status, ClientError> {
    let resumed: SessionResumed = client.call(Method::SessionResume, &SessionResume { session })?;
    let budget: BudgetReport = client.call(Method::BudgetGet, &BudgetGet { session })?;
    let workflow: WorkflowGraphView =
        client.call(Method::WorkflowGraph, &WorkflowGraph { session })?;
    Ok(Status {
        session: resumed.session,
        title: resumed.title,
        last_seq: resumed.last_seq,
        budget,
        workflow,
    })
}

/// Every session this workspace knows.
///
/// # Errors
///
/// The daemon's refusal, or a transport failure: [`ClientError`].
pub fn sessions(client: &mut SocketClient) -> Result<SessionListResult, ClientError> {
    client.call(Method::SessionList, &SessionList {})
}

/// One thing a run executed, as the log recorded it.
///
/// A tool call and a background job are the same row: both name what ran, and
/// both carry a one-word outcome. `ok` is the daemon's own judgement - the
/// `ok` member of a `tool_call.finished`, and a job's `exit` word being `ok`
/// or `0`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EvidenceRow {
    /// The run whose kernel executed it.
    pub run: String,
    /// The kernel's call id, or the job id.
    pub call: String,
    /// The tool or capability that ran.
    pub tool: String,
    /// Whether it succeeded.
    pub ok: bool,
    /// The bounded one-line rendering the daemon published.
    pub summary: String,
}

/// What one run executed, folded from its events.
///
/// `finished` says the run's terminal event arrived; `failure` carries the
/// `error.recorded` message when the run failed. A run that is still going has
/// rows and no terminal event, which is how a runner tells "in progress" from
/// "done with nothing to show".
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Evidence {
    /// The rows, in the order the daemon published them.
    pub rows: Vec<EvidenceRow>,
    /// Whether `run.finished` arrived.
    pub finished: bool,
    /// The failure the run recorded, when it recorded one.
    pub failure: Option<String>,
}

impl Evidence {
    /// Whether every row succeeded and the run reached its terminal event.
    #[must_use]
    pub fn is_green(&self) -> bool {
        self.finished && self.failure.is_none() && self.rows.iter().all(|row| row.ok)
    }
}

/// Fold one run's events into the evidence a runner can cite.
///
/// Only events for `run` are read; a session's stream carries every run it has
/// had. A kind this build does not know is ignored, exactly as the protocol
/// requires of a client.
#[must_use]
pub fn evidence(run: RunId, events: &[EventEnvelope]) -> Evidence {
    let run = run.to_string();
    let mut evidence = Evidence::default();
    for event in events {
        let Some(data) = event.data.as_object() else {
            continue;
        };
        if member(data, "run") != Some(run.as_str()) {
            continue;
        }
        match event.kind.as_str() {
            "tool_call.finished" => evidence.rows.push(EvidenceRow {
                run: run.clone(),
                call: member(data, "call").unwrap_or_default().to_owned(),
                tool: member(data, "tool").unwrap_or_default().to_owned(),
                ok: data.get("ok").and_then(Value::as_bool).unwrap_or(false),
                summary: member(data, "summary").unwrap_or_default().to_owned(),
            }),
            "job.finished" => {
                let exit = member(data, "exit").unwrap_or_default();
                evidence.rows.push(EvidenceRow {
                    run: run.clone(),
                    call: member(data, "id").unwrap_or_default().to_owned(),
                    tool: member(data, "capability").unwrap_or_default().to_owned(),
                    ok: exit == "ok" || exit == "0",
                    summary: member(data, "digest").unwrap_or_default().to_owned(),
                });
            }
            "error.recorded" => {
                evidence.failure = Some(member(data, "message").unwrap_or_default().to_owned());
            }
            "run.finished" => evidence.finished = true,
            _ => {}
        }
    }
    evidence
}

/// A string member of a `data` object, if it is one.
fn member<'a>(data: &'a serde_json::Map<String, Value>, name: &str) -> Option<&'a str> {
    data.get(name).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_proto::serde_json::json;

    fn event(kind: &str, data: Value) -> EventEnvelope {
        EventEnvelope {
            seq: 1,
            session: Some(SessionId::generate()),
            kind: kind.to_owned(),
            data,
        }
    }

    fn new_run() -> RunId {
        RunId::generate()
    }

    #[test]
    fn the_evidence_is_the_runs_own_rows_in_publish_order() {
        let run = new_run();
        let other = new_run();
        let events = vec![
            event(
                "tool_call.finished",
                json!({"run": run.to_string(), "call": "call-1", "tool": "fs.read",
                       "ok": true, "summary": "read 12 lines"}),
            ),
            event(
                "tool_call.finished",
                json!({"run": other.to_string(), "call": "call-1", "tool": "fs.write",
                       "ok": true, "summary": "another run"}),
            ),
            event(
                "job.finished",
                json!({"run": run.to_string(), "id": "call-2", "capability": "bash",
                       "exit": "0", "digest": "cargo test: ok"}),
            ),
            event(
                "job.finished",
                json!({"run": run.to_string(), "id": "call-3", "capability": "bash",
                       "exit": "timeout", "digest": "no output in 30s"}),
            ),
            event(
                "turn.delta",
                json!({"run": run.to_string(), "text": "hello"}),
            ),
            event(
                "run.finished",
                json!({"run": run.to_string(), "stop": "stop.answer"}),
            ),
        ];
        let evidence = evidence(run, &events);
        assert_eq!(
            evidence.rows.len(),
            3,
            "the other run's row is not this run's"
        );
        assert_eq!(evidence.rows[0].tool, "fs.read");
        assert!(evidence.rows[0].ok);
        assert!(evidence.rows[1].ok, "an exit of `0` is a success");
        assert!(!evidence.rows[2].ok, "a timeout is not a success");
        assert!(evidence.finished);
        assert!(evidence.failure.is_none());
        assert!(
            !evidence.is_green(),
            "one row failed, so the run is not green"
        );
    }

    #[test]
    fn a_run_still_going_has_rows_and_no_terminal_event() {
        let run = new_run();
        let events = vec![event(
            "tool_call.finished",
            json!({"run": run.to_string(), "call": "call-1", "tool": "bash",
                   "ok": true, "summary": "ok"}),
        )];
        let evidence = evidence(run, &events);
        assert_eq!(evidence.rows.len(), 1);
        assert!(
            !evidence.finished,
            "no run.finished yet: the run is in progress, not green"
        );
        assert!(!evidence.is_green());
    }

    #[test]
    fn a_failed_run_carries_the_reason_it_recorded() {
        let run = new_run();
        let events = vec![
            event(
                "error.recorded",
                json!({"run": run.to_string(), "code": "provider.stream", "message": "the provider closed"}),
            ),
            event(
                "run.finished",
                json!({"run": run.to_string(), "stop": "failed"}),
            ),
        ];
        let evidence = evidence(run, &events);
        assert_eq!(evidence.failure.as_deref(), Some("the provider closed"));
        assert!(evidence.finished);
        assert!(!evidence.is_green(), "a failure is never green");
    }

    #[test]
    fn an_event_without_a_run_member_is_ignored_rather_than_attributed() {
        let run = new_run();
        let events = vec![
            event(
                "tool_call.finished",
                json!({"call": "call-1", "tool": "bash"}),
            ),
            event("run.finished", json!({"stop": "stop.answer"})),
            event("display", Value::Null),
        ];
        let evidence = evidence(run, &events);
        assert_eq!(evidence, Evidence::default());
    }
}
