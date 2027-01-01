//! The run projection: one agent run, from its prompt to its last error.
//!
//! A run is named by the events it issues, so the projection is where the cost
//! and the shape of one turn loop become visible: how many model calls, how
//! many tool calls, how many of those failed, how many tokens, and why the last
//! model call stopped.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::replen_core::{RunId, SessionId};
use crate::replen_events::{Event, Payload, Seq};

use crate::replen_store::error::ProjectionError;
use crate::replen_store::fingerprint::{Canonical, quote};

/// What one run looks like, derived from its events.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RunSummary {
    /// The run.
    pub id: RunId,
    /// The session it belongs to, once a prompt has named one.
    pub session: Option<SessionId>,
    /// The position of the first event that named this run.
    pub started_seq: Seq,
    /// The position of the last event that named it.
    pub last_seq: Seq,
    /// How many model calls were issued.
    pub model_calls: u32,
    /// How many tool calls were issued.
    pub tool_calls: u32,
    /// How many of those tool calls failed.
    pub tools_failed: u32,
    /// Prompt tokens across every finished model call.
    pub input_tokens: u64,
    /// Completion tokens across every finished model call.
    pub output_tokens: u64,
    /// How many errors were recorded against this run.
    pub errors: u32,
    /// Why the last model call stopped, in the provider's vocabulary.
    pub stop_reason: Option<String>,
}

impl RunSummary {
    /// Total tokens, which is what a cost estimate is computed from.
    #[must_use]
    pub const fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Every run the log names.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct RunProjection {
    runs: BTreeMap<RunId, RunSummary>,
}

impl RunProjection {
    /// The summary for one run, when it exists.
    #[must_use]
    pub fn get(&self, run: RunId) -> Option<&RunSummary> {
        self.runs.get(&run)
    }

    /// How many runs there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    /// Whether the log names no run at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// Every run, in identifier order.
    pub fn iter(&self) -> impl Iterator<Item = (&RunId, &RunSummary)> {
        self.runs.iter()
    }

    /// Fold one event in.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectionError::UnknownRun`] when an event other than a
    /// prompt names a run that was never opened.
    pub fn apply(&mut self, event: &Event) -> Result<(), ProjectionError> {
        match &event.payload {
            Payload::PromptSubmitted { run, session, .. } => {
                let summary = self.open_run(event, *run);
                summary.session = Some(*session);
                summary.last_seq = event.seq;
            }
            Payload::ModelCallStarted { run, .. } => {
                let summary = self.run_mut(event, *run)?;
                summary.model_calls = summary.model_calls.saturating_add(1);
                summary.last_seq = event.seq;
            }
            Payload::ModelCallFinished {
                run,
                input_tokens,
                output_tokens,
                stop_reason,
                ..
            } => {
                let summary = self.run_mut(event, *run)?;
                summary.input_tokens = summary.input_tokens.saturating_add(*input_tokens);
                summary.output_tokens = summary.output_tokens.saturating_add(*output_tokens);
                summary.stop_reason = Some(stop_reason.clone());
                summary.last_seq = event.seq;
            }
            Payload::ToolCallStarted { run, .. } => {
                let summary = self.run_mut(event, *run)?;
                summary.tool_calls = summary.tool_calls.saturating_add(1);
                summary.last_seq = event.seq;
            }
            Payload::ToolCallFinished { run, ok, .. } => {
                let summary = self.run_mut(event, *run)?;
                if !*ok {
                    summary.tools_failed = summary.tools_failed.saturating_add(1);
                }
                summary.last_seq = event.seq;
            }
            Payload::BudgetReserved { run, .. }
            | Payload::BudgetSettled { run, .. }
            | Payload::PermissionAsked { run, .. }
            | Payload::PermissionAnswered { run, .. } => {
                let summary = self.run_mut(event, *run)?;
                summary.last_seq = event.seq;
            }
            Payload::ErrorRecorded { run: Some(run), .. } => {
                let summary = self.run_mut(event, *run)?;
                summary.errors = summary.errors.saturating_add(1);
                summary.last_seq = event.seq;
            }
            _ => {}
        }
        Ok(())
    }

    /// Open the run if this is its first event.
    ///
    /// A prompt is the only event that may open a run: it is the one fact that
    /// says a run exists at all. Everything else requires one that is already
    /// open.
    fn open_run(&mut self, event: &Event, run: RunId) -> &mut RunSummary {
        self.runs.entry(run).or_insert_with(|| RunSummary {
            id: run,
            session: None,
            started_seq: event.seq,
            last_seq: event.seq,
            model_calls: 0,
            tool_calls: 0,
            tools_failed: 0,
            input_tokens: 0,
            output_tokens: 0,
            errors: 0,
            stop_reason: None,
        })
    }

    fn run_mut(&mut self, event: &Event, run: RunId) -> Result<&mut RunSummary, ProjectionError> {
        self.runs.get_mut(&run).ok_or(ProjectionError::UnknownRun {
            seq: event.seq,
            run,
        })
    }
}

impl Canonical for RunProjection {
    fn write_canonical(&self, out: &mut String) {
        out.push_str("runs\n");
        for (id, summary) in &self.runs {
            let _ = writeln!(
                out,
                "  {id} session={} started={} last={} model_calls={} tool_calls={} \
                 tools_failed={} input={} output={} errors={} stop={}",
                summary
                    .session
                    .map_or_else(|| String::from("-"), |session| session.to_string()),
                summary.started_seq,
                summary.last_seq,
                summary.model_calls,
                summary.tool_calls,
                summary.tools_failed,
                summary.input_tokens,
                summary.output_tokens,
                summary.errors,
                summary
                    .stop_reason
                    .as_ref()
                    .map_or_else(|| String::from("-"), |reason| quote(reason))
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_store::projection::tests::{event_at, run, session};

    fn summary(projection: &RunProjection, id: RunId) -> RunSummary {
        projection
            .get(id)
            .cloned()
            .unwrap_or_else(|| panic!("run {id} should be projected"))
    }

    fn started(run_id: RunId) -> Payload {
        Payload::ModelCallStarted {
            run: run_id,
            provider: String::from("mock"),
            model: String::from("mock-1"),
        }
    }

    #[test]
    fn a_prompt_opens_the_run() -> Result<(), ProjectionError> {
        let mut projection = RunProjection::default();
        projection.apply(&event_at(
            1,
            Payload::PromptSubmitted {
                session: session(0),
                run: run(0),
                text: String::from("x"),
            },
        ))?;
        let projected = summary(&projection, run(0));
        assert_eq!(projected.session, Some(session(0)));
        assert_eq!(projected.model_calls, 0);
        Ok(())
    }

    #[test]
    fn model_and_tool_calls_accumulate() -> Result<(), ProjectionError> {
        let mut projection = RunProjection::default();
        projection.apply(&event_at(
            1,
            Payload::PromptSubmitted {
                session: session(0),
                run: run(0),
                text: String::from("x"),
            },
        ))?;
        projection.apply(&event_at(2, started(run(0))))?;
        projection.apply(&event_at(
            3,
            Payload::ModelCallFinished {
                run: run(0),
                provider: String::from("mock"),
                model: String::from("mock-1"),
                input_tokens: 100,
                output_tokens: 20,
                stop_reason: String::from("stop"),
            },
        ))?;
        projection.apply(&event_at(
            4,
            Payload::ToolCallStarted {
                run: run(0),
                tool: String::from("repl"),
                arguments: String::from("{}"),
            },
        ))?;
        projection.apply(&event_at(
            5,
            Payload::ToolCallFinished {
                run: run(0),
                tool: String::from("repl"),
                ok: false,
                summary: String::from("boom"),
            },
        ))?;
        projection.apply(&event_at(
            6,
            Payload::ErrorRecorded {
                session: session(0),
                run: Some(run(0)),
                code: String::from("tool.failed"),
                message: String::from("boom"),
            },
        ))?;

        let projected = summary(&projection, run(0));
        assert_eq!(projected.model_calls, 1);
        assert_eq!(projected.tool_calls, 1);
        assert_eq!(projected.tools_failed, 1);
        assert_eq!(projected.errors, 1);
        assert_eq!(projected.input_tokens, 100);
        assert_eq!(projected.output_tokens, 20);
        assert_eq!(projected.tokens(), 120);
        assert_eq!(projected.stop_reason.as_deref(), Some("stop"));
        Ok(())
    }

    #[test]
    fn an_event_for_an_unopened_run_is_refused() {
        let mut projection = RunProjection::default();
        let refused = projection.apply(&event_at(1, started(run(0))));
        assert!(
            matches!(refused, Err(ProjectionError::UnknownRun { .. })),
            "unexpected: {refused:?}"
        );
        assert!(projection.is_empty());
    }

    #[test]
    fn an_error_without_a_run_does_not_land_on_any_run() -> Result<(), ProjectionError> {
        let mut projection = RunProjection::default();
        projection.apply(&event_at(
            1,
            Payload::PromptSubmitted {
                session: session(0),
                run: run(0),
                text: String::from("x"),
            },
        ))?;
        projection.apply(&event_at(
            2,
            Payload::ErrorRecorded {
                session: session(0),
                run: None,
                code: String::from("daemon.startup"),
                message: String::from("no workspace"),
            },
        ))?;
        assert_eq!(summary(&projection, run(0)).errors, 0);
        Ok(())
    }
}
