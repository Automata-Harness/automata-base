//! The messages decoder and body builder: the third protocol module.
//!
//! # What is different about this wire
//!
//! Three things, and each of them is a shape the `OI` wire cannot express:
//!
//! - **Named events with block deltas.** A text fragment arrives as
//!   `content_block_delta` with a `text_delta` inside, tagged with the index of
//!   the content block it belongs to. Tool arguments arrive as
//!   `input_json_delta` fragments on the same block index, and the block is
//!   introduced by a `content_block_start` carrying the call id and the name.
//!   There is no `choices` array anywhere.
//! - **Blocks the caller never sees.** `thinking` blocks are part of the
//!   stream, and their text is *not* the answer. Concatenating them into
//!   [`crate::replen_provider::Completion::text`] would hand a caller the model's reasoning as if
//!   it had said it, so they are recognised and dropped. `signature_delta` is
//!   the same: bookkeeping for a later turn, not content.
//! - **Explicit cache markers.** A `cache_control` object on a content block
//!   means "cache the prefix up to and including this block". Nothing else in
//!   the crate places one: the boundaries come from the request's
//!   [`crate::replen_provider::CacheBreakpoint`]s, which the context compiler filled in, and this
//!   module's only job is to put the marker on the block the boundary names and
//!   to refuse a plan it cannot place.
//!
//! # Cache accounting on this wire
//!
//! `input_tokens` here is the prompt *minus* the cached part, and
//! `Usage::input` is the whole prompt, so the decoder adds the two cache
//! counters back in at this edge - which is what [`crate::replen_provider::usage`] says a
//! provider with an outside-the-prompt convention must do.
//!
//! The cache counters are always present on `message_start`, including when the
//! answer is zero. So on this protocol a reported zero really is a miss: a
//! cached read of `0` is the provider saying "nothing was served from a cache",
//! which is the figure the cost report needs. A stream that never sent
//! `message_start` reports nothing, and [`crate::replen_provider::Usage`] records `0` there too -
//! `crate::replen_provider::usage`'s third rule, "unreported is zero, not unknown". The two are
//! the same number in `Usage` and are *not* the same fact, so what separates
//! them is the capability record: a model whose `cache_fields` is `explicit`
//! always answers, and a zero from it is a miss; a model whose record says it
//! reports nothing cannot have a miss read out of a zero at all.
//!
//! # Reasoning tokens
//!
//! Thinking is billed as output: the documented usage carries no separate
//! thinking count, so `Usage::reasoning` is `0` rather than a guess, and the
//! number the ledger records separately is the *budget* the caller asked for,
//! which lives on the request (`thinking.budget_tokens`) and is derived from
//! [`crate::replen_provider::ReasoningEffort`] by [`thinking_budget`]. A deployment that does
//! report `thinking_tokens` is read, because the conformance matrix has a row
//! for "reasoning reported separately" and reading a field costs nothing when
//! it is absent.
//!
//! # What is a target rather than a result
//!
//! The event names and field names below are the documented ones, and
//! `docs/providers.md` is explicit that a cell nobody has measured is a
//! hypothesis. `P1.10` owns the conformance suite that replaces them with
//! recordings; a name that turns out to be wrong is a line in this file.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Built, Decoded, error_message};
use crate::replen_provider::capability::Capability;
use crate::replen_provider::completion::ToolCall;
use crate::replen_provider::error::Error;
use crate::replen_provider::frame::{Frame, WireFinish};
use crate::replen_provider::message::{Content, Message, Part, Role};
use crate::replen_provider::request::{
    CompletionRequest, ReasoningEffort, ToolChoice, ToolDefinition,
};
use crate::replen_provider::sse::SseEvent;
use crate::replen_provider::usage::{Reported, Usage};

/// The smallest thinking budget the API accepts.
///
/// A budget below this is a 400, so a request whose output limit cannot leave
/// room for it is refused by [`check`] rather than sent to be refused.
pub const MIN_THINKING_BUDGET: u32 = 1_024;

/// The marker that asks for a cache write at a block.
fn cache_control() -> Value {
    json!({ "type": "ephemeral" })
}

// ------------------------------------------------------------------ decoding

/// Decode one event.
pub(super) fn decode(event: &SseEvent) -> Result<Decoded, Error> {
    match event {
        SseEvent::Comment | SseEvent::Empty => Ok(Decoded::Ignored),
        SseEvent::Named { event, data } => dispatch(event, data),
        SseEvent::Data(data) => {
            // This protocol always names its events, but a proxy in front of it
            // may strip the `event:` line, and the payload names its own type.
            // Guessing from the payload is free; ignoring an unnamed event is
            // what would lose a whole turn.
            if data.trim() == "[DONE]" {
                return Ok(Decoded::Done(Vec::new()));
            }
            serde_json::from_str::<Value>(data)
                .ok()
                .and_then(|value| value.get("type").and_then(Value::as_str).map(str::to_owned))
                .map_or(Ok(Decoded::Ignored), |name| dispatch(&name, data))
        }
    }
}

/// Decode one event by the name it carries.
fn dispatch(name: &str, data: &str) -> Result<Decoded, Error> {
    match name {
        "message_start" => {
            let event: MessageStart = parse(data)?;
            event
                .message
                .and_then(|message| message.usage)
                .map_or(Ok(Decoded::Ignored), |usage| {
                    Ok(Decoded::Frames(vec![Frame::Usage(usage.normalised())]))
                })
        }
        "content_block_start" => decode_block_start(data),
        "content_block_delta" => decode_block_delta(data),
        "content_block_stop" => {
            let event: BlockStop = parse(data)?;
            // Only a block that carries an index can close a call, and the
            // index is what makes the close unambiguous. A stop for a text
            // block finds no open call at its index and does nothing.
            event.index.map_or(Ok(Decoded::Ignored), |index| {
                Ok(Decoded::Frames(vec![
                    Frame::ReasoningEnd { index: Some(index) },
                    Frame::ToolCallEnd {
                        index: Some(index),
                        id: None,
                    },
                ]))
            })
        }
        "message_delta" => decode_message_delta(data),
        "message_stop" => Ok(Decoded::Done(Vec::new())),
        "error" => {
            // A payload that is not JSON still has to fail the turn rather than
            // become a `bad_response`: the stream is over either way, and the
            // text of it is the only thing worth quoting.
            let event: ErrorEvent = serde_json::from_str(data).unwrap_or_default();
            let body = event.error.as_ref();
            // The API has a status for an overloaded deployment, and it is not
            // a 500: a caller that retries on 5xx should retry on this too.
            let status = match body.and_then(|error| error.kind.as_deref()) {
                Some("overloaded_error") => 529,
                _ => 500,
            };
            let message = body
                .and_then(|error| error.message.as_deref())
                .map_or_else(|| error_message(data), str::to_owned);
            Ok(Decoded::Frames(vec![Frame::Error {
                status,
                message: crate::replen_provider::error::excerpt(&message),
            }]))
        }
        // The keepalive, and the message bookkeeping events a caller does not
        // act on.
        _ => Ok(Decoded::Ignored),
    }
}

/// Decode a `content_block_start` payload into its opening frame.
fn decode_block_start(data: &str) -> Result<Decoded, Error> {
    let event: BlockStart = parse(data)?;
    let Some(block) = event.content_block else {
        return Ok(Decoded::Ignored);
    };
    match block.kind.as_deref() {
        Some(kind @ ("thinking" | "redacted_thinking")) => {
            let payload = if kind == "thinking" {
                block.thinking.unwrap_or_default()
            } else {
                block.data.unwrap_or_default()
            };
            Ok(Decoded::Frames(vec![Frame::ReasoningStart {
                index: event.index,
                kind: kind.to_owned(),
                payload,
            }]))
        }
        // A text block opens nothing a caller acts on; unknown kinds are
        // ignored.
        Some("tool_use") => Ok(Decoded::Frames(vec![Frame::ToolCallStart {
            index: event.index,
            id: block.id,
            name: block.name.unwrap_or_default(),
        }])),
        _ => Ok(Decoded::Ignored),
    }
}

/// Decode a `content_block_delta` payload into its fragment frame.
fn decode_block_delta(data: &str) -> Result<Decoded, Error> {
    let event: BlockDelta = parse(data)?;
    let Some(delta) = event.delta else {
        return Ok(Decoded::Ignored);
    };
    match delta.kind.as_deref() {
        Some("text_delta") => match delta.text {
            Some(text) if !text.is_empty() => {
                Ok(Decoded::Frames(vec![Frame::Text { fragment: text }]))
            }
            _ => Ok(Decoded::Ignored),
        },
        Some("input_json_delta") => match delta.partial_json {
            Some(fragment) if !fragment.is_empty() => {
                Ok(Decoded::Frames(vec![Frame::ToolCallArguments {
                    index: event.index,
                    fragment,
                }]))
            }
            _ => Ok(Decoded::Ignored),
        },
        Some("thinking_delta") => match delta.thinking {
            Some(fragment) if !fragment.is_empty() => {
                Ok(Decoded::Frames(vec![Frame::ReasoningText {
                    index: event.index,
                    fragment,
                }]))
            }
            _ => Ok(Decoded::Ignored),
        },
        Some("signature_delta") => match delta.signature {
            Some(signature) if !signature.is_empty() => {
                Ok(Decoded::Frames(vec![Frame::ReasoningSignature {
                    index: event.index,
                    signature,
                }]))
            }
            _ => Ok(Decoded::Ignored),
        },
        _ => Ok(Decoded::Ignored),
    }
}

/// Decode a `message_delta` payload into its usage and finish frames.
fn decode_message_delta(data: &str) -> Result<Decoded, Error> {
    let event: MessageDelta = parse(data)?;
    let mut frames = Vec::new();
    if let Some(usage) = event.usage {
        frames.push(Frame::Usage(usage.normalised()));
    }
    if let Some(reason) = event.delta.and_then(|delta| delta.stop_reason) {
        frames.push(Frame::Finish(stop_reason(&reason)));
    }
    Ok(Decoded::Frames(frames))
}

/// Parse one event's payload.
fn parse<T: serde::de::DeserializeOwned>(data: &str) -> Result<T, Error> {
    serde_json::from_str(data).map_err(|error| {
        Error::bad_response(format!(
            "a messages event is not the expected JSON: {error}"
        ))
    })
}

/// The reason a `stop_reason` names, in the frame layer's vocabulary.
///
/// This protocol's words are its own: `end_turn` is not `stop`, and `tool_use`
/// is not `tool_calls`. [`WireFinish::parse`] reads the `OI` spelling and is
/// left alone, because a frame that knew both vocabularies would be the one
/// place a provider's field names survived past its decoder.
///
/// `pause_turn` is a turn the server paused rather than ended, so it is
/// `Unstated`: the accumulated tool calls decide what the turn did, as they do
/// for any wire that does not say.
fn stop_reason(reason: &str) -> WireFinish {
    match reason.trim() {
        "end_turn" | "stop_sequence" => WireFinish::Stop,
        "tool_use" => WireFinish::ToolCalls,
        "max_tokens" => WireFinish::Length,
        "refusal" => WireFinish::Filtered,
        _ => WireFinish::Unstated,
    }
}

// ------------------------------------------------------------------ checking

/// Refuse a request this protocol cannot express.
///
/// Runs before a body is built and before the transport is asked, which is the
/// property that makes the refusal worth anything: a fifth breakpoint costs no
/// request and no tokens.
pub(super) fn check(request: &CompletionRequest, capability: &Capability) -> Result<(), Error> {
    request.check_cache()?;
    for breakpoint in &request.cache_breakpoints {
        // `check_cache` already refused an index the request does not have. The
        // remaining question is the block the marker lands on: an empty
        // assistant turn emits no block, and an empty user text emits one empty
        // text block, which the API refuses `cache_control` on with a 400.
        if let Some(message) = request.messages.get(breakpoint.message)
            && !placeable(message)
        {
            return Err(Error::CacheBreakpointUnplaceable {
                index: breakpoint.message,
            });
        }
    }
    if let Some(effort) = request.reasoning
        && effort != ReasoningEffort::Off
    {
        let limit = max_tokens(request, capability);
        if thinking_budget(effort, limit) < MIN_THINKING_BUDGET {
            return Err(Error::OutputTooSmallForReasoning {
                max_output: limit,
                minimum: MIN_THINKING_BUDGET,
            });
        }
    }
    Ok(())
}

/// The output limit this request will send.
///
/// The messages API requires `max_tokens`, so there is no "unset": a request
/// that named none asks for the model's own limit, bounded by the same record
/// the `OI` adapter bounds with.
fn max_tokens(request: &CompletionRequest, capability: &Capability) -> u32 {
    capability
        .bound_max_output(request.max_output.unwrap_or(capability.max_output))
        .value
}

/// The thinking budget an effort setting asks for, inside an output limit.
///
/// The API requires the budget to be smaller than `max_tokens` and at least
/// [`MIN_THINKING_BUDGET`]. The table is a harness policy - an effort is a
/// feeling, and the API wants a number - and the cap is what keeps a small
/// output limit from producing a request the API rejects.
fn thinking_budget(effort: ReasoningEffort, max_tokens: u32) -> u32 {
    let wanted = match effort {
        ReasoningEffort::Off => 0,
        ReasoningEffort::Low => MIN_THINKING_BUDGET,
        ReasoningEffort::Medium => 4_096,
        ReasoningEffort::High => 8_192,
        ReasoningEffort::XHigh | ReasoningEffort::Max => 16_384,
    };
    wanted.min(max_tokens.saturating_sub(1))
}

// ------------------------------------------------------------------ the body

/// Build the request body.
pub(super) fn body(request: &CompletionRequest, capability: &Capability) -> Built {
    // The API requires `max_tokens`, so this protocol always sends one. A
    // request that named none is bounded by the model's own limit, which is
    // not a clamp: the caller asked for no smaller number.
    let bounded = capability.bound_max_output(request.max_output.unwrap_or(capability.max_output));
    let limit = bounded.value;
    let clamped = bounded.clamped.then_some(bounded);
    let mut body = Map::new();
    body.insert(String::from("model"), Value::String(request.model.clone()));
    body.insert(String::from("max_tokens"), Value::from(limit));
    body.insert(String::from("stream"), Value::Bool(true));

    // A system message is not a message on this protocol: it is a top-level
    // array of blocks. It is also the most stable part of any prompt, so it is
    // the block a boundary on a system message has to land on.
    let mut system: Vec<(usize, Value)> = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        if message.role == Role::System {
            system.push((index, text_block(&message.content.text())));
        }
    }
    let mut conversation = conversation(request);
    for breakpoint in &request.cache_breakpoints {
        // `check` proved every boundary is placeable, so a false here is a bug
        // in this module rather than a caller's mistake; the marker is simply
        // absent, and the turn is still a correct request.
        place(&mut system, &mut conversation, breakpoint.message);
    }
    if !system.is_empty() {
        body.insert(
            String::from("system"),
            Value::Array(system.into_iter().map(|(_, block)| block).collect()),
        );
    }
    body.insert(
        String::from("messages"),
        Value::Array(conversation.into_iter().map(Emitted::into_value).collect()),
    );

    if !request.tools.is_empty() {
        body.insert(
            String::from("tools"),
            Value::Array(request.tools.iter().map(tool_definition).collect()),
        );
        body.insert(
            String::from("tool_choice"),
            tool_choice(&request.tool_choice),
        );
    }
    if let Some(effort) = request.reasoning
        && effort != ReasoningEffort::Off
    {
        body.insert(
            String::from("thinking"),
            json!({ "type": "enabled", "budget_tokens": thinking_budget(effort, limit) }),
        );
    }
    Built {
        body: Value::Object(body),
        clamped,
    }
}

/// One message being emitted, and which request message each block came from.
///
/// The origin is what makes a cache boundary placeable: a boundary names a
/// request message, and the block that carries its marker may be the second of
/// two tool results that were merged into one user message.
struct Emitted {
    role: &'static str,
    blocks: Vec<Value>,
    origins: Vec<usize>,
    tool_results: bool,
}

impl Emitted {
    /// A message with one origin per block.
    const fn new(role: &'static str, blocks: Vec<Value>, origins: Vec<usize>) -> Self {
        Self {
            role,
            blocks,
            origins,
            tool_results: false,
        }
    }

    /// The message, as the wire wants it.
    fn into_value(self) -> Value {
        json!({ "role": self.role, "content": self.blocks })
    }
}

/// The conversation, with tool results merged into the user message before them.
///
/// This protocol requires a tool result to sit inside a `user` message, and the
/// results of several parallel calls belong in one message rather than in
/// consecutive ones. Merging is also what keeps a boundary on the second of two
/// results placeable.
fn conversation(request: &CompletionRequest) -> Vec<Emitted> {
    let mut emitted: Vec<Emitted> = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        let blocks = blocks(message);
        if blocks.is_empty() {
            continue;
        }
        match message.role {
            // Hoisted to the top-level `system` array by `body`.
            Role::System => {}
            Role::Assistant => {
                let origins = vec![index; blocks.len()];
                emitted.push(Emitted::new("assistant", blocks, origins));
            }
            Role::User => {
                let origins = vec![index; blocks.len()];
                emitted.push(Emitted::new("user", blocks, origins));
            }
            Role::Tool => {
                let joined = emitted.last_mut().filter(|last| last.tool_results);
                if let Some(last) = joined {
                    last.blocks.extend(blocks);
                    last.origins.push(index);
                } else {
                    let mut message = Emitted::new("user", blocks, vec![index]);
                    message.tool_results = true;
                    emitted.push(message);
                }
            }
        }
    }
    emitted
}

/// Put the marker on the block the boundary names.
///
/// Answers whether it found one, which `check` has already guaranteed.
fn place(system: &mut [(usize, Value)], messages: &mut [Emitted], index: usize) -> bool {
    for message in messages.iter_mut() {
        if let Some(position) = message.origins.iter().rposition(|origin| *origin == index)
            && let Some(block) = message.blocks.get_mut(position)
        {
            return mark(block);
        }
    }
    for (origin, block) in system.iter_mut() {
        if *origin == index {
            return mark(block);
        }
    }
    false
}

/// Mark one block as the end of a cached prefix.
fn mark(block: &mut Value) -> bool {
    match block {
        Value::Object(object) => {
            object.insert(String::from("cache_control"), cache_control());
            true
        }
        _ => false,
    }
}

/// One block a message emits, before it is JSON.
///
/// This is the single description of the block order: [`blocks`] renders it for
/// the body and [`placeable`] reads its last entry. Two descriptions would
/// drift, and a boundary that `check` accepted but the body could not place
/// would be a cache miss nobody could explain.
///
/// The predicate reads this rather than [`Value`]s because a plan walks the
/// whole message list on every compile: building every wire block - and parsing
/// every tool call's arguments - to look at the last one is work the question
/// does not need.
enum Source<'a> {
    /// A text block, borrowed from the message when it is one run of text.
    Text(Cow<'a, str>),
    /// An image block.
    Image(&'a str),
    /// A tool the model asked to call.
    Call(&'a ToolCall),
    /// A provider-native reasoning block echoed back unchanged.
    Reasoning(&'a crate::replen_provider::message::ReasoningBlock),
    /// A tool's answer, and the call it answers.
    Result {
        /// The call id the result is addressed to.
        call_id: &'a str,
        /// The result's content, before it is stringified.
        content: &'a Content,
    },
}

impl Source<'_> {
    /// The block this source becomes on the wire.
    fn into_block(self) -> Value {
        match self {
            Self::Text(text) => text_block(&text),
            Self::Image(url) => json!({
                "type": "image",
                "source": image_source(url),
            }),
            Self::Call(call) => tool_use_block(call),
            Self::Reasoning(block) if block.kind == "redacted_thinking" => json!({
                "type": "redacted_thinking",
                "data": block.signature,
            }),
            Self::Reasoning(block) => json!({
                "type": "thinking",
                "thinking": block.text,
                "signature": block.signature,
            }),
            Self::Result { call_id, content } => json!({
                "type": "tool_result",
                "tool_use_id": call_id,
                "content": content.text(),
            }),
        }
    }
}

/// The blocks one message emits, in order, as sources.
fn sources(message: &Message) -> Vec<Source<'_>> {
    match message.role {
        Role::System => vec![Source::Text(Cow::Owned(message.content.text()))],
        Role::User => match &message.content {
            Content::Text(text) => vec![Source::Text(Cow::Borrowed(text))],
            Content::Parts(parts) => parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => Source::Text(Cow::Borrowed(text)),
                    Part::Image { url } => Source::Image(url),
                })
                .collect(),
        },
        Role::Assistant => {
            let mut sources = Vec::new();
            sources.extend(message.reasoning.iter().map(Source::Reasoning));
            let text = message.content.text();
            if !text.is_empty() {
                sources.push(Source::Text(Cow::Owned(text)));
            }
            sources.extend(message.tool_calls.iter().map(Source::Call));
            sources
        }
        Role::Tool => message
            .tool_call_id
            .as_ref()
            .map_or_else(Vec::new, |call_id| {
                // A tool result with no call id answers nothing and cannot be
                // addressed, so it emits no block at all.
                vec![Source::Result {
                    call_id,
                    content: &message.content,
                }]
            }),
    }
}

/// The content blocks one message puts on the wire.
fn blocks(message: &Message) -> Vec<Value> {
    sources(message)
        .into_iter()
        .map(Source::into_block)
        .collect()
}

/// Whether a boundary can be placed on this message.
///
/// A boundary is placeable only when the message's **last emitted block** is
/// non-empty, which is the same predicate the context compiler's plan applies:
/// the marker lands on that block, and the messages API rejects a
/// `cache_control` on an empty text block with a 400. An empty assistant turn
/// emits no block, and an empty user text emits one empty text block; both are
/// unplaceable.
///
/// This is the implementation of the public
/// [`crate::replen_provider::cache_breakpoint_placeable`], which is what both this adapter's
/// [`check`] and `replen-context`'s cache plan call. The compiler is one caller,
/// not the only one: a caller-built request, a fixture and a second compiler
/// also reach this adapter, so the rule lives here, in the crate that emits the
/// marker.
pub fn placeable(message: &Message) -> bool {
    sources(message).last().is_some_and(block_has_content)
}

/// Whether one block source carries something a marker may sit on.
///
/// Every block this wire emits is markable except an empty text block: an
/// image, a tool use and a tool result are accepted by the API, and a tool
/// result with empty content is still a block. The question is therefore "is
/// this not an empty text block", not "does it have a non-empty field".
fn block_has_content(source: &Source<'_>) -> bool {
    match source {
        Source::Text(text) => !text.is_empty(),
        Source::Image(_) | Source::Call(_) | Source::Reasoning(_) | Source::Result { .. } => true,
    }
}

/// An image's source, from the URL or `data:` URI the harness carries.
///
/// This protocol takes an image as base64 or as a URL, never as a bare string,
/// so a `data:` URI is split into its media type and its payload and anything
/// else becomes a URL source.
fn image_source(url: &str) -> Value {
    match url
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
    {
        Some((media_type, data)) => json!({
            "type": "base64",
            "media_type": media_type,
            "data": data,
        }),
        None => json!({ "type": "url", "url": url }),
    }
}

/// A text block.
fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

/// A call the model asked for, echoed back.
fn tool_use_block(call: &ToolCall) -> Value {
    json!({
        "type": "tool_use",
        "id": call.id,
        "name": call.name,
        // The turn builder validates this JSON before a call exists, so a parse
        // failure here is a caller that built a `ToolCall` by hand with junk in
        // it. An empty object is the least wrong thing to send.
        "input": serde_json::from_str::<Value>(&call.arguments)
            .unwrap_or_else(|_| json!({})),
    })
}

/// One tool, in this protocol's shape.
///
/// The strict marker is deliberately absent: this API has no field for it, and
/// the capability record says so, which is why a request that demands a strict
/// schema is refused by `CompletionRequest::missing` before it gets here.
fn tool_definition(tool: &ToolDefinition) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "input_schema": tool.parameters,
    })
}

/// The tool-choice field.
fn tool_choice(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => json!({ "type": "auto" }),
        ToolChoice::None => json!({ "type": "none" }),
        // `any` is this protocol's word for "at least one".
        ToolChoice::Required => json!({ "type": "any" }),
        ToolChoice::Named(name) => json!({ "type": "tool", "name": name }),
    }
}

// ------------------------------------------------------------------ the events

/// The opening event, which carries the prompt counts.
#[derive(Debug, Deserialize)]
struct MessageStart {
    #[serde(default)]
    message: Option<StartBody>,
}

/// The message object an opening event carries.
#[derive(Debug, Default, Deserialize)]
struct StartBody {
    #[serde(default)]
    usage: Option<WireUsage>,
}

/// A content block opening.
#[derive(Debug, Deserialize)]
struct BlockStart {
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    content_block: Option<Block>,
}

/// A content block, as far as a call is concerned.
#[derive(Debug, Default, Deserialize)]
struct Block {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    data: Option<String>,
}

/// A content block delta.
#[derive(Debug, Deserialize)]
struct BlockDelta {
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    delta: Option<Delta>,
}

/// What one delta carries.
#[derive(Debug, Default, Deserialize)]
struct Delta {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    partial_json: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    signature: Option<String>,
}

/// A content block closing.
#[derive(Debug, Deserialize)]
struct BlockStop {
    #[serde(default)]
    index: Option<u32>,
}

/// The failure event.
#[derive(Debug, Default, Deserialize)]
struct ErrorEvent {
    #[serde(default)]
    error: Option<ErrorBody>,
}

/// What the failure event says went wrong.
#[derive(Debug, Default, Deserialize)]
struct ErrorBody {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

/// The closing event that carries the stop reason and the output count.
#[derive(Debug, Deserialize)]
struct MessageDelta {
    #[serde(default)]
    delta: Option<StopDelta>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

/// The stop reason, inside the closing event.
#[derive(Debug, Default, Deserialize)]
struct StopDelta {
    #[serde(default)]
    stop_reason: Option<String>,
}

/// Usage, under this protocol's names.
#[derive(Debug, Default, Deserialize)]
struct WireUsage {
    #[serde(default, rename = "input_tokens")]
    input: Option<u64>,
    #[serde(default, rename = "output_tokens")]
    output: Option<u64>,
    #[serde(default, rename = "cache_creation_input_tokens")]
    cache_creation: Option<u64>,
    #[serde(default, rename = "cache_read_input_tokens")]
    cache_read: Option<u64>,
    /// Not documented by the API, which counts thinking inside `output_tokens`.
    /// Read when a deployment reports it, because the conformance matrix has a
    /// row for it and an absent field costs nothing.
    #[serde(default, rename = "thinking_tokens")]
    thinking: Option<u64>,
    #[serde(default, alias = "total_cost")]
    cost: Option<f64>,
}

impl WireUsage {
    /// The one shape, with the same rules the other two decoders apply.
    fn normalised(&self) -> Usage {
        let cache_read = self.cache_read.unwrap_or(0);
        let cache_write = self.cache_creation.unwrap_or(0);
        Usage::from_reported(Reported {
            // This protocol's `input_tokens` is the prompt *minus* the cached
            // part; `Usage::input` is the whole prompt.
            input: self.input.unwrap_or(0) + cache_read + cache_write,
            output: self.output.unwrap_or(0),
            reasoning: self.thinking.unwrap_or(0),
            cache_read,
            cache_write,
        })
        .with_reported_cost_usd(self.cost)
    }
}

#[cfg(test)]
mod tests {
    use super::{Decoded, MIN_THINKING_BUDGET, body, check, decode};
    use crate::replen_provider::capability::{Bounded, CacheReporting, Capability, Reasoning};
    use crate::replen_provider::completion::ToolCall;
    use crate::replen_provider::error::Error;
    use crate::replen_provider::frame::{Frame, WireFinish};
    use crate::replen_provider::message::{Conversation, Message};
    use crate::replen_provider::request::{
        CacheBreakpoint, CompletionRequest, ReasoningEffort, ToolDefinition,
    };
    use crate::replen_provider::sse::SseEvent;
    use crate::replen_provider::usage::Usage;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// A record for a messages-protocol model.
    fn capability() -> Capability {
        Capability {
            reasoning: Reasoning::Budget,
            cache: CacheReporting::Explicit,
            strict_schema: false,
            json_mode: false,
            max_output: 16_384,
            ..Capability::reference()
        }
    }

    fn named(event: &str, data: &str) -> SseEvent {
        SseEvent::Named {
            event: event.to_owned(),
            data: data.to_owned(),
        }
    }

    fn frames(event: &str, data: &str) -> Result<Vec<Frame>, Error> {
        match decode(&named(event, data))? {
            Decoded::Frames(frames) | Decoded::Done(frames) => Ok(frames),
            Decoded::Ignored => Ok(Vec::new()),
        }
    }

    /// The messages array of a body, for a test that reads it.
    fn sent(body: &serde_json::Value) -> Vec<serde_json::Value> {
        body.get("messages")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// The blocks of the one message a single-message body carries.
    ///
    /// A system message lives in the top-level `system` array on this wire, so
    /// the helper reads both places; the matrix builds one message per request
    /// and only the container differs.
    fn last_blocks(body: &serde_json::Value) -> Vec<serde_json::Value> {
        let conversation = body
            .get("messages")
            .and_then(serde_json::Value::as_array)
            .and_then(|messages| messages.last())
            .and_then(|message| message.get("content"))
            .and_then(serde_json::Value::as_array);
        if let Some(blocks) = conversation {
            return blocks.clone();
        }
        body.get("system")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    // ---------------------------------------------------------- the decoder

    #[test]
    fn anthropic_text_delta_is_a_text_frame() -> Fallible {
        assert_eq!(
            frames(
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"he"}}"#,
            )?,
            vec![Frame::Text {
                fragment: String::from("he")
            }]
        );
        Ok(())
    }

    #[test]
    fn anthropic_thinking_is_preserved_as_reasoning_not_answer() -> Fallible {
        // Reasoning is not answer text, but Anthropic requires these blocks to
        // be echoed back unchanged, including their signature.
        assert_eq!(
            frames(
                "content_block_delta",
                r#"{"index":0,"delta":{"type":"thinking_delta","thinking":"let me think"}}"#,
            )?,
            vec![Frame::ReasoningText {
                index: Some(0),
                fragment: String::from("let me think"),
            }]
        );
        assert_eq!(
            frames(
                "content_block_delta",
                r#"{"index":0,"delta":{"type":"signature_delta","signature":"abc"}}"#,
            )?,
            vec![Frame::ReasoningSignature {
                index: Some(0),
                signature: String::from("abc"),
            }]
        );
        Ok(())
    }

    #[test]
    fn anthropic_thinking_block_start_opens_reasoning_not_call() -> Fallible {
        assert_eq!(
            frames(
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            )?,
            vec![Frame::ReasoningStart {
                index: Some(0),
                kind: String::from("thinking"),
                payload: String::new(),
            }]
        );
        assert_eq!(
            frames(
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"text","text":""}}"#,
            )?,
            []
        );
        Ok(())
    }

    #[test]
    fn anthropic_tool_use_block_starts_a_call() -> Fallible {
        assert_eq!(
            frames(
                "content_block_start",
                r#"{"index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"repl","input":{}}}"#,
            )?,
            vec![Frame::ToolCallStart {
                index: Some(1),
                id: Some(String::from("toolu_1")),
                name: String::from("repl"),
            }]
        );
        Ok(())
    }

    #[test]
    fn anthropic_input_json_delta_is_an_argument_frame() -> Fallible {
        assert_eq!(
            frames(
                "content_block_delta",
                r#"{"index":1,"delta":{"type":"input_json_delta","partial_json":"{\"code\":"}}"#,
            )?,
            vec![Frame::ToolCallArguments {
                index: Some(1),
                fragment: String::from("{\"code\":"),
            }]
        );
        Ok(())
    }

    #[test]
    fn anthropic_message_start_carries_the_prompt_counts() -> Fallible {
        assert_eq!(
            frames(
                "message_start",
                r#"{"message":{"id":"msg_1","usage":{"input_tokens":25,"output_tokens":1,"cache_creation_input_tokens":50,"cache_read_input_tokens":100}}}"#,
            )?,
            vec![Frame::Usage(Usage {
                // The cached part is inside this protocol's prompt, so the
                // normalised prompt is the three counters added up.
                input: 175,
                cache_read: 100,
                cache_write: 50,
                output: 1,
                reasoning: 0,
                reported_cost_micros: None,
            })]
        );
        Ok(())
    }

    #[test]
    fn anthropic_reasoning_reported_inside_output_is_not_added_twice() -> Fallible {
        // Thinking is billed as output, so a deployment that also reports the
        // count reports a subset of it: thirty output tokens of which ten were
        // thinking is thirty, not forty.
        let frames = frames(
            "message_start",
            r#"{"message":{"usage":{"input_tokens":10,"output_tokens":30,"thinking_tokens":10}}}"#,
        )?;
        assert_eq!(
            frames,
            vec![Frame::Usage(Usage {
                input: 10,
                output: 30,
                reasoning: 10,
                ..Usage::ZERO
            })]
        );
        Ok(())
    }

    #[test]
    fn anthropic_reasoning_reported_separately_is_counted_once() -> Fallible {
        // More thinking than output cannot be a subset, so the two were counted
        // apart and the output figure grows by the difference.
        let frames = frames(
            "message_start",
            r#"{"message":{"usage":{"input_tokens":10,"output_tokens":5,"thinking_tokens":40}}}"#,
        )?;
        assert_eq!(
            frames,
            vec![Frame::Usage(Usage {
                input: 10,
                output: 45,
                reasoning: 40,
                ..Usage::ZERO
            })]
        );
        Ok(())
    }

    #[test]
    fn anthropic_no_reasoning_count_is_zero_rather_than_a_guess() -> Fallible {
        // The documented usage carries no thinking count at all, so the normal
        // shape is `reasoning: 0` and the budget the caller asked for is the
        // number recorded separately.
        let frames = frames(
            "message_start",
            r#"{"message":{"usage":{"input_tokens":10,"output_tokens":30}}}"#,
        )?;
        assert_eq!(
            frames,
            vec![Frame::Usage(Usage {
                input: 10,
                output: 30,
                ..Usage::ZERO
            })]
        );
        Ok(())
    }

    #[test]
    fn anthropic_message_delta_carries_the_stop_reason_and_the_output() -> Fallible {
        assert_eq!(
            frames(
                "message_delta",
                r#"{"delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":15}}"#,
            )?,
            vec![
                Frame::Usage(Usage {
                    output: 15,
                    ..Usage::ZERO
                }),
                Frame::Finish(WireFinish::Stop),
            ]
        );
        Ok(())
    }

    #[test]
    fn anthropic_every_stop_reason_the_api_uses_parses() -> Fallible {
        for (word, expected) in [
            ("end_turn", WireFinish::Stop),
            ("stop_sequence", WireFinish::Stop),
            ("tool_use", WireFinish::ToolCalls),
            ("max_tokens", WireFinish::Length),
            ("refusal", WireFinish::Filtered),
        ] {
            let data = format!(r#"{{"delta":{{"stop_reason":"{word}"}}}}"#);
            assert_eq!(
                frames("message_delta", &data)?,
                vec![Frame::Finish(expected)],
                "`{word}` did not parse"
            );
        }
        Ok(())
    }

    #[test]
    fn anthropic_message_stop_ends_the_stream() -> Fallible {
        assert!(matches!(
            decode(&named("message_stop", r#"{"type":"message_stop"}"#))?,
            Decoded::Done(_)
        ));
        Ok(())
    }

    #[test]
    fn anthropic_ping_is_a_keepalive() -> Fallible {
        assert!(matches!(
            decode(&named("ping", r#"{"type":"ping"}"#))?,
            Decoded::Ignored
        ));
        assert!(matches!(decode(&SseEvent::Comment)?, Decoded::Ignored));
        assert!(matches!(decode(&SseEvent::Empty)?, Decoded::Ignored));
        Ok(())
    }

    #[test]
    fn anthropic_unnamed_event_is_read_from_its_payload() -> Fallible {
        // A proxy may strip the `event:` line; the payload names its own type.
        assert_eq!(
            frames_of(
                decode(&SseEvent::Data(
                    r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#
                        .to_owned(),
                ))?,
            ),
            vec![Frame::Text {
                fragment: String::from("hi")
            }]
        );
        Ok(())
    }

    fn frames_of(decoded: Decoded) -> Vec<Frame> {
        match decoded {
            Decoded::Frames(frames) | Decoded::Done(frames) => frames,
            Decoded::Ignored => Vec::new(),
        }
    }

    #[test]
    fn anthropic_overloaded_error_keeps_its_own_status() -> Fallible {
        assert_eq!(
            frames(
                "error",
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            )?,
            vec![Frame::Error {
                status: 529,
                message: String::from("Overloaded"),
            }]
        );
        Ok(())
    }

    #[test]
    fn anthropic_payload_that_is_not_json_is_a_bad_response() -> Fallible {
        let error = decode(&named("content_block_delta", "not json")).err();
        assert!(
            matches!(error, Some(Error::BadResponse { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    // ------------------------------------------------------------- the body

    #[test]
    fn anthropic_system_is_a_top_level_array_and_messages_follow() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.system("be brief");
        conversation.user("hi");
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        assert!(body.get("messages").is_some());
        assert_eq!(
            body.get("system")
                .and_then(|system| system.get(0))
                .and_then(|block| block.get("text"))
                .and_then(|text| text.as_str()),
            Some("be brief")
        );
        assert_eq!(sent(&body).len(), 1, "the system message is not repeated");
        assert_eq!(
            body.get("max_tokens").and_then(serde_json::Value::as_u64),
            Some(16_384),
            "the API requires a limit and the record supplies one"
        );
        assert_eq!(
            body.get("stream").and_then(serde_json::Value::as_bool),
            Some(true)
        );
        Ok(())
    }

    #[test]
    fn anthropic_a_call_and_its_result_are_blocks_not_roles() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.user("add");
        let completion = crate::replen_provider::completion::Completion {
            tool_calls: vec![ToolCall::new("toolu_1", "repl", r#"{"code":"1+1"}"#)],
            end: crate::replen_provider::completion::TurnEnd::ToolCalls,
            ..crate::replen_provider::completion::Completion::empty()
        };
        conversation.assistant(&completion);
        conversation.tool_result(crate::replen_provider::message::ToolResult::for_call(
            "toolu_1", "2",
        ))?;
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        let messages = sent(&body);
        assert_eq!(messages.len(), 3);
        assert_eq!(
            messages[1]
                .get("content")
                .and_then(|content| content.get(0))
                .and_then(|block| block.get("type"))
                .and_then(serde_json::Value::as_str),
            Some("tool_use")
        );
        assert_eq!(
            messages[2].get("role").and_then(serde_json::Value::as_str),
            Some("user"),
            "a tool result is a user message on this protocol"
        );
        assert_eq!(
            messages[2]
                .get("content")
                .and_then(|content| content.get(0))
                .and_then(|block| block.get("type"))
                .and_then(serde_json::Value::as_str),
            Some("tool_result")
        );
        Ok(())
    }

    #[test]
    fn anthropic_two_tool_results_share_one_user_message() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.assistant(&crate::replen_provider::completion::Completion {
            tool_calls: vec![
                ToolCall::new("a", "repl", "{}"),
                ToolCall::new("b", "repl", "{}"),
            ],
            end: crate::replen_provider::completion::TurnEnd::ToolCalls,
            ..crate::replen_provider::completion::Completion::empty()
        });
        conversation.tool_result(crate::replen_provider::message::ToolResult::for_call(
            "a", "1",
        ))?;
        conversation.tool_result(crate::replen_provider::message::ToolResult::for_call(
            "b", "2",
        ))?;
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let messages = sent(&body(&request, &capability()));
        let last = messages.last().ok_or("no messages")?;
        assert_eq!(messages.len(), 2, "one assistant, one user: {messages:?}");
        assert_eq!(
            last.get("content")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(2),
            "both results are blocks of one message"
        );
        Ok(())
    }

    #[test]
    fn anthropic_cache_boundaries_land_on_the_named_blocks() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.system("stable rules");
        conversation.user("first");
        conversation.user("second");
        let request = CompletionRequest::new("m")
            .with_conversation(&conversation)
            .with_cache_breakpoints(vec![CacheBreakpoint::after(0), CacheBreakpoint::after(2)]);
        let body = body(&request, &capability());
        // The stable prefix: the system block.
        assert!(
            body.get("system")
                .and_then(|system| system.get(0))
                .and_then(|block| block.get("cache_control"))
                .is_some(),
            "the system block carries the first marker: {body}"
        );
        let messages = sent(&body);
        assert_eq!(
            messages[1]
                .get("content")
                .and_then(|content| content.get(0))
                .and_then(|block| block.get("cache_control")),
            Some(&serde_json::json!({"type": "ephemeral"})),
            "the boundary after the second message is on its block"
        );
        assert!(
            messages[0]
                .get("content")
                .and_then(|content| content.get(0))
                .and_then(|block| block.get("cache_control"))
                .is_none(),
            "a message with no boundary carries no marker"
        );
        Ok(())
    }

    #[test]
    fn anthropic_no_boundary_means_no_marker() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.system("rules");
        conversation.user("hi");
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        assert!(
            !body.to_string().contains("cache_control"),
            "the adapter must not invent a boundary: {body}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_a_boundary_after_a_tool_result_marks_that_result() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.assistant(&crate::replen_provider::completion::Completion {
            tool_calls: vec![
                ToolCall::new("a", "repl", "{}"),
                ToolCall::new("b", "repl", "{}"),
            ],
            end: crate::replen_provider::completion::TurnEnd::ToolCalls,
            ..crate::replen_provider::completion::Completion::empty()
        });
        conversation.tool_result(crate::replen_provider::message::ToolResult::for_call(
            "a", "1",
        ))?;
        conversation.tool_result(crate::replen_provider::message::ToolResult::for_call(
            "b", "2",
        ))?;
        // Message 2 is the second result, which is the second block of the
        // merged user message.
        let request = CompletionRequest::new("m")
            .with_conversation(&conversation)
            .with_cache_breakpoints(vec![CacheBreakpoint::after(2)]);
        let body = body(&request, &capability());
        let messages = sent(&body);
        let blocks = messages
            .last()
            .and_then(|message| message.get("content"))
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(blocks[0].get("cache_control").is_none());
        assert!(
            blocks[1].get("cache_control").is_some(),
            "the marker is on the result the boundary names: {body}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_five_boundaries_are_refused_before_a_body_is_built() -> Fallible {
        let mut conversation = Conversation::new();
        for text in ["a", "b", "c", "d", "e"] {
            conversation.user(text);
        }
        let request = CompletionRequest::new("m")
            .with_conversation(&conversation)
            .with_cache_breakpoints((0..5).map(CacheBreakpoint::after).collect());
        let error = check(&request, &capability()).err();
        assert!(
            matches!(
                error,
                Some(Error::TooManyCacheBreakpoints { count: 5, max: 4 })
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_four_boundaries_are_accepted() -> Fallible {
        let mut conversation = Conversation::new();
        for text in ["a", "b", "c", "d"] {
            conversation.user(text);
        }
        let request = CompletionRequest::new("m")
            .with_conversation(&conversation)
            .with_cache_breakpoints((0..4).map(CacheBreakpoint::after).collect());
        check(&request, &capability())?;
        let body = body(&request, &capability());
        assert_eq!(
            body.to_string().matches("cache_control").count(),
            4,
            "four boundaries, four markers: {body}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_a_boundary_on_a_message_with_no_block_is_refused() -> Fallible {
        let mut request = CompletionRequest::new("m");
        request.messages = vec![
            Message::user("hi"),
            Message::assistant(&crate::replen_provider::completion::Completion::empty()),
        ];
        request.cache_breakpoints = vec![CacheBreakpoint::after(1)];
        let error = check(&request, &capability()).err();
        assert!(
            matches!(error, Some(Error::CacheBreakpointUnplaceable { index: 1 })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    /// The placement matrix, through the adapter.
    ///
    /// The table lives in [`crate::replen_provider::testing::breakpoint_shapes`] because the
    /// compiler's plan test reads the same rows: `crates/replen-context/tests/
    /// placement.rs` compiles each shape and asserts the verdict there. This
    /// side proves the adapter agrees with the table and that an accepted
    /// boundary lands a marker on the last emitted block.
    #[test]
    fn anthropic_the_placement_matrix_agrees_with_the_compiler() -> Fallible {
        for shape in crate::replen_provider::testing::breakpoint_shapes() {
            let name = shape.name;
            let message = shape.message;
            let expected = shape.placeable;
            let mut request = CompletionRequest::new("m");
            request.messages = vec![message.clone()];
            request.cache_breakpoints = vec![CacheBreakpoint::after(0)];
            let verdict = check(&request, &capability());
            assert_eq!(
                verdict.is_ok(),
                expected,
                "`{name}`: the adapter and the compiler disagree: {verdict:?}"
            );
            if !expected {
                assert!(
                    matches!(verdict, Err(Error::CacheBreakpointUnplaceable { index: 0 })),
                    "`{name}` was refused for the wrong reason: {verdict:?}"
                );
                continue;
            }
            // A boundary the check accepts must land on the last emitted block.
            // A plan the check honours but the body drops would reach the wire
            // without a marker, which is the same cache miss with no refusal at
            // all.
            let body = body(&request, &capability());
            assert_eq!(
                last_blocks(&body).len(),
                super::blocks(&message).len(),
                "`{name}`: the body and the message disagree on the block count"
            );
            assert_eq!(
                last_blocks(&body)
                    .last()
                    .and_then(|block| block.get("cache_control")),
                Some(&serde_json::json!({"type": "ephemeral"})),
                "`{name}`: the marker is not on the last emitted block"
            );
            assert_eq!(
                body.to_string().matches("cache_control").count(),
                1,
                "`{name}`: one boundary must produce one marker: {body}"
            );
        }
        Ok(())
    }

    #[test]
    fn anthropic_a_boundary_past_the_last_message_is_refused() -> Fallible {
        let request = CompletionRequest::new("m")
            .with_conversation(&Conversation::new())
            .with_cache_breakpoints(vec![CacheBreakpoint::after(3)]);
        let error = check(&request, &capability()).err();
        assert!(
            matches!(
                error,
                Some(Error::CacheBreakpointOutOfRange {
                    index: 3,
                    messages: 0
                })
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_effort_becomes_a_budget_inside_the_output_limit() -> Fallible {
        let mut request = CompletionRequest::new("m");
        request.reasoning = Some(ReasoningEffort::High);
        let body = body(&request, &capability());
        assert_eq!(
            body.get("thinking")
                .and_then(|thinking| thinking.get("budget_tokens"))
                .and_then(serde_json::Value::as_u64),
            Some(8_192)
        );
        assert_eq!(
            body.get("thinking")
                .and_then(|thinking| thinking.get("type"))
                .and_then(serde_json::Value::as_str),
            Some("enabled")
        );
        // The budget is smaller than the limit, which the API requires.
        let limit = body
            .get("max_tokens")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        assert!(8_192 < limit, "the budget must fit inside the limit");
        Ok(())
    }

    #[test]
    fn anthropic_the_body_reports_the_output_limit_it_applied() -> Fallible {
        let request = CompletionRequest::new("m").with_max_output(1_000_000);
        let built = body(&request, &capability());
        assert_eq!(
            built.get("max_tokens").and_then(serde_json::Value::as_u64),
            Some(16_384)
        );
        assert_eq!(
            built.clamped,
            Some(Bounded {
                value: 16_384,
                clamped: true
            }),
            "the encoder must not drop the clamp it applied"
        );
        // A request with no limit still sends the API's required `max_tokens`,
        // but nothing was lowered: no clamp is reported.
        let unbounded = body(&CompletionRequest::new("m"), &capability());
        assert_eq!(unbounded.clamped, None);
        Ok(())
    }

    #[test]
    fn anthropic_a_small_output_limit_caps_the_budget() -> Fallible {
        let mut request = CompletionRequest::new("m").with_max_output(2_000);
        request.reasoning = Some(ReasoningEffort::High);
        let body = body(&request, &capability());
        assert_eq!(
            body.get("thinking")
                .and_then(|thinking| thinking.get("budget_tokens"))
                .and_then(serde_json::Value::as_u64),
            Some(1_999),
            "the budget must stay below max_tokens"
        );
        check(&request, &capability())?;
        Ok(())
    }

    #[test]
    fn anthropic_a_limit_that_cannot_hold_a_budget_is_refused() -> Fallible {
        let mut request = CompletionRequest::new("m").with_max_output(MIN_THINKING_BUDGET);
        request.reasoning = Some(ReasoningEffort::Low);
        let error = check(&request, &capability()).err();
        assert!(
            matches!(error, Some(Error::OutputTooSmallForReasoning { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_tools_are_flat_with_an_input_schema() -> Fallible {
        let request =
            CompletionRequest::new("m").with_tools(vec![ToolDefinition::new("repl", "run python")]);
        let body = body(&request, &capability());
        let tool = body
            .get("tools")
            .and_then(|tools| tools.get(0))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            tool.get("name").and_then(serde_json::Value::as_str),
            Some("repl")
        );
        assert!(
            tool.get("input_schema").is_some(),
            "this protocol calls the schema input_schema: {tool}"
        );
        assert!(tool.get("function").is_none(), "{tool}");
        Ok(())
    }

    #[test]
    fn anthropic_tool_choice_speaks_this_protocol() -> Fallible {
        let tools = vec![ToolDefinition::new("repl", "run python")];
        let cases = [
            (crate::replen_provider::request::ToolChoice::Auto, "auto"),
            (crate::replen_provider::request::ToolChoice::Required, "any"),
            (crate::replen_provider::request::ToolChoice::None, "none"),
        ];
        for (choice, expected) in cases {
            let mut request = CompletionRequest::new("m").with_tools(tools.clone());
            request.tool_choice = choice;
            let body = body(&request, &capability());
            assert_eq!(
                body.get("tool_choice")
                    .and_then(|choice| choice.get("type"))
                    .and_then(serde_json::Value::as_str),
                Some(expected)
            );
        }
        let mut named = CompletionRequest::new("m").with_tools(tools);
        named.tool_choice =
            crate::replen_provider::request::ToolChoice::Named(String::from("repl"));
        let body = body(&named, &capability());
        assert_eq!(
            body.get("tool_choice")
                .and_then(|choice| choice.get("name"))
                .and_then(serde_json::Value::as_str),
            Some("repl")
        );
        Ok(())
    }

    #[test]
    fn anthropic_a_data_uri_image_becomes_a_base64_source() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.user_with_image("look", "data:image/png;base64,AAAA");
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        let source = sent(&body)
            .first()
            .and_then(|message| message.get("content"))
            .and_then(|content| content.get(1))
            .and_then(|block| block.get("source"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            source.get("type").and_then(serde_json::Value::as_str),
            Some("base64")
        );
        assert_eq!(
            source.get("media_type").and_then(serde_json::Value::as_str),
            Some("image/png")
        );
        Ok(())
    }

    #[test]
    fn anthropic_a_remote_image_stays_a_url_source() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.user_with_image("look", "https://example/x.png");
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        let source = sent(&body)
            .first()
            .and_then(|message| message.get("content"))
            .and_then(|content| content.get(1))
            .and_then(|block| block.get("source"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            source.get("type").and_then(serde_json::Value::as_str),
            Some("url")
        );
        Ok(())
    }

    #[test]
    fn anthropic_echoes_signed_reasoning_blocks_before_text() -> Fallible {
        use crate::replen_provider::completion::Completion;
        use crate::replen_provider::message::ReasoningBlock;
        let mut completion = Completion::empty();
        completion.text = String::from("answer");
        completion.reasoning = vec![ReasoningBlock {
            kind: String::from("thinking"),
            text: String::from("summary"),
            signature: String::from("sig-123"),
        }];
        let mut conversation = Conversation::new();
        conversation.user("question").assistant(&completion);
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        let blocks = last_blocks(&body);
        assert_eq!(blocks[0]["type"], "thinking");
        assert_eq!(blocks[0]["thinking"], "summary");
        assert_eq!(blocks[0]["signature"], "sig-123");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "answer");
        let serialised = serde_json::to_string(&completion)?;
        assert!(
            !serialised.contains("sig-123"),
            "opaque reasoning is not completion JSON"
        );
        Ok(())
    }

    #[test]
    fn anthropic_redacted_thinking_round_trips_opaque_data() -> Fallible {
        use crate::replen_provider::turn::TurnBuilder;
        let mut builder = TurnBuilder::new();
        for frame in frames(
            "content_block_start",
            r#"{"index":0,"content_block":{"type":"redacted_thinking","data":"opaque-redacted"}}"#,
        )? {
            builder.apply(frame)?;
        }
        for frame in frames("content_block_stop", r#"{"index":0}"#)? {
            builder.apply(frame)?;
        }
        let completion = builder.completion();
        assert_eq!(completion.text, "");
        assert_eq!(completion.reasoning.len(), 1);
        assert_eq!(completion.reasoning[0].kind, "redacted_thinking");
        assert_eq!(completion.reasoning[0].text, "");
        assert_eq!(completion.reasoning[0].signature, "opaque-redacted");
        let mut conversation = Conversation::new();
        conversation.user("question").assistant(&completion);
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        let blocks = last_blocks(&body);
        assert_eq!(blocks[0]["type"], "redacted_thinking");
        assert_eq!(blocks[0]["data"], "opaque-redacted");
        assert!(blocks.iter().all(|block| block["type"] != "text"));
        Ok(())
    }

    #[test]
    fn anthropic_thinking_plus_tool_use_fixture_round_trips_in_order() -> Fallible {
        use crate::replen_provider::message::ToolResult;
        use crate::replen_provider::turn::TurnBuilder;
        let mut builder = TurnBuilder::new();
        let events = [
            (
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"index":0,"delta":{"type":"thinking_delta","thinking":"weigh options"}}"#,
            ),
            (
                "content_block_delta",
                r#"{"index":0,"delta":{"type":"signature_delta","signature":"sig-1"}}"#,
            ),
            ("content_block_stop", r#"{"index":0}"#),
            (
                "content_block_start",
                r#"{"index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"repl","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"index":1,"delta":{"type":"input_json_delta","partial_json":"{\"code\":\"print(1)\"}"}}"#,
            ),
            ("content_block_stop", r#"{"index":1}"#),
            (
                "message_delta",
                r#"{"delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":20}}"#,
            ),
        ];
        for (event, data) in events {
            for frame in frames(event, data)? {
                builder.apply(frame)?;
            }
        }
        builder.finish(crate::replen_provider::turn::StreamEnd::Stopped)?;
        let completion = builder.completion();
        assert_eq!(completion.text, "");
        assert_eq!(completion.reasoning.len(), 1);
        assert_eq!(completion.reasoning[0].text, "weigh options");
        assert_eq!(completion.reasoning[0].signature, "sig-1");
        assert_eq!(completion.tool_calls.len(), 1);
        assert_eq!(completion.tool_calls[0].id, "toolu_1");
        assert_eq!(completion.tool_calls[0].name, "repl");
        assert!(completion.tool_calls[0].arguments.contains("print(1)"));
        assert_eq!(
            completion.end,
            crate::replen_provider::completion::TurnEnd::ToolCalls
        );
        let mut conversation = Conversation::new();
        conversation.user("check");
        conversation.assistant(&completion);
        conversation
            .tool_result(ToolResult::for_call("toolu_1", "42"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "tool result"));
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &capability());
        let messages = sent(&body);
        assert_eq!(messages.len(), 3);
        let assistant = messages[1]["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{}", "assistant blocks"));
        assert_eq!(assistant[0]["type"], "thinking");
        assert_eq!(assistant[0]["thinking"], "weigh options");
        assert_eq!(assistant[0]["signature"], "sig-1");
        assert_eq!(assistant[1]["type"], "tool_use");
        assert_eq!(assistant[1]["id"], "toolu_1");
        let result = messages[2]["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{}", "result blocks"));
        assert_eq!(result[0]["type"], "tool_result");
        assert_eq!(result[0]["tool_use_id"], "toolu_1");
        Ok(())
    }
}
