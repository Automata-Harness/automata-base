//! The transcript: what a session said and did, rebuilt from its log.
//!
//! A resumed session has no process, no client and no stream. Everything it
//! knows is what its log holds, so the transcript is a fold over the payloads
//! and nothing else: the prompts the owner submitted, the model calls with what
//! they cost and why they ended, the tool calls with how they ended, the
//! boundaries where the context was compacted, and the failures that were
//! recorded. Fold the same log twice and the transcript is the same, which is
//! the property `replen replay` asserts of the projections and this module
//! inherits by being a function of the same rows.
//!
//! # What the log does not carry
//!
//! The words of a model's reply are not here, and that is the vocabulary's
//! shape rather than this module's choice: `model_call.finished` records the
//! usage and the stop reason, and the streamed prose travels on the display
//! channel instead of the log. A transcript that invented a reply from a token
//! count would be a transcript of something nobody said.
//!
//! # This is not the client's transcript
//!
//! `replen-tui`'s `Transcript` folds the protocol's event stream into drawable
//! entries: it has a cursor, an open reply and a width. This one folds the
//! session's own log into the record a daemon or a report needs, and it is what
//! "resume restores the transcript" means: the same facts, in the same order,
//! without the process that produced them.

use crate::replen_core::RunId;
use crate::replen_events::{Event, Payload, Seq};

/// One thing a session recorded, in log order.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Entry {
    /// The owner submitted a prompt.
    Prompt {
        /// The position in the log.
        seq: Seq,
        /// The prompt text, verbatim.
        text: String,
    },
    /// A model call ended.
    ModelCall {
        /// The position in the log.
        seq: Seq,
        /// The run it belongs to.
        run: RunId,
        /// The provider, as configured.
        provider: String,
        /// The model id, as the provider spells it.
        model: String,
        /// Prompt tokens, as the provider reported them.
        input_tokens: u64,
        /// Completion tokens, reasoning included.
        output_tokens: u64,
        /// Why the call ended, in the provider's vocabulary.
        stop_reason: String,
    },
    /// A tool call ended.
    ToolCall {
        /// The position in the log.
        seq: Seq,
        /// The run it belongs to.
        run: RunId,
        /// The tool's name.
        tool: String,
        /// Whether it succeeded.
        ok: bool,
        /// A one-line summary.
        summary: String,
    },
    /// The boundary where the context was compacted.
    Compaction {
        /// The position in the log.
        seq: Seq,
        /// How many messages left the transcript.
        dropped: u64,
        /// The identifiers the compacted conversation still carries.
        kept: Vec<String>,
    },
    /// A failure was recorded.
    Failure {
        /// The position in the log.
        seq: Seq,
        /// The stable code, which is what a reader branches on.
        code: String,
        /// What happened.
        message: String,
    },
}

impl Entry {
    /// The position in the log this entry came from.
    #[must_use]
    pub const fn seq(&self) -> Seq {
        match self {
            Self::Prompt { seq, .. }
            | Self::ModelCall { seq, .. }
            | Self::ToolCall { seq, .. }
            | Self::Compaction { seq, .. }
            | Self::Failure { seq, .. } => *seq,
        }
    }

    /// The tag of the fact this entry was drawn from.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Prompt { .. } => crate::replen_events::kinds::PROMPT_SUBMITTED,
            Self::ModelCall { .. } => crate::replen_events::kinds::MODEL_CALL_FINISHED,
            Self::ToolCall { .. } => crate::replen_events::kinds::TOOL_CALL_FINISHED,
            Self::Compaction { .. } => crate::replen_events::kinds::CONTEXT_COMPACTED,
            Self::Failure { .. } => crate::replen_events::kinds::ERROR_RECORDED,
        }
    }
}

/// A call that started and has not finished.
///
/// Held open while the fold runs, and reported as a [`crate::replen_session::Notice`] at the
/// end. A start with no finish is what a process killed inside a turn leaves
/// behind, and it is the one shape of truncation this log can show.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Open {
    /// A model call started and did not finish.
    Model {
        /// The position of the start.
        seq: Seq,
        /// The run it belongs to.
        run: RunId,
    },
    /// A tool call started and did not finish.
    Tool {
        /// The position of the start.
        seq: Seq,
        /// The run it belongs to.
        run: RunId,
        /// The tool's name.
        tool: String,
    },
}

/// The transcript, and the calls still open, as one fold.
///
/// One fold rather than two passes, because both answers come from the same
/// rows in the same order, and a second walk of the log is a second chance for
/// the two to disagree about what happened.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Fold {
    /// The entries, in log order.
    pub(crate) entries: Vec<Entry>,
    /// The calls that started and have not finished, in the order they started.
    pub(crate) open: Vec<Open>,
}

impl Fold {
    /// Fold one event in.
    pub(crate) fn apply(&mut self, event: &Event) {
        match &event.payload {
            Payload::PromptSubmitted { text, .. } => self.entries.push(Entry::Prompt {
                seq: event.seq,
                text: text.clone(),
            }),
            Payload::ModelCallStarted { run, .. } => self.open.push(Open::Model {
                seq: event.seq,
                run: *run,
            }),
            Payload::ModelCallFinished {
                run,
                provider,
                model,
                input_tokens,
                output_tokens,
                stop_reason,
            } => {
                self.close_model(*run);
                self.entries.push(Entry::ModelCall {
                    seq: event.seq,
                    run: *run,
                    provider: provider.clone(),
                    model: model.clone(),
                    input_tokens: *input_tokens,
                    output_tokens: *output_tokens,
                    stop_reason: stop_reason.clone(),
                });
            }
            Payload::ToolCallStarted { run, tool, .. } => self.open.push(Open::Tool {
                seq: event.seq,
                run: *run,
                tool: tool.clone(),
            }),
            Payload::ToolCallFinished {
                run,
                tool,
                ok,
                summary,
            } => {
                self.close_tool(*run, tool);
                self.entries.push(Entry::ToolCall {
                    seq: event.seq,
                    run: *run,
                    tool: tool.clone(),
                    ok: *ok,
                    summary: summary.clone(),
                });
            }
            Payload::ContextCompacted { dropped, kept, .. } => {
                self.entries.push(Entry::Compaction {
                    seq: event.seq,
                    dropped: *dropped,
                    kept: kept.clone(),
                });
            }
            Payload::ErrorRecorded { code, message, .. } => self.entries.push(Entry::Failure {
                seq: event.seq,
                code: code.clone(),
                message: message.clone(),
            }),
            _ => {}
        }
    }

    /// Settle the earliest open call for a run.
    ///
    /// Earliest rather than latest, because a run that made two calls has two
    /// starts and two finishes, and pairing them in order is the only pairing
    /// the log supports. A finish with no start leaves the list alone: the
    /// projection already refused that log, so this is unreachable for a log
    /// that was folded by [`crate::replen_session::Session`].
    fn close_model(&mut self, run: RunId) {
        let found = self
            .open
            .iter()
            .position(|open| matches!(open, Open::Model { run: r, .. } if *r == run));
        if let Some(index) = found {
            let _ = self.open.remove(index);
        }
    }

    /// Settle the earliest open call for a run and a tool.
    fn close_tool(&mut self, run: RunId, tool: &str) {
        let found = self.open.iter().position(
            |open| matches!(open, Open::Tool { run: r, tool: t, .. } if *r == run && t == tool),
        );
        if let Some(index) = found {
            let _ = self.open.remove(index);
        }
    }
}
