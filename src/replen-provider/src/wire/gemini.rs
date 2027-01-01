// SPDX-License-Identifier: MIT OR Apache-2.0
//! Gemini native generateContent wire: request body and SSE decoder.
//!
//! Gemini has its own shape: `contents` with `user`/`model` roles,
//! `functionCall`/`functionResponse` parts, `usageMetadata` counters and a
//! model-named `streamGenerateContent?alt=sse` endpoint. Nothing here leaks a
//! Gemini field name past the `Frame` boundary.

use serde_json::{Map, Value, json};

use super::{Built, Decoded, error_message};
use crate::replen_provider::capability::{Capability, Feature};
use crate::replen_provider::error::Error;
use crate::replen_provider::frame::{Frame, WireFinish};
use crate::replen_provider::message::{Content, Message, Part, Role};
use crate::replen_provider::request::{
    CompletionRequest, ReasoningEffort, ToolChoice, ToolDefinition,
};
use crate::replen_provider::sse::SseEvent;
use crate::replen_provider::usage::{Reported, Usage};

pub(super) fn check(request: &CompletionRequest, _capability: &Capability) -> Result<(), Error> {
    request.check_cache()
}

/// Build the Gemini generateContent request body.
pub(super) fn body(request: &CompletionRequest, capability: &Capability) -> Built {
    let mut body = Map::new();
    let system: Vec<Value> = request
        .messages
        .iter()
        .filter(|message| message.role == Role::System)
        .map(|message| json!({"text": message.content.text()}))
        .collect();
    if !system.is_empty() {
        body.insert(String::from("systemInstruction"), json!({"parts": system}));
    }
    let contents: Vec<Value> = request
        .messages
        .iter()
        .filter(|message| message.role != Role::System)
        .map(message)
        .collect();
    body.insert(String::from("contents"), Value::Array(contents));
    if !request.tools.is_empty() {
        body.insert(
            String::from("tools"),
            tools(&request.tools, capability, request),
        );
        body.insert(
            String::from("toolConfig"),
            json!({"functionCallingConfig": tool_config(&request.tool_choice)}),
        );
    }
    let mut generation = Map::new();
    let mut clamped = None;
    if let Some(limit) = request.max_output {
        let bounded = capability.bound_max_output(limit);
        clamped = bounded.clamped.then_some(bounded);
        generation.insert(String::from("maxOutputTokens"), Value::from(bounded.value));
    }
    if request.json_mode {
        generation.insert(
            String::from("responseMimeType"),
            Value::String(String::from("application/json")),
        );
    }
    if let Some(effort) = request.reasoning {
        let budget = thinking_budget(effort, capability.max_output);
        generation.insert(
            String::from("thinkingConfig"),
            json!({"thinkingBudget": budget}),
        );
    }
    if !generation.is_empty() {
        body.insert(String::from("generationConfig"), Value::Object(generation));
    }
    Built {
        body: Value::Object(body),
        clamped,
    }
}

fn thinking_budget(effort: ReasoningEffort, max_output: u32) -> u32 {
    let requested = match effort {
        ReasoningEffort::Off => 0,
        ReasoningEffort::Low => 1_024,
        ReasoningEffort::Medium => 4_096,
        ReasoningEffort::High => 8_192,
        ReasoningEffort::XHigh => 16_384,
        ReasoningEffort::Max => 24_576,
    };
    if requested == 0 {
        return 0;
    }
    requested.min(max_output.saturating_sub(256))
}

fn tools(tools: &[ToolDefinition], capability: &Capability, request: &CompletionRequest) -> Value {
    let _strict = request.strict_schema && capability.supports(Feature::StrictSchema);
    let declarations: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
            })
        })
        .collect();
    json!([{"functionDeclarations": declarations}])
}

fn tool_config(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => json!({"mode": "AUTO"}),
        ToolChoice::None => json!({"mode": "NONE"}),
        ToolChoice::Required => json!({"mode": "ANY"}),
        ToolChoice::Named(name) => json!({"mode": "ANY", "allowedFunctionNames": [name]}),
    }
}

fn message(message: &Message) -> Value {
    let role = if message.role == Role::Assistant {
        "model"
    } else {
        "user"
    };
    let mut parts = Vec::new();
    match &message.content {
        Content::Text(text) => {
            if !text.is_empty() && message.tool_calls.is_empty() && message.role != Role::Tool {
                parts.push(json!({"text": text}));
            }
        }
        Content::Parts(items) => {
            for part in items {
                match part {
                    Part::Text(text) => parts.push(json!({"text": text})),
                    Part::Image { url } => parts.push(image_part(url)),
                }
            }
        }
    }
    if message.role == Role::Tool {
        let name = message
            .name
            .clone()
            .or_else(|| message.tool_call_id.clone())
            .unwrap_or_else(|| String::from("tool"));
        parts.push(json!({
            "functionResponse": {
                "name": name,
                "response": {"result": message.content.text()}
            }
        }));
    }
    for call in &message.tool_calls {
        let args = serde_json::from_str::<Value>(&call.arguments).unwrap_or(Value::Null);
        let args = if args.is_object() { args } else { json!({}) };
        parts.push(json!({
            "functionCall": {
                "name": call.name,
                "args": args
            }
        }));
    }
    json!({"role": role, "parts": parts})
}

fn image_part(url: &str) -> Value {
    if let Some(rest) = url.strip_prefix("data:")
        && let Some((mime, data)) = rest.split_once(";base64,")
    {
        return json!({"inlineData": {"mimeType": mime, "data": data}});
    }
    json!({"fileData": {"fileUri": url}})
}

/// Decode one Gemini SSE event.
pub(super) fn decode(event: &SseEvent) -> Result<Decoded, Error> {
    match event {
        SseEvent::Comment | SseEvent::Empty => Ok(Decoded::Ignored),
        SseEvent::Named { event, data } => {
            if event == "error" {
                Ok(Decoded::Frames(vec![Frame::Error {
                    status: 500,
                    message: error_message(data),
                }]))
            } else {
                decode_data(data)
            }
        }
        SseEvent::Data(data) => decode_data(data),
    }
}

fn decode_data(data: &str) -> Result<Decoded, Error> {
    if data.trim() == "[DONE]" {
        return Ok(Decoded::Done(Vec::new()));
    }
    let value: Value = serde_json::from_str(data).map_err(|error| {
        Error::bad_response(format!("a Gemini chunk is not the expected JSON: {error}"))
    })?;
    if !value.is_object() {
        return Err(Error::bad_response("a Gemini chunk is not a JSON object"));
    }
    if let Some(error) = value.get("error") {
        let status = error
            .get("code")
            .and_then(Value::as_u64)
            .and_then(|code| u16::try_from(code).ok())
            .unwrap_or(500);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| error_message(data), str::to_owned);
        return Ok(Decoded::Frames(vec![Frame::Error { status, message }]));
    }
    let mut frames = Vec::new();
    if let Some(usage) = value.get("usageMetadata") {
        frames.push(Frame::Usage(usage_metadata(usage)));
    }
    if let Some(block) = value
        .get("promptFeedback")
        .and_then(|feedback| feedback.get("blockReason"))
        .and_then(Value::as_str)
        .filter(|reason| !reason.is_empty())
    {
        let _ = block;
        frames.push(Frame::Finish(WireFinish::Filtered));
    }
    if let Some(candidates) = value.get("candidates").and_then(Value::as_array) {
        for candidate in candidates {
            if let Some(parts) = candidate
                .get("content")
                .and_then(|content| content.get("parts"))
                .and_then(Value::as_array)
            {
                for (index, part) in parts.iter().enumerate() {
                    let thought = part
                        .get("thought")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(text) = part.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        if thought {
                            frames.push(Frame::Reasoning {
                                fragment: text.to_owned(),
                            });
                        } else {
                            frames.push(Frame::Text {
                                fragment: text.to_owned(),
                            });
                        }
                    }
                    if let Some(call) = part.get("functionCall") {
                        let name = call
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let id = call.get("id").and_then(Value::as_str).map(str::to_owned);
                        let index = u32::try_from(index).unwrap_or(0);
                        frames.push(Frame::ToolCallStart {
                            index: Some(index),
                            id: id.clone(),
                            name,
                        });
                        let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
                        let fragment = if args.is_null() {
                            String::from("{}")
                        } else {
                            serde_json::to_string(&args).unwrap_or_else(|_| String::from("{}"))
                        };
                        frames.push(Frame::ToolCallArguments {
                            index: Some(index),
                            fragment,
                        });
                        frames.push(Frame::ToolCallEnd {
                            index: Some(index),
                            id,
                        });
                    }
                }
            }
            if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
                frames.push(Frame::Finish(finish(reason)));
            }
        }
    }
    Ok(Decoded::Frames(frames))
}

fn finish(reason: &str) -> WireFinish {
    match reason.trim() {
        "STOP" | "FINISH_REASON_STOP" => WireFinish::Stop,
        "MAX_TOKENS" | "FINISH_REASON_MAX_TOKENS" => WireFinish::Length,
        "SAFETY"
        | "RECITATION"
        | "BLOCKLIST"
        | "PROHIBITED_CONTENT"
        | "SPII"
        | "FINISH_REASON_SAFETY" => WireFinish::Filtered,
        _ => WireFinish::Unstated,
    }
}

fn usage_metadata(metadata: &Value) -> Usage {
    let count = |key: &str| metadata.get(key).and_then(Value::as_u64).unwrap_or(0);
    Usage::from_reported(Reported {
        input: count("promptTokenCount"),
        output: count("candidatesTokenCount"),
        reasoning: count("thoughtsTokenCount"),
        cache_read: count("cachedContentTokenCount"),
        cache_write: 0,
    })
}
