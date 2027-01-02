//! Bounded active probes for model capabilities.
//!
//! Metadata answers ceilings (context, output) and usually effort levels.
//! Everything else is established by small requests: one parameter at a time,
//! `max_tokens` 1–8, never a large payload. A server-side 400 is a refusal; a
//! 200 is acceptance; a response that shows the behaviour is observation. A
//! prose answer that elects not to call a tool does not turn `tools` off.

use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::replen_provider::capability::CacheReporting;
use crate::replen_provider::protocol::Protocol;
use crate::replen_provider::transport::{HttpRequest, Transport};

use super::metadata::{ModelDeclaration, protocol_headers};
use super::{DiscoveryError, Fact, FactKind, PROBE_VERSION};

/// The largest probe response body read.
const MAX_BODY_BYTES: u64 = 4 * 1024 * 1024;
/// Effort levels tried when the endpoint declares none.
const EFFORT_CANDIDATES: &[&str] = &["off", "low", "medium", "high", "xhigh", "max"];

/// What the probe suite should exercise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeOptions {
    /// Whether to send the repeated-prefix cache probe (costs two tiny calls).
    pub cache: bool,
    /// Whether to send an image probe when metadata does not declare vision.
    pub vision: bool,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            cache: true,
            vision: true,
        }
    }
}

/// The result of probing one model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeReport {
    /// When the probes ran, unix seconds.
    pub observed_at: u64,
    /// Probe suite version.
    pub probe_version: u32,
    /// Whether the basic completion succeeded.
    pub reachable: bool,
    /// Reasoning output or effort support observed.
    pub reasoning: Fact<bool>,
    /// Streaming observed.
    pub streaming: Fact<bool>,
    /// Tool calls accepted/observed.
    pub tools: Fact<bool>,
    /// Parallel tool calls accepted/observed.
    pub parallel_tools: Fact<bool>,
    /// Strict schema accepted.
    pub strict_schema: Fact<bool>,
    /// JSON-object mode accepted.
    pub json_mode: Fact<bool>,
    /// Image input accepted/observed.
    pub vision: Fact<bool>,
    /// Efforts the endpoint accepted or named as allowed.
    pub efforts: Fact<Vec<String>>,
    /// Default effort, when the endpoint states one.
    pub default_effort: Fact<String>,
    /// Cache reporting observed in usage.
    pub cache: Fact<CacheReporting>,
    /// Usage field names observed, for evidence.
    pub usage_fields: Vec<String>,
    /// Human-readable probe trail.
    pub evidence: Vec<String>,
    /// Non-fatal probe errors (network failures on a secondary probe, etc.).
    pub errors: Vec<String>,
}

impl ProbeReport {
    /// An empty report for a model that could not be reached.
    #[must_use]
    pub const fn empty(observed_at: u64) -> Self {
        Self {
            observed_at,
            probe_version: PROBE_VERSION,
            reachable: false,
            reasoning: Fact::unknown(),
            streaming: Fact::unknown(),
            tools: Fact::unknown(),
            parallel_tools: Fact::unknown(),
            strict_schema: Fact::unknown(),
            json_mode: Fact::unknown(),
            vision: Fact::unknown(),
            efforts: Fact::unknown(),
            default_effort: Fact::unknown(),
            cache: Fact::unknown(),
            usage_fields: Vec::new(),
            evidence: Vec::new(),
            errors: Vec::new(),
        }
    }
}

/// Run the bounded probe suite against one model.
///
/// Metadata ceilings and declared efforts are not re-derived here: the caller
/// merges this report into the model profile, leaving declared values in place.
///
/// # Errors
///
/// [`DiscoveryError`] when the basic request cannot be sent or the endpoint
/// refuses authentication. Individual secondary probes record their failures
/// in [`ProbeReport::errors`] rather than failing the whole suite.
pub fn probe_model<T: Transport + ?Sized>(
    transport: &T,
    base_url: &str,
    protocol: Protocol,
    model: &str,
    declared: &ModelDeclaration,
    options: &ProbeOptions,
) -> Result<ProbeReport, DiscoveryError> {
    let now = unix_now();
    let mut report = ProbeReport::empty(now);
    if let Some(default) = &declared.default_effort {
        report.default_effort = Fact::endpoint(default.clone(), "reasoning_default", now);
    }
    let headers = protocol_headers(protocol);
    let url = if protocol == Protocol::Gemini {
        format!(
            "{}/models/{}:generateContent",
            base_url.trim_end_matches('/'),
            crate::replen_provider::discovery::metadata::encode_path_segment(model)
        )
    } else {
        format!("{}{}", base_url.trim_end_matches('/'), protocol.path())
    };

    let basic = completion_body(protocol, model, "Reply with the single word ok.", 4);
    let response = send(transport, &url, &headers, &basic)?;
    if matches!(response.status, 401 | 403) {
        return Err(DiscoveryError::Status {
            status: response.status,
            message: response.error_message(),
        });
    }
    if !is_success(response.status) {
        return Err(DiscoveryError::Status {
            status: response.status,
            message: response.error_message(),
        });
    }
    report.reachable = true;
    report
        .evidence
        .push(format!("basic: HTTP {}", response.status));
    observe_basic(&response, &mut report, now);

    if protocol == Protocol::ChatCompletions {
        probe_streaming(transport, &url, &headers, model, &mut report, now);
        probe_tools(transport, &url, &headers, model, &mut report, now);
        probe_parallel(transport, &url, &headers, model, &mut report, now);
        probe_strict(transport, &url, &headers, model, &mut report, now);
        probe_json(transport, &url, &headers, model, &mut report, now);
        probe_efforts(transport, &url, &headers, model, declared, &mut report, now);
    } else {
        report.errors.push(String::from(
            "only chat-completions has the full probe suite",
        ));
    }
    if options.vision && report.vision.is_unknown() && declared.vision.is_none() {
        probe_vision(transport, &url, &headers, protocol, model, &mut report, now);
    }
    if options.cache && report.cache.is_unknown() && protocol == Protocol::ChatCompletions {
        probe_cache(transport, &url, &headers, model, &mut report, now);
    }
    Ok(report)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// The raw answer to one probe request.
struct RawResponse {
    status: u16,
    text: String,
    json: Option<Value>,
}

impl RawResponse {
    fn error_message(&self) -> String {
        self.json
            .as_ref()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| self.text.chars().take(240).collect())
    }
}

fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

fn send<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    body: &Value,
) -> Result<RawResponse, DiscoveryError> {
    let bytes =
        serde_json::to_vec(body).map_err(|error| DiscoveryError::BadResponse(error.to_string()))?;
    let mut all_headers = headers.to_vec();
    all_headers.push((
        String::from("Content-Type"),
        String::from("application/json"),
    ));
    let response = transport.send(HttpRequest::post(url, all_headers, bytes))?;
    let status = response.status();
    let mut body_bytes = Vec::new();
    response
        .into_body()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut body_bytes)
        .map_err(|error| DiscoveryError::Transport(error.to_string()))?;
    let text = String::from_utf8_lossy(&body_bytes).into_owned();
    let json = serde_json::from_str(&text).ok();
    Ok(RawResponse { status, text, json })
}
fn completion_body(protocol: Protocol, model: &str, prompt: &str, max_tokens: u32) -> Value {
    match protocol {
        Protocol::ChatCompletions | Protocol::Messages => json!({
            "model": model,
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": max_tokens,
        }),
        Protocol::Responses => json!({
            "model": model,
            "input": prompt,
            "max_output_tokens": max_tokens,
        }),
        Protocol::Gemini => json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {"maxOutputTokens": max_tokens},
        }),
    }
}

fn observe_basic(response: &RawResponse, report: &mut ProbeReport, now: u64) {
    let Some(json) = &response.json else {
        return;
    };
    let message = json
        .pointer("/choices/0/message")
        .or_else(|| json.get("message"));
    let saw_reasoning_field = message.is_some_and(|message| {
        ["reasoning_content", "reasoning", "thinking"]
            .iter()
            .any(|field| message.get(*field).is_some_and(|value| !value.is_null()))
    });
    let reasoning_tokens = json
        .pointer("/usage/completion_tokens_details/reasoning_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if saw_reasoning_field || reasoning_tokens > 0 {
        let evidence = if saw_reasoning_field {
            "response carried a reasoning field"
        } else {
            "usage reported reasoning tokens"
        };
        report.reasoning = Fact::probe(true, FactKind::Observed, evidence, now);
        report.evidence.push(String::from(evidence));
    }
    let keys = usage_keys(json, "/usage", 0, &mut Vec::new());
    report.usage_fields.clone_from(&keys);
    if let Some(cache) = cache_from_usage(&keys) {
        report.cache = Fact::probe(cache.0, FactKind::Observed, cache.1, now);
    }
}

fn usage_keys(value: &Value, pointer: &str, depth: usize, out: &mut Vec<String>) -> Vec<String> {
    if depth > 2 {
        return out.clone();
    }
    let Some(object) = value.pointer(pointer).and_then(Value::as_object) else {
        return out.clone();
    };
    for (key, child_value) in object {
        out.push(key.clone());
        if child_value.is_object() {
            let child = format!("{pointer}/{key}");
            usage_keys(value, &child, depth + 1, out);
        }
    }
    out.clone()
}

fn cache_from_usage(keys: &[String]) -> Option<(CacheReporting, String)> {
    for key in keys {
        if matches!(
            key.as_str(),
            "cached_tokens"
                | "prompt_cache_hit_tokens"
                | "prompt_cache_miss_tokens"
                | "cache_hit_tokens"
        ) {
            return Some((CacheReporting::Automatic, format!("usage reported `{key}`")));
        }
        if matches!(
            key.as_str(),
            "cache_read_input_tokens" | "cache_creation_input_tokens"
        ) {
            return Some((CacheReporting::Explicit, format!("usage reported `{key}`")));
        }
    }
    None
}

fn response_message_tool_calls(response: &RawResponse) -> usize {
    response
        .json
        .as_ref()
        .and_then(|json| json.pointer("/choices/0/message/tool_calls"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

#[derive(Clone, Copy)]
enum Observed {
    No,
    Yes,
}

impl From<bool> for Observed {
    fn from(value: bool) -> Self {
        if value { Self::Yes } else { Self::No }
    }
}

fn record_acceptance(
    report: &mut ProbeReport,
    field: &str,
    response: &RawResponse,
    observed: Observed,
    now: u64,
) -> Fact<bool> {
    if is_success(response.status) {
        let kind = if matches!(observed, Observed::Yes) {
            FactKind::Observed
        } else {
            FactKind::Accepted
        };
        let evidence = format!("{field}: HTTP {}", response.status);
        report.evidence.push(evidence.clone());
        Fact::probe(true, kind, evidence, now)
    } else if matches!(response.status, 400..=499) {
        let evidence = format!(
            "{}: HTTP {}: {}",
            field,
            response.status,
            response.error_message()
        );
        report.evidence.push(evidence.clone());
        Fact::probe(false, FactKind::Observed, evidence, now)
    } else {
        report.errors.push(format!(
            "{}: HTTP {}: {}",
            field,
            response.status,
            response.error_message()
        ));
        Fact::unknown()
    }
}

fn probe_streaming<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    model: &str,
    report: &mut ProbeReport,
    now: u64,
) {
    let mut body = completion_body(Protocol::ChatCompletions, model, "Write ok.", 4);
    body["stream"] = json!(true);
    match send(transport, url, headers, &body) {
        Ok(response) => {
            let sse = response.text.contains("data:") || response.text.contains("event:");
            report.streaming =
                record_acceptance(report, "stream", &response, Observed::from(sse), now);
            if report.cache.is_unknown() {
                if response.text.contains("cached_tokens")
                    || response.text.contains("prompt_cache_hit_tokens")
                {
                    report.cache = Fact::probe(
                        CacheReporting::Automatic,
                        FactKind::Observed,
                        "streaming usage reported a cache field",
                        now,
                    );
                } else if response.text.contains("cache_read_input_tokens") {
                    report.cache = Fact::probe(
                        CacheReporting::Explicit,
                        FactKind::Observed,
                        "streaming usage reported cache_read_input_tokens",
                        now,
                    );
                }
            }
        }
        Err(error) => report.errors.push(format!("stream: {error}")),
    }
}

#[derive(Clone, Copy)]
enum Strictness {
    Optional,
    Required,
}

fn tool_definition(name: &str, description: &str, strict: Strictness) -> Value {
    let mut function = json!({
        "name": name,
        "description": description,
        "parameters": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    });
    if matches!(strict, Strictness::Required) {
        function["strict"] = json!(true);
    }
    json!({"type": "function", "function": function})
}

fn probe_tools<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    model: &str,
    report: &mut ProbeReport,
    now: u64,
) {
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": "Call replen_probe_ping now."}],
        "max_tokens": 32,
        "tools": [tool_definition("replen_probe_ping", "Ping the harness.", Strictness::Optional)],
        "tool_choice": {"type": "function", "function": {"name": "replen_probe_ping"}}
    });
    match send(transport, url, headers, &body) {
        Ok(response) => {
            let observed = response_message_tool_calls(&response) > 0;
            report.tools =
                record_acceptance(report, "tools", &response, Observed::from(observed), now);
        }
        Err(error) => report.errors.push(format!("tools: {error}")),
    }
}

fn probe_parallel<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    model: &str,
    report: &mut ProbeReport,
    now: u64,
) {
    if report.tools.value == Some(false) {
        report.parallel_tools =
            Fact::probe(false, FactKind::Observed, "tools refused by endpoint", now);
        return;
    }
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": "Call replen_probe_a and replen_probe_b in the same turn."}],
        "max_tokens": 64,
        "parallel_tool_calls": true,
        "tools": [
            tool_definition("replen_probe_a", "First probe tool.", Strictness::Optional),
            tool_definition("replen_probe_b", "Second probe tool.", Strictness::Optional)
        ]
    });
    match send(transport, url, headers, &body) {
        Ok(response) => {
            let observed = response_message_tool_calls(&response) >= 2;
            report.parallel_tools = record_acceptance(
                report,
                "parallel_tool_calls",
                &response,
                Observed::from(observed),
                now,
            );
        }
        Err(error) => report.errors.push(format!("parallel_tool_calls: {error}")),
    }
}

fn probe_strict<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    model: &str,
    report: &mut ProbeReport,
    now: u64,
) {
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": "Call replen_probe_ping now."}],
        "max_tokens": 32,
        "tools": [tool_definition("replen_probe_ping", "Ping the harness.", Strictness::Required)],
        "tool_choice": {"type": "function", "function": {"name": "replen_probe_ping"}}
    });
    match send(transport, url, headers, &body) {
        Ok(response) => {
            report.strict_schema =
                record_acceptance(report, "strict", &response, Observed::No, now);
        }
        Err(error) => report.errors.push(format!("strict: {error}")),
    }
}

fn probe_json<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    model: &str,
    report: &mut ProbeReport,
    now: u64,
) {
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": "Return a JSON object with key ok set to true."}],
        "max_tokens": 24,
        "response_format": {"type": "json_object"}
    });
    match send(transport, url, headers, &body) {
        Ok(response) => {
            let observed = response
                .json
                .as_ref()
                .and_then(|json| json.pointer("/choices/0/message/content"))
                .and_then(Value::as_str)
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .is_some_and(|value| value.is_object());
            report.json_mode = record_acceptance(
                report,
                "json_mode",
                &response,
                Observed::from(observed),
                now,
            );
        }
        Err(error) => report.errors.push(format!("json_mode: {error}")),
    }
}

fn probe_efforts<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    model: &str,
    declared: &ModelDeclaration,
    report: &mut ProbeReport,
    now: u64,
) {
    if let Some(levels) = &declared.efforts
        && levels.is_empty()
    {
        report.efforts = Fact::probe(
            Vec::new(),
            FactKind::Observed,
            "metadata declared no reasoning efforts",
            now,
        );
        if report.reasoning.is_unknown() {
            report.reasoning = Fact::probe(
                false,
                FactKind::Observed,
                "metadata declared no reasoning efforts",
                now,
            );
        }
        return;
    }
    let candidates: Vec<String> = declared.efforts.clone().unwrap_or_else(|| {
        EFFORT_CANDIDATES
            .iter()
            .map(|level| (*level).to_owned())
            .collect()
    });
    let mut accepted = Vec::new();
    let mut stated_allowed: Option<Vec<String>> = None;
    let mut reasoning_refused = false;
    let mut last_evidence = String::new();
    for level in &candidates {
        let mut body = completion_body(Protocol::ChatCompletions, model, "Reply ok.", 4);
        body["reasoning_effort"] = json!(level);
        match send(transport, url, headers, &body) {
            Ok(response) if is_success(response.status) => {
                accepted.push(level.clone());
                report
                    .evidence
                    .push(format!("effort {level}: HTTP {}", response.status));
            }
            Ok(response) if matches!(response.status, 400..=499) => {
                let message = response.error_message();
                let lower = message.to_lowercase();
                if lower.contains("reasoning") || lower.contains("effort") {
                    reasoning_refused = true;
                }
                if stated_allowed.is_none()
                    && let Some(levels) = parse_allowed_efforts(&message)
                {
                    stated_allowed = Some(levels);
                }
                last_evidence = format!("effort {level}: HTTP {}: {}", response.status, message);
                report.evidence.push(last_evidence.clone());
            }
            Ok(response) => report.errors.push(format!(
                "effort {level}: HTTP {}: {}",
                response.status,
                response.error_message()
            )),
            Err(error) => report.errors.push(format!("effort {level}: {error}")),
        }
    }
    if !accepted.is_empty() {
        report.efforts = Fact::probe(
            accepted.clone(),
            FactKind::Observed,
            format!("probed effort levels accepted: {}", accepted.join(", ")),
            now,
        );
    } else if let Some(levels) = stated_allowed {
        report.efforts = Fact::probe(
            levels,
            FactKind::Observed,
            format!("endpoint named allowed efforts: {last_evidence}"),
            now,
        );
    } else if reasoning_refused {
        report.efforts = Fact::probe(
            Vec::new(),
            FactKind::Observed,
            format!("endpoint refused reasoning effort: {last_evidence}"),
            now,
        );
    }
    if let Some(levels) = &report.efforts.value
        && report.reasoning.is_unknown()
    {
        report.reasoning = Fact::probe(
            !levels.is_empty(),
            FactKind::Observed,
            if levels.is_empty() {
                "no reasoning effort accepted"
            } else {
                "reasoning effort levels accepted"
            },
            now,
        );
    }
}

fn parse_allowed_efforts(message: &str) -> Option<Vec<String>> {
    let lower = message.to_lowercase();
    let tail = lower.rsplit("use ").next()?;
    if tail == lower {
        return None;
    }
    let known = [
        "none", "off", "minimal", "low", "medium", "high", "xhigh", "max",
    ];
    let mut levels: Vec<String> = tail
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-')
        .filter(|token| known.contains(token))
        .map(str::to_owned)
        .collect();
    levels.dedup();
    if levels.is_empty() {
        None
    } else {
        Some(levels)
    }
}

const TINY_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=";

fn probe_vision<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    protocol: Protocol,
    model: &str,
    report: &mut ProbeReport,
    now: u64,
) {
    let content = match protocol {
        Protocol::ChatCompletions | Protocol::Responses => json!([
            {"type": "text", "text": "What is this image? Reply in one word."},
            {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{TINY_PNG}")}}
        ]),
        Protocol::Messages => json!([
            {"type": "text", "text": "What is this image? Reply in one word."},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": TINY_PNG}}
        ]),
        Protocol::Gemini => json!([
            {"text": "What is this image? Reply in one word."},
            {"inlineData": {"mimeType": "image/png", "data": TINY_PNG}}
        ]),
    };
    let body = match protocol {
        Protocol::Responses => json!({
            "model": model,
            "input": [{"role": "user", "content": content}],
            "max_output_tokens": 8
        }),
        Protocol::ChatCompletions | Protocol::Messages => json!({
            "model": model,
            "messages": [{"role": "user", "content": content}],
            "max_tokens": 8
        }),
        Protocol::Gemini => json!({
            "contents": [{"role": "user", "parts": content}],
            "generationConfig": {"maxOutputTokens": 8}
        }),
    };
    match send(transport, url, headers, &body) {
        Ok(response) => {
            report.vision = record_acceptance(report, "image_input", &response, Observed::Yes, now);
        }
        Err(error) => report.errors.push(format!("image_input: {error}")),
    }
}

fn probe_cache<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    headers: &[(String, String)],
    model: &str,
    report: &mut ProbeReport,
    now: u64,
) {
    let prefix = "replen cache probe text. ".repeat(240);
    let prompt = format!("{prefix}\nReply with ok.");
    let body = completion_body(Protocol::ChatCompletions, model, &prompt, 2);
    match send(transport, url, headers, &body) {
        Ok(_first) => {
            // Cache writes can be asynchronous: check a second and, when the
            // endpoint reported no cache fields, a third identical request.
            for _ in 0..2 {
                match send(transport, url, headers, &body) {
                    Ok(response) => {
                        let Some(json) = &response.json else {
                            return;
                        };
                        let keys = usage_keys(json, "/usage", 0, &mut Vec::new());
                        if let Some(cache) = cache_from_usage(&keys) {
                            report.cache = Fact::probe(cache.0, FactKind::Observed, cache.1, now);
                            return;
                        }
                        // Absence of a cache field is not proof of no cache:
                        // an asynchronous cache may not have populated yet.
                        // Leave the fact unknown rather than claim "no".
                    }
                    Err(error) => {
                        report.errors.push(format!("cache: {error}"));
                        return;
                    }
                }
            }
        }
        Err(error) => report.errors.push(format!("cache: {error}")),
    }
}
