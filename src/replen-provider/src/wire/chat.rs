//! The chat-completions decoder: the `OI` wire, as the field names actually are.
//!
//! # The tolerance is the specification
//!
//! Every `#[serde(default)]` in this file is a provider that omitted the field,
//! and every `Option` is a provider that sent `null`. That is not defensiveness
//! for its own sake: the quirk list in `SPEC.md` section 7.1 names two of them
//! exactly - "missing or `null` `arguments` for zero-parameter tools" - and the
//! two shapes arrive from the same server on different days.
//!
//! The cache field is the other one. `prompt_tokens_details.cached_tokens` is
//! the `OI` spelling, `prompt_cache_hit_tokens` is `DeepSeek`'s, and
//! `cache_read_input_tokens` is Anthropic's; a server that is "compatible"
//! enough to serve this protocol may send any of them, and one that sends two
//! has reported one figure twice. Taking the largest is right in both cases and
//! summing is the defect the quirk list calls double-counting.
//!
//! # What is not tolerated
//!
//! A payload that is not JSON, and a payload that is JSON but not a chunk. Both
//! mean the stream is not this protocol any more, and guessing at what a
//! provider meant by a shape it invented is how an adapter ends up with a
//! branch per provider.

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Built, Decoded, error_message};
use crate::replen_provider::capability::Capability;
use crate::replen_provider::completion::ToolCall;
use crate::replen_provider::error::Error;
use crate::replen_provider::frame::{Frame, WireFinish};
use crate::replen_provider::message::{Content, Message, Part};
use crate::replen_provider::request::{CompletionRequest, ToolChoice, ToolDefinition};
use crate::replen_provider::sse::SseEvent;
use crate::replen_provider::usage::{Reported, Usage};

/// The sentinel every `OI`-compatible stream ends with.
const DONE: &str = "[DONE]";

/// Decode one event.
pub(super) fn decode(event: &SseEvent) -> Result<Decoded, Error> {
    match event {
        // Keepalives and empty deltas are dropped here, before the turn builder
        // can see them. `docs/providers.md`: "Keepalives and empty deltas are
        // dropped before the turn loop sees them."
        SseEvent::Comment | SseEvent::Empty => Ok(Decoded::Ignored),
        SseEvent::Named { event, data } => {
            // A provider that reports a failure as a named event rather than a
            // failed chunk. Every other named event is somebody else's protocol.
            if event == "error" {
                Ok(Decoded::Frames(vec![Frame::Error {
                    status: 500,
                    message: error_message(data),
                }]))
            } else {
                Ok(Decoded::Ignored)
            }
        }
        SseEvent::Data(data) => {
            if data.trim() == DONE {
                return Ok(Decoded::Done(Vec::new()));
            }
            let chunk: Chunk = serde_json::from_str(data).map_err(|error| {
                Error::bad_response(format!("a chat chunk is not the expected JSON: {error}"))
            })?;
            Ok(Decoded::Frames(frames(chunk)))
        }
    }
}

/// Turn one chunk into the frames it carries.
fn frames(chunk: Chunk) -> Vec<Frame> {
    let mut frames = Vec::new();
    if let Some(error) = chunk.error {
        frames.push(Frame::Error {
            status: error.status(),
            message: error.message(),
        });
        return frames;
    }
    if let Some(usage) = chunk.usage {
        frames.push(Frame::Usage(usage.normalised()));
    }
    for choice in &chunk.choices {
        let reasoning = choice
            .delta
            .reasoning_content
            .as_ref()
            .or(choice.delta.reasoning.as_ref())
            .and_then(Value::as_str);
        if let Some(text) = reasoning
            && !text.is_empty()
        {
            frames.push(Frame::Reasoning {
                fragment: text.to_owned(),
            });
        }
        if let Some(text) = choice.delta.content.as_ref().and_then(Value::as_str)
            && !text.is_empty()
        {
            frames.push(Frame::Text {
                fragment: text.to_owned(),
            });
        }
        for call in &choice.delta.tool_calls {
            let name = call
                .function
                .as_ref()
                .and_then(|function| function.name.as_ref());
            if call.id.is_some() || name.is_some() {
                frames.push(Frame::ToolCallStart {
                    index: call.index,
                    id: call.id.clone(),
                    name: name.map_or_else(String::new, Clone::clone),
                });
            }
            if let Some(fragment) = call
                .function
                .as_ref()
                .and_then(|function| function.arguments.as_ref())
                .and_then(arguments_fragment)
            {
                frames.push(Frame::ToolCallArguments {
                    index: call.index,
                    fragment,
                });
            }
        }
        if let Some(reason) = &choice.finish_reason {
            frames.push(Frame::Finish(WireFinish::parse(reason)));
        }
    }
    frames
}

/// A `function.arguments` value as the text to append.
///
/// A string is appended as it is. An object, an array or a number is a server
/// that parsed the arguments before sending them, and re-serialising is the
/// only way to append the fragment to the ones before it. `null` is nothing:
/// the zero-parameter quirk, which normalises to `{}` at the end.
fn arguments_fragment(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => serde_json::to_string(other).ok(),
    }
}

/// Build the request body.
pub(super) fn body(request: &CompletionRequest, capability: &Capability) -> Built {
    let mut body = Map::new();
    let mut clamped = None;
    body.insert(String::from("model"), Value::String(request.model.clone()));
    body.insert(
        String::from("messages"),
        Value::Array(request.messages.iter().map(message).collect()),
    );
    body.insert(String::from("stream"), Value::Bool(true));
    // Without this the [OI] wire sends no usage at all on a stream, and a turn
    // nobody counted is a turn the budget cannot charge.
    body.insert(
        String::from("stream_options"),
        serde_json::json!({ "include_usage": true }),
    );
    if let Some(limit) = request.max_output {
        let bounded = capability.bound_max_output(limit);
        clamped = bounded.clamped.then_some(bounded);
        body.insert(String::from("max_tokens"), Value::from(bounded.value));
    }
    if !request.tools.is_empty() {
        body.insert(String::from("tools"), tools(request, capability));
        body.insert(
            String::from("tool_choice"),
            tool_choice(&request.tool_choice),
        );
    }
    if request.json_mode {
        body.insert(
            String::from("response_format"),
            serde_json::json!({ "type": "json_object" }),
        );
    }
    if let Some(effort) = request.reasoning {
        body.insert(
            String::from("reasoning_effort"),
            Value::String(effort.label().to_owned()),
        );
    }
    Built {
        body: Value::Object(body),
        clamped,
    }
}

/// One message on the wire.
fn message(message: &Message) -> Value {
    let mut object = Map::new();
    object.insert(
        String::from("role"),
        Value::String(message.role.label().to_owned()),
    );
    object.insert(String::from("content"), content(message));
    if !message.tool_calls.is_empty() {
        object.insert(
            String::from("tool_calls"),
            Value::Array(message.tool_calls.iter().map(tool_call).collect()),
        );
    }
    if let Some(id) = &message.tool_call_id {
        object.insert(String::from("tool_call_id"), Value::String(id.clone()));
    }
    if let Some(name) = &message.name {
        object.insert(String::from("name"), Value::String(name.clone()));
    }
    let reasoning: String = message
        .reasoning
        .iter()
        .filter(|block| block.kind == "reasoning_content")
        .map(|block| block.text.as_str())
        .collect::<Vec<_>>()
        .join("");
    if !reasoning.is_empty() {
        object.insert(String::from("reasoning_content"), Value::String(reasoning));
    }
    Value::Object(object)
}

/// A message's content, which is a string unless it carries an image.
fn content(message: &Message) -> Value {
    match &message.content {
        Content::Text(text) => {
            // An assistant message that only asked for tools has no text, and
            // the wire spells that `null` rather than an empty string.
            if text.is_empty() && !message.tool_calls.is_empty() {
                Value::Null
            } else {
                Value::String(text.clone())
            }
        }
        Content::Parts(parts) => Value::Array(
            parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => {
                        serde_json::json!({ "type": "text", "text": text })
                    }
                    Part::Image { url } => serde_json::json!({
                        "type": "image_url",
                        "image_url": { "url": url },
                    }),
                })
                .collect(),
        ),
    }
}

/// One tool call on the wire.
fn tool_call(call: &ToolCall) -> Value {
    serde_json::json!({
        "id": call.id,
        "type": "function",
        "function": { "name": call.name, "arguments": call.arguments },
    })
}

/// The tool list.
fn tools(request: &CompletionRequest, capability: &Capability) -> Value {
    let strict = if request.strict_schema
        && capability.supports(crate::replen_provider::capability::Feature::StrictSchema)
    {
        Strictness::Required
    } else {
        Strictness::Optional
    };
    Value::Array(
        request
            .tools
            .iter()
            .map(|tool| tool_definition(tool, strict))
            .collect(),
    )
}

/// One tool definition.
#[derive(Clone, Copy)]
enum Strictness {
    Optional,
    Required,
}

fn tool_definition(tool: &ToolDefinition, strict: Strictness) -> Value {
    let mut function = Map::new();
    function.insert(String::from("name"), Value::String(tool.name.clone()));
    function.insert(
        String::from("description"),
        Value::String(tool.description.clone()),
    );
    function.insert(String::from("parameters"), tool.parameters.clone());
    if matches!(strict, Strictness::Required) {
        function.insert(String::from("strict"), Value::Bool(true));
    }
    serde_json::json!({ "type": "function", "function": Value::Object(function) })
}

/// The tool-choice field.
fn tool_choice(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => Value::String(String::from("auto")),
        ToolChoice::None => Value::String(String::from("none")),
        ToolChoice::Required => Value::String(String::from("required")),
        ToolChoice::Named(name) => serde_json::json!({
            "type": "function",
            "function": { "name": name },
        }),
    }
}

/// One streaming chunk, as the wire sends it.
#[derive(Debug, Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<WireUsage>,
    #[serde(default)]
    error: Option<WireError>,
}

/// One choice in a chunk.
#[derive(Debug, Default, Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
}

/// What changed in this chunk.
#[derive(Debug, Default, Deserialize)]
struct Delta {
    /// A value rather than a `String`: a provider that sends `null`, a number
    /// or a list of parts must not make the whole chunk unreadable.
    #[serde(default)]
    content: Option<Value>,
    #[serde(default)]
    reasoning_content: Option<Value>,
    #[serde(default)]
    reasoning: Option<Value>,
    #[serde(default)]
    tool_calls: Vec<ToolCallDelta>,
}

/// A tool call, or a fragment of one.
#[derive(Debug, Default, Deserialize)]
struct ToolCallDelta {
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

/// The function part of a tool call fragment.
#[derive(Debug, Default, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<Value>,
}

/// An error a provider put in the stream.
#[derive(Debug, Deserialize)]
struct WireError {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<Value>,
}

impl WireError {
    /// The status, when the provider named one that is a number.
    fn status(&self) -> u16 {
        self.code
            .as_ref()
            .and_then(Value::as_u64)
            .and_then(|code| u16::try_from(code).ok())
            .unwrap_or(500)
    }

    fn message(&self) -> String {
        self.message.as_ref().map_or_else(
            || String::from("the provider reported an error"),
            |message| crate::replen_provider::error::excerpt(message),
        )
    }
}

/// Usage, as the wire reports it, under every name the spectrum uses.
#[derive(Debug, Default, Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    reasoning_tokens: Option<u64>,
    #[serde(default)]
    prompt_cache_hit_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptDetails>,
    #[serde(default)]
    input_tokens_details: Option<PromptDetails>,
    #[serde(default)]
    completion_tokens_details: Option<ReasoningDetails>,
    #[serde(default, alias = "total_cost")]
    cost: Option<f64>,
}

/// The detail object the `OI` wire hangs cached tokens from.
#[derive(Debug, Default, Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
    #[serde(default)]
    cache_read_tokens: Option<u64>,
}

/// The detail object reasoning tokens hang from.
#[derive(Debug, Default, Deserialize)]
struct ReasoningDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

impl WireUsage {
    /// The one shape, with the three rules applied.
    fn normalised(&self) -> Usage {
        let input = self.prompt_tokens.or(self.input_tokens).unwrap_or(0);
        let output = self.completion_tokens.or(self.output_tokens).unwrap_or(0);
        let reasoning = [
            self.reasoning_tokens,
            self.completion_tokens_details
                .as_ref()
                .and_then(|details| details.reasoning_tokens),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        // One figure under several names is one figure: the largest, never the
        // sum.
        let cache_read = [
            self.prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens),
            self.prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cache_read_tokens),
            self.input_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens),
            self.prompt_cache_hit_tokens,
            self.cache_read_input_tokens,
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        Usage::from_reported(Reported {
            input,
            output,
            reasoning,
            cache_read,
            cache_write: self.cache_creation_input_tokens.unwrap_or(0),
        })
        .with_reported_cost_usd(self.cost)
    }
}

#[cfg(test)]
mod tests {
    use super::{Decoded, body, decode};
    use crate::replen_provider::capability::{Bounded, Capability};
    use crate::replen_provider::frame::{Frame, WireFinish};
    use crate::replen_provider::request::{
        CompletionRequest, ReasoningEffort, ToolChoice, ToolDefinition,
    };
    use crate::replen_provider::sse::SseEvent;
    use crate::replen_provider::usage::Usage;
    use serde_json::Value;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn chunk_frames(payload: &str) -> Result<Vec<Frame>, crate::replen_provider::error::Error> {
        match decode(&SseEvent::Data(payload.to_owned()))? {
            Decoded::Frames(frames) => Ok(frames),
            Decoded::Done(_) | Decoded::Ignored => Ok(Vec::new()),
        }
    }

    #[test]
    fn a_text_delta_is_a_text_frame() -> Fallible {
        let frames = chunk_frames(r#"{"choices":[{"delta":{"content":"he"}}]}"#)?;
        assert_eq!(
            frames,
            vec![Frame::Text {
                fragment: String::from("he")
            }]
        );
        Ok(())
    }

    #[test]
    fn an_empty_content_delta_is_no_frame() -> Fallible {
        assert_eq!(
            chunk_frames(r#"{"choices":[{"delta":{"content":""}}]}"#)?,
            []
        );
        assert_eq!(chunk_frames(r#"{"choices":[{"delta":{}}]}"#)?, []);
        assert_eq!(chunk_frames(r#"{"choices":[]}"#)?, []);
        Ok(())
    }

    #[test]
    fn the_done_sentinel_ends_the_stream() -> Fallible {
        assert!(matches!(
            decode(&SseEvent::Data(String::from("[DONE]")))?,
            Decoded::Done(_)
        ));
        assert!(matches!(
            decode(&SseEvent::Data(String::from(" [DONE] \n")))?,
            Decoded::Done(_)
        ));
        Ok(())
    }

    #[test]
    fn a_keepalive_and_an_empty_event_decode_to_nothing() -> Fallible {
        assert!(matches!(decode(&SseEvent::Comment)?, Decoded::Ignored));
        assert!(matches!(decode(&SseEvent::Empty)?, Decoded::Ignored));
        Ok(())
    }

    #[test]
    fn an_unknown_named_event_is_ignored() -> Fallible {
        assert!(matches!(
            decode(&SseEvent::Named {
                event: String::from("ping"),
                data: String::from("{}"),
            })?,
            Decoded::Ignored
        ));
        Ok(())
    }

    #[test]
    fn an_error_event_becomes_an_error_frame() -> Fallible {
        let frames = match decode(&SseEvent::Named {
            event: String::from("error"),
            data: String::from(r#"{"error":{"message":"upstream reset"}}"#),
        })? {
            Decoded::Frames(frames) => frames,
            Decoded::Done(_) | Decoded::Ignored => Vec::new(),
        };
        assert_eq!(
            frames,
            vec![Frame::Error {
                status: 500,
                message: String::from("upstream reset")
            }]
        );
        Ok(())
    }

    #[test]
    fn an_error_object_in_a_data_chunk_becomes_an_error_frame() -> Fallible {
        let frames = chunk_frames(r#"{"error":{"message":"bad key","code":401}}"#)?;
        assert_eq!(
            frames,
            vec![Frame::Error {
                status: 401,
                message: String::from("bad key")
            }]
        );
        Ok(())
    }

    #[test]
    fn a_payload_that_is_not_json_is_a_bad_response() -> Fallible {
        let error = decode(&SseEvent::Data(String::from("not json"))).err();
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
    fn a_tool_call_fragment_becomes_a_start_and_an_argument_frame() -> Fallible {
        let frames = chunk_frames(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"repl","arguments":"{\"code\":"}}]}}]}"#,
        )?;
        assert_eq!(
            frames,
            vec![
                Frame::ToolCallStart {
                    index: Some(0),
                    id: Some(String::from("call_1")),
                    name: String::from("repl"),
                },
                Frame::ToolCallArguments {
                    index: Some(0),
                    fragment: String::from("{\"code\":"),
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn an_arguments_fragment_without_a_name_is_arguments_only() -> Fallible {
        let frames = chunk_frames(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]}}]}"#,
        )?;
        assert_eq!(
            frames,
            vec![Frame::ToolCallArguments {
                index: Some(0),
                fragment: String::from("1}"),
            }]
        );
        Ok(())
    }

    #[test]
    fn arguments_sent_as_an_object_are_serialised() -> Fallible {
        // A server that parsed the arguments before sending them. Appending is
        // still possible once they are text again.
        let frames = chunk_frames(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"t","arguments":{"code":"1"}}}]}}]}"#,
        )?;
        assert!(
            frames.iter().any(|frame| matches!(
                frame,
                Frame::ToolCallArguments { fragment, .. } if fragment == r#"{"code":"1"}"#
            )),
            "unexpected: {frames:?}"
        );
        Ok(())
    }

    #[test]
    fn a_null_arguments_value_is_no_fragment() -> Fallible {
        let frames = chunk_frames(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"t","arguments":null}}]}}]}"#,
        )?;
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, Frame::ToolCallArguments { .. })),
            "unexpected: {frames:?}"
        );
        Ok(())
    }

    #[test]
    fn a_finish_reason_becomes_a_finish_frame() -> Fallible {
        let frames = chunk_frames(r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#)?;
        assert_eq!(frames, vec![Frame::Finish(WireFinish::Length)]);
        Ok(())
    }

    #[test]
    fn usage_is_read_under_every_name_the_spectrum_uses() -> Fallible {
        let openai = chunk_frames(
            r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":40,"prompt_tokens_details":{"cached_tokens":64},"completion_tokens_details":{"reasoning_tokens":10}}}"#,
        )?;
        assert_eq!(
            openai,
            vec![Frame::Usage(Usage {
                input: 100,
                cache_read: 64,
                cache_write: 0,
                output: 40,
                reasoning: 10,
                reported_cost_micros: None,
            })]
        );

        let deepseek = chunk_frames(
            r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":40,"prompt_cache_hit_tokens":64,"prompt_cache_miss_tokens":36}}"#,
        )?;
        assert_eq!(
            deepseek,
            vec![Frame::Usage(Usage {
                input: 100,
                cache_read: 64,
                output: 40,
                ..Usage::ZERO
            })]
        );
        Ok(())
    }

    #[test]
    fn two_cache_field_names_are_one_figure() -> Fallible {
        let frames = chunk_frames(
            r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":40,"prompt_cache_hit_tokens":64,"prompt_tokens_details":{"cached_tokens":64}}}"#,
        )?;
        assert_eq!(
            frames,
            vec![Frame::Usage(Usage {
                input: 100,
                cache_read: 64,
                output: 40,
                ..Usage::ZERO
            })]
        );
        Ok(())
    }

    #[test]
    fn a_body_carries_the_model_the_stream_flag_and_the_usage_option() -> Fallible {
        let request = CompletionRequest::new("m");
        let body = body(&request, &Capability::reference());
        assert_eq!(body.get("model").and_then(Value::as_str), Some("m"));
        assert_eq!(body.get("stream").and_then(Value::as_bool), Some(true));
        assert_eq!(
            body.get("stream_options")
                .and_then(|v| v.get("include_usage"))
                .and_then(Value::as_bool),
            Some(true)
        );
        assert!(body.get("tools").is_none(), "no tools were offered");
        Ok(())
    }

    #[test]
    fn a_body_bounds_the_output_limit_to_the_model() -> Fallible {
        let request = CompletionRequest::new("m").with_max_output(200_000);
        let body = body(&request, &Capability::reference());
        assert_eq!(body.get("max_tokens").and_then(Value::as_u64), Some(16_384));
        assert_eq!(
            body.clamped,
            Some(Bounded {
                value: 16_384,
                clamped: true
            }),
            "the encoder must not drop the clamp it applied"
        );
        Ok(())
    }

    #[test]
    fn a_body_sends_strict_only_when_the_record_has_it() -> Fallible {
        let request = CompletionRequest::new("m")
            .with_tools(vec![ToolDefinition::new("repl", "run").strict()]);
        let mut request = request;
        request.strict_schema = true;

        let with = body(&request, &Capability::reference());
        let strict = with
            .get("tools")
            .and_then(|tools| tools.get(0))
            .and_then(|tool| tool.get("function"))
            .and_then(|function| function.get("strict"));
        assert_eq!(strict.and_then(Value::as_bool), Some(true));

        let mut loose_record = Capability::reference();
        loose_record.strict_schema = false;
        let without = body(&request, &loose_record);
        let strict = without
            .get("tools")
            .and_then(|tools| tools.get(0))
            .and_then(|tool| tool.get("function"))
            .and_then(|function| function.get("strict"));
        assert_eq!(strict, None, "a model without strict schema is not asked");
        Ok(())
    }

    #[test]
    fn a_body_names_the_tool_choice_and_the_effort() -> Fallible {
        let mut request =
            CompletionRequest::new("m").with_tools(vec![ToolDefinition::new("repl", "run")]);
        request.tool_choice = ToolChoice::Named(String::from("repl"));
        request.reasoning = Some(ReasoningEffort::Low);
        request.json_mode = true;
        let body = body(&request, &Capability::reference());
        assert_eq!(
            body.get("tool_choice")
                .and_then(|choice| choice.get("function"))
                .and_then(|function| function.get("name"))
                .and_then(|name| name.as_str()),
            Some("repl")
        );
        assert_eq!(
            body.get("reasoning_effort").and_then(|v| v.as_str()),
            Some("low")
        );
        assert_eq!(
            body.get("response_format")
                .and_then(|format| format.get("type"))
                .and_then(|t| t.as_str()),
            Some("json_object")
        );
        Ok(())
    }

    #[test]
    fn an_assistant_message_that_only_called_tools_has_null_content() -> Fallible {
        let completion = crate::replen_provider::completion::Completion {
            tool_calls: vec![crate::replen_provider::completion::ToolCall::new(
                "c", "repl", "{}",
            )],
            end: crate::replen_provider::completion::TurnEnd::ToolCalls,
            ..crate::replen_provider::completion::Completion::empty()
        };
        let mut conversation = crate::replen_provider::message::Conversation::new();
        conversation.assistant(&completion);
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &Capability::reference());
        let content = body
            .get("messages")
            .and_then(|messages| messages.get(0))
            .and_then(|message| message.get("content"));
        assert_eq!(content, Some(&serde_json::Value::Null));
        Ok(())
    }

    #[test]
    fn an_image_message_carries_parts() -> Fallible {
        let mut conversation = crate::replen_provider::message::Conversation::new();
        conversation.user_with_image("look", "https://example/x.png");
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &Capability::reference());
        let parts = body
            .get("messages")
            .and_then(|messages| messages.get(0))
            .and_then(|message| message.get("content"))
            .and_then(|content| content.as_array())
            .cloned()
            .unwrap_or_default();
        assert_eq!(parts.len(), 2, "{body}");
        assert_eq!(
            parts
                .get(1)
                .and_then(|part| part.get("image_url"))
                .and_then(|image| image.get("url"))
                .and_then(|url| url.as_str()),
            Some("https://example/x.png")
        );
        Ok(())
    }

    #[test]
    fn reasoning_content_is_a_separate_frame_and_never_answer_text() -> Fallible {
        let Decoded::Frames(frames) = decode(&SseEvent::Data(String::from(
            r#"{"choices":[{"delta":{"reasoning_content":"think ","content":"answer"}}]}"#,
        )))?
        else {
            return Err("expected frames".into());
        };
        assert!(matches!(&frames[0], Frame::Reasoning { fragment } if fragment == "think "));
        assert!(matches!(&frames[1], Frame::Text { fragment } if fragment == "answer"));
        Ok(())
    }

    #[test]
    fn chat_reasoning_content_round_trips_into_the_next_request() -> Fallible {
        use crate::replen_provider::completion::Completion;
        use crate::replen_provider::message::{Conversation, ReasoningBlock};
        let mut builder = crate::replen_provider::turn::TurnBuilder::new();
        builder.apply(Frame::Reasoning {
            fragment: String::from("think "),
        })?;
        builder.apply(Frame::Reasoning {
            fragment: String::from("hard"),
        })?;
        builder.apply(Frame::Text {
            fragment: String::from("answer"),
        })?;
        builder.finish(crate::replen_provider::turn::StreamEnd::SawDone)?;
        let completion = builder.completion();
        assert_eq!(completion.text, "answer");
        assert_eq!(completion.reasoning.len(), 1);
        assert_eq!(completion.reasoning[0].kind, "reasoning_content");
        assert_eq!(completion.reasoning[0].text, "think hard");
        let mut completion_with_reasoning = Completion::empty();
        completion_with_reasoning.text = String::from("answer");
        completion_with_reasoning.reasoning = vec![ReasoningBlock {
            kind: String::from("reasoning_content"),
            text: String::from("think hard"),
            signature: String::new(),
        }];
        let mut conversation = Conversation::new();
        conversation
            .user("question")
            .assistant(&completion_with_reasoning);
        let request = CompletionRequest::new("m").with_conversation(&conversation);
        let body = body(&request, &Capability::reference());
        let assistant = body
            .get("messages")
            .and_then(serde_json::Value::as_array)
            .and_then(|messages| messages.last())
            .unwrap_or_else(|| panic!("{}", "assistant message"));
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(assistant["reasoning_content"], "think hard");
        assert_eq!(assistant["content"], "answer");
        Ok(())
    }
}
