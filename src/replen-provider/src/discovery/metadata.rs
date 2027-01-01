//! Reading `GET /models` metadata from provider endpoints.
//!
//! Providers agree on almost none of the field names. Refuseless and
//! OpenRouter-style endpoints declare context, output, efforts and modality
//! beside the model id; a bare OpenAI-compatible server declares only the id.
//! The parser reads every known spelling and leaves what is absent unknown.

use std::io::Read;

use serde_json::Value;

use crate::replen_provider::protocol::Protocol;
use crate::replen_provider::transport::{HttpRequest, Response, Transport};

use super::DiscoveryError;

/// The largest model listing body discovery will read.
const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;

/// What one endpoint declared about one model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelDeclaration {
    /// The model id the endpoint lists.
    pub id: String,
    /// Context window, when declared.
    pub context: Option<u32>,
    /// Output limit, when declared.
    pub max_output: Option<u32>,
    /// Offered reasoning efforts, when declared.
    pub efforts: Option<Vec<String>>,
    /// Default reasoning effort, when declared.
    pub default_effort: Option<String>,
    /// Whether images are accepted, when declared.
    pub vision: Option<bool>,
    /// Whether tools are accepted, when declared.
    pub tools: Option<bool>,
    /// Whether streaming is accepted, when declared.
    pub streaming: Option<bool>,
    /// Whether reasoning is supported, when declared.
    pub reasoning: Option<bool>,
    /// Pricing object, when declared.
    pub pricing: Option<Value>,
    /// Endpoint revision (often `created`), when declared.
    pub revision: Option<String>,
}

impl ModelDeclaration {
    /// A declaration carrying only the model id.
    pub fn id_only(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ..Self::default()
        }
    }
}

/// Fetch the endpoint's model listing.
///
/// `headers` carries protocol headers the adapter requires (for example
/// `anthropic-version`); authentication is the transport's job.
///
/// # Errors
///
/// [`DiscoveryError`] when the transport fails, the endpoint answers a
/// non-success status, or the body is not a model listing.
pub fn fetch_models<T: Transport + ?Sized>(
    transport: &T,
    base_url: &str,
    headers: &[(String, String)],
) -> Result<Vec<ModelDeclaration>, DiscoveryError> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let response = transport.send(HttpRequest::get(url, headers.to_vec()))?;
    let value = response_json(response)?;
    parse_models(&value)
}

/// Fetch one model's detail record.
///
/// # Errors
///
/// [`DiscoveryError`] when the transport fails, the endpoint answers a
/// non-success status, or the body is not a model object.
pub fn fetch_model<T: Transport + ?Sized>(
    transport: &T,
    base_url: &str,
    model: &str,
    headers: &[(String, String)],
) -> Result<ModelDeclaration, DiscoveryError> {
    let url = format!(
        "{}/models/{}",
        base_url.trim_end_matches('/'),
        encode_path_segment(model)
    );
    let response = transport.send(HttpRequest::get(url, headers.to_vec()))?;
    let value = response_json(response)?;
    let object = value.get("data").unwrap_or(&value);
    parse_model(object).ok_or_else(|| {
        DiscoveryError::BadResponse(String::from("the model detail has no model id"))
    })
}

/// Parse a model listing from a JSON document.
///
/// Accepts `{ "data": [...] }`, `{ "models": [...] }` and a bare array. A
/// listing with no recognizable array is a bad response rather than an empty
/// success, so an endpoint that answered an error page is not mistaken for an
/// endpoint with no models.
///
/// # Errors
///
/// [`DiscoveryError::BadResponse`] when the JSON has no recognizable listing.
pub fn parse_models(payload: &Value) -> Result<Vec<ModelDeclaration>, DiscoveryError> {
    let items = if let Some(items) = payload.get("data").and_then(Value::as_array) {
        items
    } else if let Some(items) = payload.get("models").and_then(Value::as_array) {
        items
    } else if let Some(items) = payload.as_array() {
        items
    } else {
        return Err(DiscoveryError::BadResponse(String::from(
            "expected an array under data/models or at the top level",
        )));
    };
    let mut models = Vec::new();
    for item in items {
        if let Some(id) = item
            .get("id")
            .or_else(|| item.get("model"))
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
        {
            let mut declaration =
                parse_model(item).unwrap_or_else(|| ModelDeclaration::id_only(id));
            id.clone_into(&mut declaration.id);
            models.push(declaration);
        } else if let Some(id) = item.as_str() {
            models.push(ModelDeclaration::id_only(id));
        }
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));
    models.dedup_by(|left, right| left.id == right.id);
    Ok(models)
}

/// Parse one model object's metadata.
pub fn parse_model(item: &Value) -> Option<ModelDeclaration> {
    let id = item
        .get("id")
        .or_else(|| item.get("model"))
        .or_else(|| item.get("name"))
        .and_then(Value::as_str)?;
    let context = u32_field(
        item,
        &[
            "/context_length",
            "/context_window",
            "/max_context_length",
            "/max_input_tokens",
            "/limit/context",
            "/inputTokenLimit",
        ],
    );
    let max_output = u32_field(
        item,
        &[
            "/max_output_tokens",
            "/max_completion_tokens",
            "/limit/output",
            "/top_provider/max_completion_tokens",
            "/outputTokenLimit",
        ],
    );
    let efforts = string_list_field(
        item,
        &[
            "/reasoning_efforts",
            "/reasoningEfforts",
            "/supported_reasoning_efforts",
            "/capabilities/reasoning/effort",
            "/reasoning/effort",
        ],
    )
    .map(dedup_efforts);
    let default_effort = string_field(
        item,
        &[
            "/reasoning_default",
            "/default_reasoning_effort",
            "/capabilities/reasoning/default",
        ],
    );
    let vision = bool_field(
        item,
        &[
            "/vision",
            "/capabilities/vision",
            "/capabilities/image_input",
            "/architecture/modalities",
        ],
    )
    .or_else(|| vision_from_modalities(item));
    let tools = bool_field(item, &["/capabilities/tools"]).or_else(|| {
        string_list_field(item, &["/supported_parameters"]).map(|parameters| {
            parameters
                .iter()
                .any(|parameter| parameter == "tools" || parameter == "tool_choice")
        })
    });
    let streaming = bool_field(item, &["/capabilities/streaming"]);
    let reasoning = bool_field(item, &["/reasoning", "/capabilities/reasoning/supported"])
        .or_else(|| efforts.as_ref().map(|levels| !levels.is_empty()));
    let pricing = item
        .get("pricing")
        .filter(|value| !value.is_null())
        .cloned();
    let revision = item
        .get("created")
        .or_else(|| item.get("revision"))
        .or_else(|| item.get("updated_at"))
        .and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        });
    Some(ModelDeclaration {
        id: id.to_owned(),
        context,
        max_output,
        efforts,
        default_effort,
        vision,
        tools,
        streaming,
        reasoning,
        pricing,
        revision,
    })
}

fn vision_from_modalities(item: &Value) -> Option<bool> {
    let list = item
        .get("architecture")
        .and_then(|architecture| architecture.get("input_modalities"))
        .or_else(|| item.get("input"))?;
    let list = list.as_array()?;
    Some(list.iter().any(|value| {
        value
            .as_str()
            .is_some_and(|name| matches!(name, "image" | "image_url" | "vision"))
    }))
}

fn dedup_efforts(levels: Vec<String>) -> Vec<String> {
    let mut seen = Vec::new();
    for level in levels {
        let level = level.trim().to_owned();
        if !level.is_empty() && !seen.contains(&level) {
            seen.push(level);
        }
    }
    let rank = |level: &str| match level {
        "off" | "none" => 0,
        "low" => 1,
        "medium" => 2,
        "high" => 3,
        "xhigh" => 4,
        "max" => 5,
        _ => 6,
    };
    seen.sort_by(|left, right| rank(left).cmp(&rank(right)).then_with(|| left.cmp(right)));
    seen
}

fn value_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a Value> {
    value.pointer(pointer)
}

fn u32_field(value: &Value, pointers: &[&str]) -> Option<u32> {
    for pointer in pointers {
        let Some(field) = value_at(value, pointer) else {
            continue;
        };
        if let Some(number) = field.as_u64()
            && let Ok(number) = u32::try_from(number)
        {
            return Some(number);
        }
        if let Some(text) = field.as_str()
            && let Ok(number) = text.trim().parse::<u32>()
        {
            return Some(number);
        }
    }
    None
}

fn bool_field(value: &Value, pointers: &[&str]) -> Option<bool> {
    for pointer in pointers {
        if let Some(flag) = value_at(value, pointer).and_then(Value::as_bool) {
            return Some(flag);
        }
    }
    None
}

fn string_field(value: &Value, pointers: &[&str]) -> Option<String> {
    for pointer in pointers {
        if let Some(text) = value_at(value, pointer).and_then(Value::as_str) {
            return Some(text.to_owned());
        }
    }
    None
}

fn string_list_field(value: &Value, pointers: &[&str]) -> Option<Vec<String>> {
    for pointer in pointers {
        let Some(field) = value_at(value, pointer) else {
            continue;
        };
        if let Some(items) = field.as_array() {
            let strings: Vec<String> = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if !strings.is_empty() || items.is_empty() {
                return Some(strings);
            }
        }
    }
    None
}

fn response_json(response: Response) -> Result<Value, DiscoveryError> {
    let status = response.status();
    let mut bytes = Vec::new();
    response
        .into_body()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| DiscoveryError::Transport(error.to_string()))?;
    if bytes.len() as u64 > MAX_BODY_BYTES {
        return Err(DiscoveryError::BadResponse(format!(
            "the response exceeds {MAX_BODY_BYTES} bytes"
        )));
    }
    let text = String::from_utf8_lossy(&bytes);
    if !(200..300).contains(&status) {
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| text.chars().take(240).collect());
        return Err(DiscoveryError::Status { status, message });
    }
    serde_json::from_str(&text)
        .map_err(|error| DiscoveryError::BadResponse(format!("not JSON: {error}")))
}

/// Percent-encode one path segment, including `/`, so nested model ids stay
/// one segment.
#[must_use]
pub fn encode_path_segment(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = std::fmt::Write::write_fmt(&mut encoded, format_args!("%{byte:02X}"));
        }
    }
    encoded
}

/// Protocol headers discovery needs for an adapter kind.
#[must_use]
pub fn protocol_headers(protocol: Protocol) -> Vec<(String, String)> {
    match protocol {
        Protocol::Messages => vec![(
            String::from("anthropic-version"),
            String::from("2023-06-01"),
        )],
        Protocol::ChatCompletions | Protocol::Responses | Protocol::Gemini => Vec::new(),
    }
}
