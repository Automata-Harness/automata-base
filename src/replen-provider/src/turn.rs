//! The turn builder: frames in, events and a completion out.
//!
//! This is where the quirks are actually handled, and where the rule from
//! `SPEC.md` section 7.1 lives: **the adapter decides on the accumulated calls,
//! not on the finish reason.** A stream that carried two tool calls and then
//! said `stop` is a completed tool turn, because two calls came out of it; the
//! word on the wire is a claim, and the calls are evidence.
//!
//! # The end-of-stream table
//!
//! The one place where the wire's claim *is* believed is a cut-off turn, and
//! only to decide whether an unfinished tool call is a truncation or a defect:
//!
//! | finish recorded | `[DONE]` seen | open call unparseable | result |
//! |---|---|---|---|
//! | `length` or `content_filter` | either | yes | dropped, turn marked truncated |
//! | a reason the adapter knows, other than a cut | either | yes | `provider.bad_response` |
//! | none, or a reason the adapter does not know | yes | yes | `provider.bad_response` |
//! | none, or a reason the adapter does not know | no | yes | dropped, turn marked truncated |
//!
//! The first row is the truncated-arguments quirk: the provider said it ran out
//! of room, so half a JSON object is the expected shape and not a defect. The
//! third and fourth rows are the difference between "the provider claimed to
//! finish and sent junk" and "the connection dropped", which `docs/providers.md`
//! and the fixture set would otherwise disagree about.
//!
//! An unknown `finish_reason` sits on the fourth row rather than the second
//! because a word this adapter cannot read is not a claim that the turn ended:
//! what separates a drop from a defect is a reason the adapter understands or
//! the stream's own terminator, and an invented word is neither. The rows are
//! pinned by fixtures rather than by this comment:
//! `tool_calls_stream_truncated_arguments_are_not_dispatchable` is the first;
//! `tool_calls_stream_stop_with_no_done_and_an_unclosed_call_is_a_bad_response`
//! is the second without `[DONE]`, and
//! `a_finished_turn_with_broken_arguments_is_a_bad_response` covers it with;
//! `tool_calls_stream_done_with_an_unclosed_call_is_a_bad_response` is the
//! third, and `tool_calls_stream_open_call_on_a_dropped_connection_is_dropped`
//! with `tool_calls_stream_unknown_finish_with_no_done_is_dropped` are the
//! fourth.
//!
//! # Why a truncated call is dropped rather than reported
//!
//! `docs/providers.md` says a stream that stops inside a value produces "a
//! truncated turn with no dispatchable call", and that "A half-written
//! `write_file` is exactly the call that must never run". Both are satisfied by
//! dropping it: the turn says `truncated`, the text and the usage that arrived
//! are kept, and the half-written arguments never become a call anybody could
//! run. Reporting it and hoping the caller checks is the version of this that
//! dispatches `write_file` with half its arguments.

use crate::replen_provider::completion::{Completion, Event, ToolCall, TurnEnd};
use crate::replen_provider::error::Error;
use crate::replen_provider::frame::{Frame, WireFinish};
use crate::replen_provider::message::ReasoningBlock;
use crate::replen_provider::usage::Usage;

/// A tool call being assembled.
#[derive(Clone, Debug)]
struct OpenCall {
    index: Option<u32>,
    id: Option<String>,
    name: String,
    arguments: String,
}

/// A reasoning block being assembled from stream frames.
#[derive(Clone, Debug)]
struct OpenReasoning {
    index: Option<u32>,
    kind: String,
    text: String,
    signature: String,
}

/// Whether the stream's own terminator arrived.
#[derive(Clone, Copy)]
pub enum StreamEnd {
    /// The connection stopped without a terminator.
    Stopped,
    /// The stream saw its own terminator.
    SawDone,
}

#[derive(Clone, Copy)]
enum Strictness {
    Lenient,
    Strict,
}

/// Assembles one turn from its frames.
#[derive(Clone, Debug, Default)]
pub struct TurnBuilder {
    text: String,
    calls: Vec<ToolCall>,
    open: Vec<OpenCall>,
    reasoning: Vec<ReasoningBlock>,
    open_reasoning: Vec<OpenReasoning>,
    usage: Usage,
    finish: Option<WireFinish>,
    truncated: bool,
    ended: bool,
}

impl TurnBuilder {
    /// A builder with nothing assembled.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Apply one frame, returning the events it produced.
    pub(crate) fn apply(&mut self, frame: Frame) -> Result<Vec<Event>, Error> {
        match frame {
            Frame::Text { fragment } => {
                if fragment.is_empty() {
                    return Ok(Vec::new());
                }
                self.text.push_str(&fragment);
                Ok(vec![Event::Text { fragment }])
            }
            Frame::Reasoning { fragment } => {
                if fragment.is_empty() {
                    return Ok(Vec::new());
                }
                if let Some(open) = self.open_reasoning.last_mut() {
                    open.text.push_str(&fragment);
                } else {
                    self.open_reasoning.push(OpenReasoning {
                        index: None,
                        kind: String::from("reasoning_content"),
                        text: fragment.clone(),
                        signature: String::new(),
                    });
                }
                Ok(vec![Event::Reasoning { fragment }])
            }
            Frame::ReasoningStart {
                index,
                kind,
                payload,
            } => {
                let thinking = kind == "thinking";
                self.open_reasoning.push(OpenReasoning {
                    index,
                    kind,
                    text: if thinking {
                        payload.clone()
                    } else {
                        String::new()
                    },
                    signature: if thinking { String::new() } else { payload },
                });
                Ok(Vec::new())
            }
            Frame::ReasoningText { index, fragment } => {
                let position = self.reasoning_position(index);
                if let Some(position) = position {
                    self.open_reasoning[position].text.push_str(&fragment);
                }
                if fragment.is_empty() {
                    Ok(Vec::new())
                } else {
                    Ok(vec![Event::Reasoning { fragment }])
                }
            }
            Frame::ReasoningSignature { index, signature } => {
                if let Some(position) = self.reasoning_position(index) {
                    self.open_reasoning[position].signature.push_str(&signature);
                }
                Ok(Vec::new())
            }
            Frame::ReasoningEnd { index } => {
                let Some(position) = self.reasoning_position(index) else {
                    return Ok(Vec::new());
                };
                let open = self.open_reasoning.remove(position);
                let block = ReasoningBlock {
                    kind: open.kind,
                    text: open.text,
                    signature: open.signature,
                };
                self.reasoning.push(block.clone());
                Ok(vec![Event::ReasoningBlock(block)])
            }
            Frame::Usage(report) => {
                self.usage.merge(&report);
                Ok(vec![Event::Usage(self.usage)])
            }
            Frame::ToolCallStart { index, id, name } => self.start(index, id, name),
            Frame::ToolCallArguments { index, fragment } => self.arguments(index, &fragment),
            Frame::ToolCallEnd { index, id } => {
                self.position(index, id.as_deref()).map_or_else(
                    || Ok(Vec::new()),
                    // An end for a call that was already closed by the start
                    // of the next one: the wire is repeating itself, not
                    // ending a call.
                    |position| self.close(position, Strictness::Strict),
                )
            }
            Frame::Finish(reason) => {
                self.finish = Some(reason);
                Ok(Vec::new())
            }
            Frame::Error { status, message } => {
                self.truncated = true;
                Err(Error::Server { status, message })
            }
        }
    }

    /// End the turn, returning the events that close it.
    ///
    /// `saw_done` is whether the stream's own terminator arrived, which is what
    /// separates "the provider said it was finished" from "the connection
    /// stopped".
    pub(crate) fn finish(&mut self, end: StreamEnd) -> Result<Vec<Event>, Error> {
        let saw_done = matches!(end, StreamEnd::SawDone);
        if self.ended {
            return Ok(Vec::new());
        }
        self.ended = true;
        let cut = self.finish.is_some_and(WireFinish::is_cut);
        let claimed = self.finish.is_some_and(WireFinish::is_known);
        let strict = if !cut && (claimed || saw_done) {
            Strictness::Strict
        } else {
            Strictness::Lenient
        };
        if !claimed && !saw_done {
            // The stream stopped without saying anything this adapter can read
            // as an ending: the turn is a prefix of one, whatever the calls
            // look like.
            self.truncated = true;
        }
        let mut events = Vec::new();
        let open_reasoning = std::mem::take(&mut self.open_reasoning);
        for open in open_reasoning {
            let block = ReasoningBlock {
                kind: open.kind,
                text: open.text,
                signature: open.signature,
            };
            self.reasoning.push(block.clone());
            events.push(Event::ReasoningBlock(block));
        }
        // In start order: the model's next turn assumes the calls it asked for
        // come back in the order it asked for them.
        while !self.open.is_empty() {
            events.extend(self.close(0, strict)?);
        }
        events.push(Event::End(self.completion().end));
        Ok(events)
    }

    /// What has been assembled so far.
    pub(crate) fn completion(&self) -> Completion {
        Completion {
            text: self.text.clone(),
            tool_calls: self.calls.clone(),
            usage: self.usage,
            end: self.end(),
            truncated: self.truncated,
            reasoning: self.reasoning.clone(),
        }
    }

    /// The open reasoning block a frame belongs to.
    fn reasoning_position(&self, index: Option<u32>) -> Option<usize> {
        index.map_or_else(
            || self.open_reasoning.len().checked_sub(1),
            |index| {
                self.open_reasoning
                    .iter()
                    .rposition(|open| open.index == Some(index))
            },
        )
    }

    /// Mark the turn as cut off, for a failure the stream reported.
    pub(crate) const fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    /// How the turn ended, from what was assembled rather than from the wire.
    const fn end(&self) -> TurnEnd {
        if !self.calls.is_empty() {
            return TurnEnd::ToolCalls;
        }
        match self.finish {
            Some(WireFinish::Length) => TurnEnd::Length,
            Some(WireFinish::Filtered) => TurnEnd::Filtered,
            _ => TurnEnd::Answer,
        }
    }

    /// A call begins, or a fragment of one names it.
    fn start(
        &mut self,
        index: Option<u32>,
        id: Option<String>,
        name: String,
    ) -> Result<Vec<Event>, Error> {
        if let Some(position) = self.position(index, id.as_deref()) {
            let open = &mut self.open[position];
            let same_id = match (&open.id, &id) {
                (Some(held), Some(arrived)) => held == arrived,
                _ => true,
            };
            let renamed = !open.name.is_empty() && !name.is_empty() && open.name != name;
            if same_id && !renamed {
                // A continuation that repeats what it already told us.
                if open.id.is_none() {
                    open.id = id;
                }
                if open.name.is_empty() {
                    open.name = name;
                }
                return Ok(Vec::new());
            }
            // A new call at a position that is already taken: the provider
            // serialised them, or reused the slot. The earlier one is
            // complete.
            let events = self.close(position, Strictness::Strict)?;
            self.open.push(OpenCall {
                index,
                id,
                name,
                arguments: String::new(),
            });
            Ok(events)
        } else {
            self.open.push(OpenCall {
                index,
                id,
                name,
                arguments: String::new(),
            });
            Ok(Vec::new())
        }
    }

    /// A fragment of a call's arguments.
    fn arguments(&mut self, index: Option<u32>, fragment: &str) -> Result<Vec<Event>, Error> {
        match self.position(index, None) {
            Some(position) => {
                if let Some(open) = self.open.get_mut(position) {
                    open.arguments.push_str(fragment);
                }
                Ok(Vec::new())
            }
            None => Err(Error::bad_response(
                "a tool-call argument fragment arrived before the call it belongs to",
            )),
        }
    }

    /// The open call a frame belongs to.
    ///
    /// The position is the last call that matches, because a provider that
    /// reuses an index is talking about the most recent call at that index.
    fn position(&self, index: Option<u32>, id: Option<&str>) -> Option<usize> {
        if let Some(id) = id
            && let Some(position) = self
                .open
                .iter()
                .rposition(|open| open.id.as_deref() == Some(id))
        {
            return Some(position);
        }
        index.map_or_else(
            // No position and no id: the most recent call, which is the only
            // one a provider that sends neither can mean.
            || self.open.len().checked_sub(1),
            |index| self.open.iter().rposition(|open| open.index == Some(index)),
        )
    }

    /// Close the open call at `position`.
    fn close(&mut self, position: usize, strict: Strictness) -> Result<Vec<Event>, Error> {
        if position >= self.open.len() {
            return Ok(Vec::new());
        }
        let open = self.open.remove(position);
        match completed(open) {
            Ok(call) => {
                self.calls.push(call.clone());
                Ok(vec![Event::ToolCall(call)])
            }
            Err((broken, reason)) => {
                if matches!(strict, Strictness::Strict) {
                    let name = if broken.name.is_empty() {
                        "<unnamed>"
                    } else {
                        broken.name.as_str()
                    };
                    return Err(Error::bad_response(format!(
                        "the tool call `{name}` {reason}"
                    )));
                }
                self.truncated = true;
                Ok(Vec::new())
            }
        }
    }
}

/// Turn an assembled call into a [`ToolCall`], or hand it back with the reason.
///
/// The two normalisations from the quirk list happen here: no arguments and
/// `null` arguments both become `{}`, and a call with no id is identified by
/// its name.
fn completed(open: OpenCall) -> Result<ToolCall, (OpenCall, &'static str)> {
    if open.name.is_empty() {
        return Err((open, "has no name, so nothing can be called"));
    }
    let arguments = normalise_arguments(&open.arguments);
    if serde_json::from_str::<serde_json::Value>(&arguments).is_err() {
        return Err((open, "ended with arguments that are not JSON"));
    }
    let id = match &open.id {
        Some(id) => id.clone(),
        None => open.name.clone(),
    };
    Ok(ToolCall::new(id, open.name, arguments))
}

/// The arguments of a call that takes none, in the one shape they have.
fn normalise_arguments(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return String::from("{}");
    }
    raw.to_owned()
}

#[cfg(test)]
mod tests {
    use super::{StreamEnd, TurnBuilder};
    use crate::replen_provider::completion::{Event, ToolCall, TurnEnd};
    use crate::replen_provider::frame::{Frame, WireFinish};
    use crate::replen_provider::usage::Usage;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn start(id: &str, name: &str) -> Frame {
        Frame::ToolCallStart {
            index: None,
            id: Some(String::from(id)),
            name: String::from(name),
        }
    }

    fn arguments(fragment: &str) -> Frame {
        Frame::ToolCallArguments {
            index: None,
            fragment: String::from(fragment),
        }
    }

    #[test]
    fn a_turn_with_no_calls_ends_as_an_answer() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::Text {
            fragment: String::from("hi"),
        })?;
        builder.apply(Frame::Finish(WireFinish::Stop))?;
        builder.finish(StreamEnd::SawDone)?;
        assert_eq!(builder.completion().end, TurnEnd::Answer);
        assert_eq!(builder.completion().text, "hi");
        Ok(())
    }

    #[test]
    fn a_stop_after_a_call_is_a_tool_turn() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(start("call_1", "repl"))?;
        builder.apply(arguments("{}"))?;
        builder.apply(Frame::Finish(WireFinish::Stop))?;
        builder.finish(StreamEnd::SawDone)?;
        let completion = builder.completion();
        assert_eq!(completion.end, TurnEnd::ToolCalls);
        assert_eq!(completion.tool_calls.len(), 1);
        Ok(())
    }

    #[test]
    fn calls_close_in_the_order_they_started() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::ToolCallStart {
            index: Some(0),
            id: Some(String::from("a")),
            name: String::from("repl"),
        })?;
        builder.apply(Frame::ToolCallStart {
            index: Some(1),
            id: Some(String::from("b")),
            name: String::from("repl"),
        })?;
        builder.apply(Frame::ToolCallArguments {
            index: Some(1),
            fragment: String::from("{\"n\":2}"),
        })?;
        builder.apply(Frame::ToolCallArguments {
            index: Some(0),
            fragment: String::from("{\"n\":1}"),
        })?;
        builder.apply(Frame::Finish(WireFinish::ToolCalls))?;
        builder.finish(StreamEnd::SawDone)?;
        let ids: Vec<String> = builder
            .completion()
            .tool_calls
            .iter()
            .map(|call| call.id.clone())
            .collect();
        assert_eq!(ids, vec!["a", "b"], "interleaved calls keep their order");
        Ok(())
    }

    #[test]
    fn a_reused_index_starts_a_new_call() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::ToolCallStart {
            index: Some(0),
            id: Some(String::from("a")),
            name: String::from("repl"),
        })?;
        builder.apply(arguments("{\"n\":1}"))?;
        builder.apply(Frame::ToolCallStart {
            index: Some(0),
            id: Some(String::from("b")),
            name: String::from("repl"),
        })?;
        builder.apply(arguments("{\"n\":2}"))?;
        builder.apply(Frame::Finish(WireFinish::ToolCalls))?;
        builder.finish(StreamEnd::SawDone)?;
        assert_eq!(builder.completion().tool_calls.len(), 2);
        Ok(())
    }

    #[test]
    fn a_call_with_no_id_is_named() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::ToolCallStart {
            index: None,
            id: None,
            name: String::from("repl"),
        })?;
        builder.apply(arguments("{}"))?;
        builder.apply(Frame::Finish(WireFinish::ToolCalls))?;
        builder.finish(StreamEnd::SawDone)?;
        let calls = builder.completion().tool_calls;
        assert_eq!(calls, vec![ToolCall::new("repl", "repl", "{}")]);
        Ok(())
    }

    #[test]
    fn arguments_that_are_null_are_an_empty_object() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(start("c", "list_files"))?;
        builder.apply(arguments("null"))?;
        builder.apply(Frame::Finish(WireFinish::ToolCalls))?;
        builder.finish(StreamEnd::SawDone)?;
        assert_eq!(builder.completion().tool_calls[0].arguments, "{}");
        Ok(())
    }

    #[test]
    fn a_cut_turn_drops_the_call_it_cut() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(start("c", "write_file"))?;
        builder.apply(arguments("{\"path\": \"/tmp/x\", \"contents\": \"half"))?;
        builder.apply(Frame::Finish(WireFinish::Length))?;
        builder.finish(StreamEnd::SawDone)?;
        let completion = builder.completion();
        assert!(completion.truncated);
        assert!(
            completion.tool_calls.is_empty(),
            "a truncated call must not be dispatchable"
        );
        assert_eq!(completion.end, TurnEnd::Length);
        Ok(())
    }

    #[test]
    fn a_finished_turn_with_broken_arguments_is_a_bad_response() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(start("c", "write_file"))?;
        builder.apply(arguments("{\"path\":"))?;
        builder.apply(Frame::Finish(WireFinish::Stop))?;
        let error = builder.finish(StreamEnd::SawDone).err();
        assert!(
            matches!(
                error,
                Some(crate::replen_provider::error::Error::BadResponse { .. })
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_stream_that_just_stopped_is_truncated() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::Text {
            fragment: String::from("half an ans"),
        })?;
        builder.finish(StreamEnd::Stopped)?;
        let completion = builder.completion();
        assert!(completion.truncated);
        assert_eq!(completion.text, "half an ans");
        Ok(())
    }

    #[test]
    fn usage_reports_are_folded_into_the_running_total() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::Usage(Usage {
            input: 100,
            output: 20,
            ..Usage::ZERO
        }))?;
        let events = builder.apply(Frame::Usage(Usage {
            input: 100,
            output: 20,
            cache_read: 64,
            ..Usage::ZERO
        }))?;
        assert_eq!(
            events,
            vec![Event::Usage(Usage {
                input: 100,
                output: 20,
                cache_read: 64,
                ..Usage::ZERO
            })]
        );
        Ok(())
    }

    #[test]
    fn an_error_frame_fails_the_turn_and_keeps_the_text() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::Text {
            fragment: String::from("half an ans"),
        })?;
        let error = builder
            .apply(Frame::Error {
                status: 500,
                message: String::from("upstream reset"),
            })
            .err();
        assert!(
            matches!(
                error,
                Some(crate::replen_provider::error::Error::Server { status: 500, .. })
            ),
            "unexpected: {error:?}"
        );
        assert!(builder.completion().truncated);
        assert_eq!(builder.completion().text, "half an ans");
        Ok(())
    }

    #[test]
    fn finishing_twice_emits_no_second_end() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::Finish(WireFinish::Stop))?;
        let first = builder.finish(StreamEnd::SawDone)?;
        assert_eq!(first, vec![Event::End(TurnEnd::Answer)]);
        assert_eq!(builder.finish(StreamEnd::SawDone)?, []);
        Ok(())
    }

    #[test]
    fn an_argument_fragment_with_no_call_is_a_bad_response() -> Fallible {
        let mut builder = TurnBuilder::new();
        let error = builder.apply(arguments("{}")).err();
        assert!(
            matches!(
                error,
                Some(crate::replen_provider::error::Error::BadResponse { .. })
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn reasoning_blocks_are_assembled_and_preserved_verbatim() -> Fallible {
        let mut builder = TurnBuilder::new();
        builder.apply(Frame::ReasoningStart {
            index: Some(0),
            kind: String::from("thinking"),
            payload: String::new(),
        })?;
        builder.apply(Frame::ReasoningText {
            index: Some(0),
            fragment: String::from("weigh "),
        })?;
        builder.apply(Frame::ReasoningText {
            index: Some(0),
            fragment: String::from("options"),
        })?;
        builder.apply(Frame::ReasoningSignature {
            index: Some(0),
            signature: String::from("sig-xyz"),
        })?;
        let events = builder.apply(Frame::ReasoningEnd { index: Some(0) })?;
        assert!(matches!(
            events.last(),
            Some(Event::ReasoningBlock(block))
                if block.kind == "thinking"
                    && block.text == "weigh options"
                    && block.signature == "sig-xyz"
        ));
        assert_eq!(builder.completion().text, "");
        assert_eq!(builder.completion().reasoning.len(), 1);
        assert_eq!(builder.completion().reasoning[0].signature, "sig-xyz");
        Ok(())
    }
}
