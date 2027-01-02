//! The recorded model: a transcript replayed through the real adapter.
//!
//! The model is a fixture, and everything under it is real. [`ModelStep::script`] turns a
//! list of [`ModelStep`] into the wire bodies the `OI` adapter parses, and
//! [`crate::replen_evals::runner`] hands them to [`crate::replen_provider::ScriptedTransport`], so the
//! thing an eval exercises is the shipped adapter and the shipped turn loop.
//! The alternative - a fake [`crate::replen_provider::Provider`] that answers
//! [`crate::replen_provider::Completion`] directly - would skip the parser every real
//! turn goes through, and an eval that cannot fail on a parsing regression is
//! an eval of the fake.
//!
//! # Fixed numbers
//!
//! Every turn reports the same token counts, so the ledger settles at the same
//! figure twice. A transcript that let a provider report its own usage would
//! make the budget assertions host-dependent for no gain: what the eval checks
//! is that the loop *charges* what arrived, not what a particular number is.
//!
//! # A refusal is a step too
//!
//! [`ModelStep::Refuse`] is a provider failure before a body: a 429, a 503 or a
//! transport error. That is how the retry evals reach the retry path without a
//! socket, and it is why [`ModelStep`] is an enum rather than a turn with a
//! status field.

use crate::replen_provider::{Error, Scripted, TurnEnd};

/// How a recorded provider refuses before a body exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A 429 with no `retry-after`.
    RateLimited,
    /// A 5xx.
    Server {
        /// The status.
        status: u16,
    },
    /// A transport failure.
    Transport,
}

impl Refusal {
    /// The transport step this refusal plays.
    #[must_use]
    pub fn script(self) -> Scripted {
        match self {
            Self::RateLimited => Scripted::status(
                429,
                "{\"error\":{\"message\":\"the fixture is rate limited\"}}",
            ),
            Self::Server { status } => {
                Scripted::status(status, "{\"error\":{\"message\":\"the fixture failed\"}}")
            }
            Self::Transport => Scripted::refuse(Error::Transport {
                message: String::from("the fixture transport failed"),
            }),
        }
    }
}

/// The prompt tokens every recorded turn reports.
pub const INPUT_TOKENS: u64 = 12;

/// The output tokens every recorded turn reports.
pub const OUTPUT_TOKENS: u64 = 7;

/// One tool call the recorded model makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// The call id the result is keyed by.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The arguments, as JSON text.
    pub arguments: String,
}

impl Call {
    /// A call with `arguments` as JSON text.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }
}

/// One step of the recorded transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelStep {
    /// The model answers, optionally asking for tools first.
    Turn {
        /// The answer text.
        text: String,
        /// The tool calls, in the order the model asked for them.
        calls: Vec<Call>,
        /// How the turn ends. [`TurnEnd::ToolCalls`] when `calls` is not empty.
        end: TurnEnd,
    },
    /// The provider refuses before any body.
    Refuse(Refusal),
}

impl ModelStep {
    /// A turn that answers `text` and asks for no tools.
    #[must_use]
    pub fn answer(text: impl Into<String>) -> Self {
        Self::Turn {
            text: text.into(),
            calls: Vec::new(),
            end: TurnEnd::Answer,
        }
    }

    /// A turn that asks for `calls`.
    #[must_use]
    pub const fn tools(calls: Vec<Call>) -> Self {
        Self::Turn {
            text: String::new(),
            calls,
            end: TurnEnd::ToolCalls,
        }
    }

    /// A turn that ends for `end` with no tool calls.
    #[must_use]
    pub const fn ended(end: TurnEnd) -> Self {
        Self::Turn {
            text: String::new(),
            calls: Vec::new(),
            end,
        }
    }

    /// The wire body this step plays, or the refusal it makes.
    #[must_use]
    pub fn script(&self) -> Scripted {
        match self {
            Self::Refuse(refusal) => refusal.script(),
            Self::Turn { text, calls, end } => Scripted::body(body(text, calls, *end)),
        }
    }
}

/// The `OI` streaming body for one turn.
///
/// Built by hand rather than through the adapter's own encoder: the adapter is
/// the thing under test, and a body produced by its encoder would agree with a
/// decoder that was wrong in the same way. The shape is the one
/// `crates/replen-agent/tests/support` records, because two fixtures of the same
/// wire are two chances to disagree.
fn body(text: &str, calls: &[Call], end: TurnEnd) -> String {
    let mut body = String::new();
    if !text.is_empty() {
        push(
            &mut body,
            &serde_json::json!({
                "choices": [{ "delta": { "content": text } }]
            }),
        );
    }
    for (index, call) in calls.iter().enumerate() {
        push(
            &mut body,
            &serde_json::json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": index,
                            "id": call.id,
                            "function": {
                                "name": call.name,
                                "arguments": call.arguments,
                            }
                        }]
                    }
                }]
            }),
        );
    }
    push(
        &mut body,
        &serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": INPUT_TOKENS,
                "completion_tokens": OUTPUT_TOKENS,
            }
        }),
    );
    push(
        &mut body,
        &serde_json::json!({
            "choices": [{ "delta": {}, "finish_reason": reason(end) }]
        }),
    );
    body.push_str("data: [DONE]\n\n");
    body
}

/// Append one `data:` event carrying `value`.
fn push(body: &mut String, value: &serde_json::Value) {
    body.push_str("data: ");
    body.push_str(&value.to_string());
    body.push_str("\n\n");
}

/// The wire's word for a turn end.
const fn reason(end: TurnEnd) -> &'static str {
    match end {
        TurnEnd::Answer => "stop",
        TurnEnd::ToolCalls => "tool_calls",
        TurnEnd::Length => "length",
        TurnEnd::Filtered => "content_filter",
    }
}
