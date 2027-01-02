//! The responses decoder: the second path the reference implementation serves.
//!
//! # What is different about this wire
//!
//! Everything a chat-completions stream puts in a `choices[0].delta`, this one
//! puts in a *named event*: the text in `response.output_text.delta`, the tool
//! arguments in `response.function_call_arguments.delta`, and the usage in the
//! terminal `response.completed`, which is also the end of the stream. There is
//! no `[DONE]`, and a bare `data:` payload is not part of this protocol.
//!
//! # What is not different
//!
//! What a caller sees. The decoder produces the same [`Frame`]s as the chat
//! decoder, so the turn builder - and therefore the quirk table - is the same
//! code. That is the whole reason the frame layer exists: two wires, one set of
//! quirks, one set of fixtures.
//!
//! # What is a target rather than a result
//!
//! The event names below are the documented ones, and `docs/providers.md` is
//! explicit that a cell nobody has measured is a hypothesis. `P1.10` owns the
//! conformance suite that replaces them with recordings; a name that turns out
//! to be wrong is a line in this file, which is the point of putting every field
//! name in one module per protocol.

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Built, Decoded, error_message};
use crate::replen_provider::capability::Capability;
use crate::replen_provider::error::Error;
use crate::replen_provider::frame::{Frame, WireFinish};
use crate::replen_provider::message::{Content, Part};
use crate::replen_provider::request::{CompletionRequest, ToolChoice, ToolDefinition};
use crate::replen_provider::sse::SseEvent;
use crate::replen_provider::usage::{Reported, Usage};

/// Decode one event.
pub(super) fn decode(event: &SseEvent) -> Result<Decoded, Error> {
    let (name, data) = match event {
        // The sentinel belongs to the other protocol, but a server that serves
        // both sometimes sends it anyway, and treating it as an unknown payload
        // would leave the turn open.
        SseEvent::Data(payload) => {
            if payload.trim() == "[DONE]" {
                return Ok(Decoded::Done(Vec::new()));
            }
            return Ok(Decoded::Ignored);
        }
        SseEvent::Comment | SseEvent::Empty => return Ok(Decoded::Ignored),
        SseEvent::Named { event, data } => (event.as_str(), data.as_str()),
    };
    match name {
        "response.output_text.delta" => {
            let event: TextDelta = parse(data)?;
            if event.delta.is_empty() {
                return Ok(Decoded::Ignored);
            }
            Ok(Decoded::Frames(vec![Frame::Text {
                fragment: event.delta,
            }]))
        }
        "response.output_item.added" => decode_item_added(data),
        "response.output_item.done" => decode_item_done(data),
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            let event: TextDelta = parse(data)?;
            if event.delta.is_empty() {
                return Ok(Decoded::Ignored);
            }
            Ok(Decoded::Frames(vec![Frame::Reasoning {
                fragment: event.delta,
            }]))
        }
        "response.function_call_arguments.delta" => {
            let event: ArgumentsDelta = parse(data)?;
            if event.delta.is_empty() {
                return Ok(Decoded::Ignored);
            }
            Ok(Decoded::Frames(vec![Frame::ToolCallArguments {
                index: event.output_index,
                fragment: event.delta,
            }]))
        }
        "response.function_call_arguments.done" => {
            let event: ArgumentsDelta = parse(data)?;
            Ok(Decoded::Frames(vec![Frame::ToolCallEnd {
                index: event.output_index,
                id: None,
            }]))
        }
        "response.completed" => decode_completed(data),
        "response.incomplete" => decode_incomplete(data),
        "response.failed" | "error" => decode_failed(data),
        // Every other event this protocol defines - the lifecycle ones, the
        // reasoning summaries, the content-part bookkeeping - is not part of
        // what a caller needs, and ignoring it is not the same as failing.
        _ => Ok(Decoded::Ignored),
    }
}

/// Decode `response.output_item.added` into a tool-call start frame.
fn decode_item_added(data: &str) -> Result<Decoded, Error> {
    let event: ItemEvent = parse(data)?;
    event
        .item
        .and_then(|item| function_call(item, event.output_index))
        .map_or(Ok(Decoded::Ignored), |start| {
            Ok(Decoded::Frames(vec![start]))
        })
}

/// Decode `response.output_item.done` into a reasoning or tool-call close.
fn decode_item_done(data: &str) -> Result<Decoded, Error> {
    let event: ItemEvent = parse(data)?;
    if event.item.as_ref().and_then(|item| item.kind.as_deref()) == Some("reasoning") {
        let raw = raw_item(data);
        let index = event.output_index;
        return Ok(Decoded::Frames(vec![
            Frame::ReasoningStart {
                index,
                kind: String::from("responses_reasoning"),
                payload: raw,
            },
            Frame::ReasoningEnd { index },
        ]));
    }
    match event
        .item
        .and_then(|item| function_call(item, event.output_index))
    {
        Some(Frame::ToolCallStart { index, id, .. }) => {
            Ok(Decoded::Frames(vec![Frame::ToolCallEnd { index, id }]))
        }
        _ => Ok(Decoded::Ignored),
    }
}

/// Decode a completed response into its usage and finish frames.
fn decode_completed(data: &str) -> Result<Decoded, Error> {
    let event: Terminal = parse(data)?;
    let mut frames = Vec::new();
    if let Some(usage) = event.response.as_ref().and_then(|r| r.usage.as_ref()) {
        frames.push(Frame::Usage(usage.normalised()));
    }
    if let Some(finish) = event.response.as_ref().and_then(ResponseBody::finish) {
        frames.push(Frame::Finish(finish));
    }
    Ok(Decoded::Done(frames))
}

/// Decode an incomplete response as a cut turn.
fn decode_incomplete(data: &str) -> Result<Decoded, Error> {
    let event: Terminal = parse(data)?;
    let mut frames = Vec::new();
    if let Some(usage) = event.response.as_ref().and_then(|r| r.usage.as_ref()) {
        frames.push(Frame::Usage(usage.normalised()));
    }
    frames.push(Frame::Finish(WireFinish::Length));
    Ok(Decoded::Done(frames))
}

/// Decode `response.failed` or `error` into the turn's refusal.
fn decode_failed(data: &str) -> Result<Decoded, Error> {
    let message = serde_json::from_str::<Value>(data).map_or_else(
        |_| error_message(data),
        |value| {
            value
                .get("response")
                .and_then(|response| response.get("error"))
                .or_else(|| value.get("error"))
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map_or_else(|| error_message(data), str::to_owned)
        },
    );
    Ok(Decoded::Frames(vec![Frame::Error {
        status: 500,
        message: crate::replen_provider::error::excerpt(&message),
    }]))
}

/// The raw reasoning item from an `output_item` event, so it can be echoed
/// back unchanged (including `encrypted_content` and `summary` fields).
fn raw_item(data: &str) -> String {
    serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|value| value.get("item").cloned())
        .map_or_else(String::new, |item| item.to_string())
}

/// Parse one event's payload.
fn parse<T: serde::de::DeserializeOwned>(data: &str) -> Result<T, Error> {
    serde_json::from_str(data).map_err(|error| {
        Error::bad_response(format!(
            "a responses event is not the expected JSON: {error}"
        ))
    })
}

/// The start of a function call, when the item is one.
fn function_call(item: Item, output_index: Option<u32>) -> Option<Frame> {
    if item.kind.as_deref() != Some("function_call") {
        return None;
    }
    Some(Frame::ToolCallStart {
        index: output_index.or(item.output_index),
        id: item.call_id.or(item.id),
        name: item.name.unwrap_or_default(),
    })
}

/// Build the request body.
pub(super) fn body(request: &CompletionRequest, capability: &Capability) -> Built {
    let mut body = Map::new();
    let mut clamped = None;
    body.insert(String::from("model"), Value::String(request.model.clone()));
    body.insert(String::from("input"), Value::Array(input(request)));
    body.insert(String::from("stream"), Value::Bool(true));
    if let Some(limit) = request.max_output {
        let bounded = capability.bound_max_output(limit);
        clamped = bounded.clamped.then_some(bounded);
        body.insert(
            String::from("max_output_tokens"),
            Value::from(bounded.value),
        );
    }
    if !request.tools.is_empty() {
        let strict = if request.strict_schema
            && capability.supports(crate::replen_provider::capability::Feature::StrictSchema)
        {
            Strictness::Required
        } else {
            Strictness::Optional
        };
        body.insert(
            String::from("tools"),
            Value::Array(
                request
                    .tools
                    .iter()
                    .map(|tool| tool_definition(tool, strict))
                    .collect(),
            ),
        );
        body.insert(
            String::from("tool_choice"),
            tool_choice(&request.tool_choice),
        );
    }
    if request.json_mode {
        body.insert(
            String::from("text"),
            serde_json::json!({ "format": { "type": "json_object" } }),
        );
    }
    if let Some(effort) = request.reasoning {
        body.insert(
            String::from("reasoning"),
            serde_json::json!({ "effort": effort.label() }),
        );
        body.insert(
            String::from("include"),
            serde_json::json!(["reasoning.encrypted_content"]),
        );
    }
    Built {
        body: Value::Object(body),
        clamped,
    }
}

/// The conversation, as input items.
///
/// This protocol does not carry a tool call inside an assistant message: a call
/// is its own item, and its answer is another. The translation is here rather
/// than in the caller, because a caller that had to know it would be a caller
/// that knew which protocol it was talking to.
fn input(request: &CompletionRequest) -> Vec<Value> {
    let mut items = Vec::new();
    for message in &request.messages {
        match message.role {
            crate::replen_provider::message::Role::Tool => {
                if let Some(call_id) = &message.tool_call_id {
                    items.push(serde_json::json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": message.content.text(),
                    }));
                }
            }
            crate::replen_provider::message::Role::Assistant => {
                for block in &message.reasoning {
                    if let Ok(item) = serde_json::from_str::<Value>(&block.signature)
                        && item.is_object()
                    {
                        items.push(item);
                    }
                }
                if !message.content.text().is_empty() {
                    items.push(serde_json::json!({
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": message.content.text() }],
                    }));
                }
                for call in &message.tool_calls {
                    items.push(serde_json::json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": call.arguments,
                    }));
                }
            }
            role => items.push(serde_json::json!({
                "role": role.label(),
                "content": content(&message.content),
            })),
        }
    }
    items
}

/// A message's content, as input parts.
fn content(content: &Content) -> Value {
    match content {
        Content::Text(text) => Value::Array(vec![
            serde_json::json!({ "type": "input_text", "text": text }),
        ]),
        Content::Parts(parts) => Value::Array(
            parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => serde_json::json!({ "type": "input_text", "text": text }),
                    Part::Image { url } => {
                        serde_json::json!({ "type": "input_image", "image_url": url })
                    }
                })
                .collect(),
        ),
    }
}

/// One tool, in this protocol's flat shape.
#[derive(Clone, Copy)]
enum Strictness {
    Optional,
    Required,
}

fn tool_definition(tool: &ToolDefinition, strict: Strictness) -> Value {
    let mut object = Map::new();
    object.insert(
        String::from("type"),
        Value::String(String::from("function")),
    );
    object.insert(String::from("name"), Value::String(tool.name.clone()));
    object.insert(
        String::from("description"),
        Value::String(tool.description.clone()),
    );
    object.insert(String::from("parameters"), tool.parameters.clone());
    if matches!(strict, Strictness::Required) {
        object.insert(String::from("strict"), Value::Bool(true));
    }
    Value::Object(object)
}

/// The tool-choice field.
fn tool_choice(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => Value::String(String::from("auto")),
        ToolChoice::None => Value::String(String::from("none")),
        ToolChoice::Required => Value::String(String::from("required")),
        ToolChoice::Named(name) => {
            serde_json::json!({ "type": "function", "name": name })
        }
    }
}

/// The text-delta event.
#[derive(Debug, Deserialize)]
struct TextDelta {
    #[serde(default)]
    delta: String,
}

/// An argument fragment, or the end of one.
#[derive(Debug, Deserialize)]
struct ArgumentsDelta {
    #[serde(default)]
    output_index: Option<u32>,
    #[serde(default)]
    delta: String,
}

/// An output item being added or finished.
#[derive(Debug, Deserialize)]
struct ItemEvent {
    #[serde(default)]
    output_index: Option<u32>,
    #[serde(default)]
    item: Option<Item>,
}

/// One output item.
#[derive(Debug, Deserialize)]
struct Item {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    output_index: Option<u32>,
}

/// A terminal event.
#[derive(Debug, Deserialize)]
struct Terminal {
    #[serde(default)]
    response: Option<ResponseBody>,
}

/// The response object a terminal event carries.
#[derive(Debug, Deserialize)]
struct ResponseBody {
    #[serde(default)]
    usage: Option<WireUsage>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    incomplete_details: Option<Incomplete>,
}

impl ResponseBody {
    /// The reason the turn ended, when the response object named one.
    fn finish(&self) -> Option<WireFinish> {
        if self.status.as_deref() == Some("incomplete") {
            return Some(WireFinish::Length);
        }
        match self
            .incomplete_details
            .as_ref()
            .and_then(|d| d.reason.as_deref())
        {
            Some("max_output_tokens") => Some(WireFinish::Length),
            Some("content_filter") => Some(WireFinish::Filtered),
            _ => None,
        }
    }
}

/// Why a response is incomplete.
#[derive(Debug, Deserialize)]
struct Incomplete {
    #[serde(default)]
    reason: Option<String>,
}

/// Usage, under this protocol's names.
#[derive(Debug, Default, Deserialize)]
struct WireUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    input_tokens_details: Option<InputDetails>,
    #[serde(default)]
    output_tokens_details: Option<OutputDetails>,
    #[serde(default, alias = "total_cost")]
    cost: Option<f64>,
}

/// The cached part of the prompt.
#[derive(Debug, Default, Deserialize)]
struct InputDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
}

/// The reasoning part of the output.
#[derive(Debug, Default, Deserialize)]
struct OutputDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

impl WireUsage {
    /// The one shape, with the same three rules the chat decoder applies.
    fn normalised(&self) -> Usage {
        Usage::from_reported(Reported {
            input: self.input_tokens.unwrap_or(0),
            output: self.output_tokens.unwrap_or(0),
            reasoning: self
                .output_tokens_details
                .as_ref()
                .and_then(|details| details.reasoning_tokens)
                .unwrap_or(0),
            cache_read: self
                .input_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens)
                .unwrap_or(0),
            cache_write: 0,
        })
        .with_reported_cost_usd(self.cost)
    }
}

#[cfg(test)]
mod tests {
    use super::{Decoded, body, decode};
    use crate::replen_provider::capability::{Bounded, Capability};
    use crate::replen_provider::completion::{Completion, ToolCall, TurnEnd};
    use crate::replen_provider::frame::{Frame, WireFinish};
    use crate::replen_provider::message::{Conversation, Message, ReasoningBlock};
    use crate::replen_provider::request::{CompletionRequest, ReasoningEffort};
    use crate::replen_provider::sse::SseEvent;
    use crate::replen_provider::usage::Usage;
    use serde_json::Value;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn named(event: &str, data: &str) -> SseEvent {
        SseEvent::Named {
            event: event.to_owned(),
            data: data.to_owned(),
        }
    }

    fn frames(event: &str, data: &str) -> Result<Vec<Frame>, crate::replen_provider::error::Error> {
        match decode(&named(event, data))? {
            Decoded::Frames(frames) | Decoded::Done(frames) => Ok(frames),
            Decoded::Ignored => Ok(Vec::new()),
        }
    }

    #[test]
    fn a_text_delta_is_a_text_frame() -> Fallible {
        assert_eq!(
            frames(
                "response.output_text.delta",
                r#"{"delta":"he","output_index":0}"#
            )?,
            vec![Frame::Text {
                fragment: String::from("he")
            }]
        );
        Ok(())
    }

    #[test]
    fn a_function_call_item_starts_a_call() -> Fallible {
        assert_eq!(
            frames(
                "response.output_item.added",
                r#"{"output_index":0,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"repl"}}"#,
            )?,
            vec![Frame::ToolCallStart {
                index: Some(0),
                id: Some(String::from("call_1")),
                name: String::from("repl"),
            }]
        );
        Ok(())
    }

    #[test]
    fn an_item_that_is_not_a_function_call_is_ignored() -> Fallible {
        assert_eq!(
            frames(
                "response.output_item.added",
                r#"{"output_index":0,"item":{"type":"message","id":"msg_1"}}"#,
            )?,
            []
        );
        Ok(())
    }

    #[test]
    fn an_argument_fragment_is_an_argument_frame() -> Fallible {
        assert_eq!(
            frames(
                "response.function_call_arguments.delta",
                r#"{"output_index":0,"delta":"{\"code\":"}"#,
            )?,
            vec![Frame::ToolCallArguments {
                index: Some(0),
                fragment: String::from("{\"code\":"),
            }]
        );
        Ok(())
    }

    #[test]
    fn the_terminal_event_carries_the_usage_and_the_end() -> Fallible {
        let decoded = decode(&named(
            "response.completed",
            r#"{"response":{"status":"completed","usage":{"input_tokens":100,"output_tokens":40,"input_tokens_details":{"cached_tokens":64},"output_tokens_details":{"reasoning_tokens":10}}}}"#,
        ))?;
        match decoded {
            Decoded::Done(frames) => assert_eq!(
                frames,
                vec![Frame::Usage(Usage {
                    input: 100,
                    cache_read: 64,
                    cache_write: 0,
                    output: 40,
                    reasoning: 10,
                    reported_cost_micros: None,
                })]
            ),
            Decoded::Frames(_) | Decoded::Ignored => {
                return Err("a completed response must end the stream".into());
            }
        }
        Ok(())
    }

    #[test]
    fn an_incomplete_response_is_a_cut_turn() -> Fallible {
        let decoded = decode(&named(
            "response.incomplete",
            r#"{"response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}"#,
        ))?;
        match decoded {
            Decoded::Done(frames) => assert_eq!(frames, vec![Frame::Finish(WireFinish::Length)]),
            Decoded::Frames(_) | Decoded::Ignored => {
                return Err("an incomplete response must end the stream".into());
            }
        }
        Ok(())
    }

    #[test]
    fn a_failed_response_is_an_error_frame() -> Fallible {
        assert_eq!(
            frames(
                "response.failed",
                r#"{"response":{"status":"failed","error":{"message":"upstream reset"}}}"#,
            )?,
            vec![Frame::Error {
                status: 500,
                message: String::from("upstream reset"),
            }]
        );
        Ok(())
    }

    #[test]
    fn a_keepalive_is_ignored() -> Fallible {
        assert!(matches!(decode(&SseEvent::Comment)?, Decoded::Ignored));
        assert!(matches!(decode(&SseEvent::Empty)?, Decoded::Ignored));
        Ok(())
    }

    #[test]
    fn an_unknown_event_is_ignored() -> Fallible {
        assert!(matches!(
            decode(&named("response.created", r#"{"response":{}}"#))?,
            Decoded::Ignored
        ));
        Ok(())
    }

    #[test]
    fn a_payload_that_is_not_json_is_a_bad_response() -> Fallible {
        let error = decode(&named("response.output_text.delta", "not json")).err();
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
    fn the_body_sends_input_items_rather_than_messages() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.system("be brief");
        conversation.user("hi");
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &Capability::reference());
        let input = body
            .get("input")
            .and_then(|input| input.as_array())
            .cloned()
            .unwrap_or_default();
        assert_eq!(input.len(), 2, "{body}");
        assert_eq!(
            input
                .first()
                .and_then(|item| item.get("content"))
                .and_then(|content| content.get(0))
                .and_then(|part| part.get("type"))
                .and_then(|kind| kind.as_str()),
            Some("input_text")
        );
        assert!(body.get("messages").is_none());
        assert_eq!(
            body.get("max_output_tokens").and_then(Value::as_u64),
            None,
            "no limit was asked for"
        );
        Ok(())
    }

    #[test]
    fn the_body_reports_the_output_limit_it_applied() -> Fallible {
        let request = CompletionRequest::new("m").with_max_output(200_000);
        let built = body(&request, &Capability::reference());
        assert_eq!(
            built.get("max_output_tokens").and_then(Value::as_u64),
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
        let honoured = body(
            &CompletionRequest::new("m").with_max_output(1_000),
            &Capability::reference(),
        );
        assert_eq!(honoured.clamped, None);
        Ok(())
    }

    #[test]
    fn the_body_turns_a_tool_answer_into_an_output_item() -> Fallible {
        let completion = Completion {
            tool_calls: vec![ToolCall::new("call_1", "repl", "{}")],
            end: TurnEnd::ToolCalls,
            ..Completion::empty()
        };
        let mut conversation = Conversation::new();
        conversation.user("add");
        conversation.assistant(&completion);
        conversation.tool_result(crate::replen_provider::message::ToolResult::for_call(
            "call_1", "4",
        ))?;
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &Capability::reference());
        let input = body
            .get("input")
            .and_then(|input| input.as_array())
            .cloned()
            .unwrap_or_default();
        let kinds: Vec<&str> = input
            .iter()
            .filter_map(|item| item.get("type").and_then(|kind| kind.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec!["function_call", "function_call_output"],
            "{body}"
        );
        Ok(())
    }

    #[test]
    fn a_message_that_carries_an_image_sends_an_image_part() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.user_with_image("look", "https://example/x.png");
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &Capability::reference());
        assert_eq!(
            body.get("input")
                .and_then(|input| input.get(0))
                .and_then(|item| item.get("content"))
                .and_then(|content| content.get(1))
                .and_then(|part| part.get("type"))
                .and_then(|kind| kind.as_str()),
            Some("input_image")
        );
        Ok(())
    }

    #[test]
    fn a_tool_is_flat_not_nested() -> Fallible {
        let request = CompletionRequest::new("m").with_tools(vec![
            crate::replen_provider::request::ToolDefinition::new("repl", "run python"),
        ]);
        let body = body(&request, &Capability::reference());
        let tool = body
            .get("tools")
            .and_then(|tools| tools.get(0))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            tool.get("type").and_then(|kind| kind.as_str()),
            Some("function")
        );
        assert_eq!(
            tool.get("name").and_then(|name| name.as_str()),
            Some("repl")
        );
        assert!(tool.get("function").is_none(), "{tool}");
        Ok(())
    }

    #[test]
    fn a_reasoning_effort_goes_inside_its_own_object() -> Fallible {
        let mut request = CompletionRequest::new("m");
        request.reasoning = Some(crate::replen_provider::request::ReasoningEffort::High);
        let body = body(&request, &Capability::reference());
        assert_eq!(
            body.get("reasoning")
                .and_then(|reasoning| reasoning.get("effort"))
                .and_then(|effort| effort.as_str()),
            Some("high")
        );
        Ok(())
    }

    #[test]
    fn a_message_with_no_text_and_no_calls_adds_nothing() -> Fallible {
        let mut request = CompletionRequest::new("m");
        request.messages = vec![Message::assistant(&Completion::empty())];
        let body = body(&request, &Capability::reference());
        assert_eq!(
            body.get("input")
                .and_then(|input| input.as_array())
                .map(Vec::len),
            Some(0)
        );
        Ok(())
    }

    #[test]
    fn reasoning_item_done_is_preserved_for_the_next_request() -> Fallible {
        let raw =
            r#"{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"opaque-blob"}"#;
        let data = format!(r#"{{"output_index":0,"item":{raw}}}"#);
        let frames = frames("response.output_item.done", &data)?;
        assert!(matches!(
            frames.first(),
            Some(Frame::ReasoningStart { kind, payload, .. })
                if kind == "responses_reasoning" && payload.contains("opaque-blob")
        ));
        let mut completion = Completion::empty();
        completion.text = String::from("answer");
        completion.reasoning = vec![ReasoningBlock {
            kind: String::from("responses_reasoning"),
            text: String::new(),
            signature: raw.to_owned(),
        }];
        let mut conversation = Conversation::new();
        conversation.user("question").assistant(&completion);
        let mut request = CompletionRequest::new("m").with_conversation(&conversation);
        request.reasoning = Some(ReasoningEffort::High);
        let body = body(&request, &Capability::reference());
        assert_eq!(
            body.get("include")
                .and_then(Value::as_array)
                .map(|items| items
                    .iter()
                    .any(|item| item == "reasoning.encrypted_content")),
            Some(true)
        );
        let input = body
            .get("input")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("{}", "input"));
        assert_eq!(input[1]["type"], "reasoning");
        assert_eq!(input[1]["id"], "rs_1");
        assert_eq!(input[1]["encrypted_content"], "opaque-blob");
        assert_eq!(input[2]["role"], "assistant");
        Ok(())
    }
}
