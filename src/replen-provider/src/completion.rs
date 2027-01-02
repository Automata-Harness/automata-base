//! What a caller sees: text, tool calls, usage, and how the turn ended.
//!
//! # The rule this module exists to keep
//!
//! No provider detail crosses this boundary. There is no `finish_reason` here,
//! no `prompt_tokens`, no `cached_tokens`, no `delta`, and no provider's name
//! for a cache hit. A caller reads [`TurnEnd`], which says what the *turn* did,
//! and [`Usage`], which is one shape for every provider. `tests/quirks.rs`
//! proves it mechanically: it serialises a [`Completion`] and fails on any
//! provider field name in the result.
//!
//! The two names that survive are `length` and `filtered`, and they survive
//! because they describe the turn rather than the wire: a turn that stopped
//! because the model ran out of output is a different thing for the caller to
//! do than a turn that finished, whatever the provider called it.
//!
//! # Why `arguments` is text
//!
//! [`ToolCall::arguments`] is validated JSON text, not a `serde_json::Value`.
//! The adapter parses it to prove it is well formed and then hands the original
//! bytes on, because the model's next turn expects to see its own call echoed
//! back unchanged, and re-serialising a `Value` reorders keys.

use serde::{Deserialize, Serialize};

use crate::replen_provider::message::ReasoningBlock;
use crate::replen_provider::usage::Usage;

/// One tool call the model asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The identifier to answer with.
    ///
    /// Equal to [`ToolCall::name`] when the provider has no call ids, which is
    /// the Ollama shape: the name is the only handle the model gave, so it is
    /// the handle the answer quotes.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The arguments, as validated JSON text. `{}` for a tool that takes none.
    pub arguments: String,
}

impl ToolCall {
    /// A call from its parts.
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

    /// Whether the provider had no call id, so the name is the handle.
    #[must_use]
    pub fn identified_by_name(&self) -> bool {
        self.id == self.name
    }
}

/// How a turn ended, in the harness's vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The model finished its answer.
    Answer,
    /// The model asked for tools. Dispatch them, then call again.
    ToolCalls,
    /// The model hit its output limit.
    Length,
    /// The provider's own filter cut the turn off.
    Filtered,
}

impl TurnEnd {
    /// Whether the caller has tools to run.
    #[must_use]
    pub const fn wants_tools(self) -> bool {
        matches!(self, Self::ToolCalls)
    }
}

/// A finished turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    /// The answer text, every fragment concatenated.
    pub text: String,
    /// The tool calls, in the order the model asked for them.
    pub tool_calls: Vec<ToolCall>,
    /// The counts.
    pub usage: Usage,
    /// How the turn ended.
    pub end: TurnEnd,
    /// Whether the stream was cut off mid-value.
    ///
    /// A truncated turn is not a failed one: the text that arrived is real and
    /// the tokens are billed. What it does mean is that a tool call the model
    /// had begun was never closed, so it is absent from
    /// [`Completion::tool_calls`] and must not be dispatched.
    pub truncated: bool,
    /// Provider-native reasoning blocks, echoed back unchanged on the next
    /// request. Not serialised: provider details never cross this boundary's
    /// JSON shape.
    #[serde(skip)]
    pub reasoning: Vec<ReasoningBlock>,
}

impl Completion {
    /// A turn with nothing in it.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            text: String::new(),
            tool_calls: Vec::new(),
            usage: Usage::ZERO,
            end: TurnEnd::Answer,
            truncated: false,
            reasoning: Vec::new(),
        }
    }

    /// Whether the caller has tools to run.
    #[must_use]
    pub const fn wants_tools(&self) -> bool {
        self.end.wants_tools()
    }
}

/// One item of a streaming turn.
///
/// Text and tool calls arrive as they are produced; usage arrives as the
/// provider reports it, each report already folded into the running total; and
/// [`Event::End`] is the last item. A caller that only wants the finished turn
/// drains the stream with [`crate::replen_provider::EventStream::collect`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A fragment of the answer text.
    Text {
        /// The fragment. Never empty: an empty delta is not an event.
        fragment: String,
    },
    /// A fragment of provider reasoning/thinking text.
    Reasoning {
        /// The fragment. Never empty; never appended to `Completion::text`.
        fragment: String,
    },
    /// A complete tool call, with its arguments already validated.
    ToolCall(ToolCall),
    /// The usage so far, cumulative.
    Usage(Usage),
    /// A completed provider-native reasoning block to preserve for the next
    /// request. It is not answer text.
    ReasoningBlock(ReasoningBlock),
    /// The turn ended. Nothing follows it.
    End(TurnEnd),
}

#[cfg(test)]
mod tests {
    use super::{Completion, Event, ToolCall, TurnEnd};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_turn_that_asked_for_tools_wants_them() -> Fallible {
        let mut completion = Completion::empty();
        assert!(!completion.wants_tools());
        completion.end = TurnEnd::ToolCalls;
        assert!(completion.wants_tools());
        assert!(completion.end.wants_tools());
        assert!(!TurnEnd::Answer.wants_tools());
        Ok(())
    }

    #[test]
    fn a_call_without_an_id_is_identified_by_its_name() -> Fallible {
        let named = ToolCall::new("repl", "repl", "{}");
        assert!(named.identified_by_name());
        let identified = ToolCall::new("call_1", "repl", "{}");
        assert!(!identified.identified_by_name());
        Ok(())
    }

    #[test]
    fn a_completion_serialises_without_a_provider_field_name() -> Fallible {
        // The narrow form of the leak test; `tests/quirks.rs` holds the wide
        // one, which drives a real stream first.
        let completion = Completion {
            text: String::from("hello"),
            tool_calls: vec![ToolCall::new("call_1", "repl", "{\"code\":\"1\"}")],
            end: TurnEnd::ToolCalls,
            ..Completion::empty()
        };
        let json = serde_json::to_string(&completion)?;
        for forbidden in [
            "finish_reason",
            "prompt_tokens",
            "completion_tokens",
            "cached_tokens",
            "prompt_cache_hit_tokens",
            "reasoning_tokens",
            "delta",
            "choices",
        ] {
            assert!(
                !json.contains(forbidden),
                "`{forbidden}` leaked into {json}"
            );
        }
        Ok(())
    }

    #[test]
    fn an_end_event_carries_the_end_and_nothing_else() -> Fallible {
        // `End` is a bare terminator: the only thing it carries is which end it
        // was. Two different ends are two different items, a terminator is not
        // a text fragment that happens to spell one, and the word a caller
        // reads for it is the harness's rather than the wire's.
        assert_ne!(Event::End(TurnEnd::Length), Event::End(TurnEnd::Filtered));
        assert_ne!(Event::End(TurnEnd::Answer), Event::End(TurnEnd::ToolCalls));
        assert_ne!(
            Event::End(TurnEnd::Answer),
            Event::Text {
                fragment: String::from("answer"),
            }
        );
        let json = serde_json::to_string(&Completion {
            end: TurnEnd::Length,
            ..Completion::empty()
        })?;
        assert!(json.contains("\"length\""), "{json}");
        assert!(!json.contains("finish_reason"), "{json}");
        Ok(())
    }
}
