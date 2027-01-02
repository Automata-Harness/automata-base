// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bounded policy interceptors for named non-security extension points.
//!
//! Observation hooks remain separate from transform/veto interceptors. Only
//! the closed catalog in [`INTERCEPTION_POINTS`] may be intercepted; every
//! security-critical path is listed in [`PROTECTED_INTERCEPTION_POINTS`] and
//! is refused before any plugin process is contacted.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::replen_plugins::PluginError;

/// Closed catalog of named non-security points a plugin may intercept.
pub const INTERCEPTION_POINTS: [&str; 4] = [
    "session_naming",
    "prompt_augmentation",
    "presentation_policy",
    "plugin_command_routing",
];

/// Closed deny list of security-critical points that can never be intercepted.
pub const PROTECTED_INTERCEPTION_POINTS: [&str; 8] = [
    "permissions.decide",
    "permissions.answer",
    "trust.evaluate",
    "auth.verify",
    "audit.enforce",
    "sandbox.exec",
    "policy.answer",
    "secret.access",
];

/// Maximum serialized bytes for one interceptor input or modified output.
pub const MAX_INTERCEPTOR_BYTES: usize = 32_768;
/// Maximum bytes for an interceptor denial reason.
pub const MAX_INTERCEPTOR_REASON: usize = 512;
/// Maximum absolute priority accepted for deterministic ordering.
pub const MAX_INTERCEPTOR_PRIORITY: i32 = 1_000;

/// Failure behavior declared for one interception point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailurePolicy {
    /// Timeout, crash or malformed response refuses the host action.
    FailClosed,
    /// Timeout, crash or malformed response skips that interceptor.
    FailOpen,
}

impl FailurePolicy {
    /// Stable wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FailClosed => "fail_closed",
            Self::FailOpen => "fail_open",
        }
    }
}

/// One interceptor declaration returned by `plugin.register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptorDeclaration {
    /// Stable interceptor id unique inside one plugin.
    pub id: String,
    /// Point from the closed non-security catalog.
    pub point: String,
    /// Lower priority runs later; ties break by plugin name then id.
    #[serde(default)]
    pub priority: i32,
}

/// One validated interceptor response from a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum InterceptorResponse {
    /// Continue without changing the current value.
    Allow,
    /// Replace only the declared mutable fields for the point.
    Modify {
        /// Object containing a non-empty subset of mutable fields.
        output: Value,
    },
    /// Refuse the host action with a bounded reason.
    Deny {
        /// Human-readable denial reason.
        reason: String,
    },
}

/// One interceptor decision trace record returned from a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterceptorTrace {
    /// Plugin that supplied the interceptor.
    pub plugin: String,
    /// Declared interceptor id.
    pub interceptor: String,
    /// Interception point name.
    pub point: String,
    /// Decision spelling: `allow`, `modify`, `deny` or `failed:*` / `failed_open:*`.
    pub decision: String,
    /// Measured host call latency in microseconds.
    pub latency_us: u64,
}

/// Result of one deterministic interceptor chain run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterceptorRun {
    /// Point that was evaluated.
    pub point: String,
    /// Final value after all applied modifications.
    pub output: Value,
    /// Ordered decision traces.
    pub traces: Vec<InterceptorTrace>,
}

/// Aggregate interceptor decision and latency metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct InterceptorMetrics {
    /// Total interceptor calls attempted.
    pub total: u64,
    /// Allow decisions.
    pub allowed: u64,
    /// Modify decisions applied.
    pub modified: u64,
    /// Explicit deny decisions.
    pub denied: u64,
    /// Failed interceptor calls including timeouts and malformed output.
    pub failed: u64,
    /// Timeout failures.
    pub timeouts: u64,
    /// Failures skipped under fail-open policy.
    pub fail_open: u64,
    /// Median recorded interceptor latency in microseconds.
    pub p50_us: u64,
    /// 95th percentile recorded interceptor latency in microseconds.
    pub p95_us: u64,
}

/// Check whether a point is on the protected security deny list.
#[must_use]
pub fn is_protected_interception_point(point: &str) -> bool {
    PROTECTED_INTERCEPTION_POINTS.contains(&point)
}

/// Failure policy for one valid interception point.
#[must_use]
pub fn failure_policy(point: &str) -> FailurePolicy {
    match point {
        "prompt_augmentation" | "plugin_command_routing" => FailurePolicy::FailClosed,
        _ => FailurePolicy::FailOpen,
    }
}

/// Validate that a point is interceptable and not on the protected deny list.
///
/// # Errors
///
/// Returns [`PluginError::CapabilityDenied`] for protected points and
/// [`PluginError::Protocol`] for unknown point names.
pub fn validate_interception_point(point: &str) -> Result<(), PluginError> {
    if is_protected_interception_point(point) {
        return Err(PluginError::CapabilityDenied(format!(
            "protected interception point `{point}` cannot be intercepted"
        )));
    }
    if !INTERCEPTION_POINTS.contains(&point) {
        return Err(PluginError::Protocol(format!(
            "unknown interception point `{point}`"
        )));
    }
    Ok(())
}

/// Mutable fields allowed in a modify response for one point.
#[must_use]
pub fn mutable_fields(point: &str) -> &'static [&'static str] {
    match point {
        "session_naming" => &["template"],
        "prompt_augmentation" => &["prompt"],
        "presentation_policy" => &["style", "theme"],
        "plugin_command_routing" => &["id"],
        _ => &[],
    }
}

/// Validate one interceptor declaration against the closed catalog.
///
/// # Errors
///
/// Returns capability/protocol errors for invalid ids, priorities, protected
/// points or unknown points.
pub fn validate_interceptor_declaration(
    declaration: &InterceptorDeclaration,
) -> Result<(), PluginError> {
    if declaration.id.is_empty()
        || declaration.id.len() > 64
        || !declaration.id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
    {
        return Err(PluginError::Protocol(String::from(
            "interceptor id must be 1..=64 lowercase identifier bytes",
        )));
    }
    validate_interception_point(&declaration.point)?;
    if declaration.priority.unsigned_abs() > MAX_INTERCEPTOR_PRIORITY.unsigned_abs() {
        return Err(PluginError::Protocol(format!(
            "interceptor priority must be in -{MAX_INTERCEPTOR_PRIORITY}..={MAX_INTERCEPTOR_PRIORITY}"
        )));
    }
    Ok(())
}

fn safe_identifier(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

fn bounded_text(value: &Value, max: usize) -> Result<String, PluginError> {
    let Some(text) = value.as_str() else {
        return Err(PluginError::Protocol(String::from(
            "interceptor field must be a string",
        )));
    };
    if text.len() > max || text.contains('\0') {
        return Err(PluginError::Protocol(format!(
            "interceptor string exceeds {max} bytes or contains NUL"
        )));
    }
    Ok(text.to_owned())
}

fn require_object<'a>(
    value: &'a Value,
    label: &str,
) -> Result<&'a serde_json::Map<String, Value>, PluginError> {
    value
        .as_object()
        .ok_or_else(|| PluginError::Protocol(format!("interceptor {label} must be an object")))
}

/// Validate the input shape for one interception point.
///
/// # Errors
///
/// Refuses unknown points, non-object inputs, unknown fields and oversized or
/// malformed values.
pub fn validate_interceptor_input(point: &str, input: &Value) -> Result<(), PluginError> {
    validate_interception_point(point)?;
    let encoded_len = serde_json::to_vec(input)
        .map_err(|error| PluginError::Protocol(error.to_string()))?
        .len();
    if encoded_len > MAX_INTERCEPTOR_BYTES {
        return Err(PluginError::Protocol(format!(
            "interceptor input is {encoded_len} bytes; limit is {MAX_INTERCEPTOR_BYTES}"
        )));
    }
    let object = require_object(input, "input")?;
    match point {
        "session_naming" => {
            for (key, max) in [("workspace", 4_096), ("topic", 4_096), ("template", 512)] {
                bounded_text(
                    object.get(key).ok_or_else(|| {
                        PluginError::Protocol(format!("session_naming input lacks `{key}`"))
                    })?,
                    max,
                )?;
            }
            require_only_keys(object, &["workspace", "topic", "template"], point)?;
            if bounded_text(&object["template"], 512)?.trim().is_empty() {
                return Err(PluginError::Protocol(String::from(
                    "session_naming template must not be empty",
                )));
            }
        }
        "prompt_augmentation" => {
            for (key, max) in [
                ("session", 128),
                ("prompt", MAX_INTERCEPTOR_BYTES),
                ("mode", 64),
                ("surface", 16),
            ] {
                bounded_text(
                    object.get(key).ok_or_else(|| {
                        PluginError::Protocol(format!("prompt_augmentation input lacks `{key}`"))
                    })?,
                    max,
                )?;
            }
            require_only_keys(object, &["session", "prompt", "mode", "surface"], point)?;
        }
        "presentation_policy" => {
            for key in ["style", "theme", "surface"] {
                let value = bounded_text(
                    object.get(key).ok_or_else(|| {
                        PluginError::Protocol(format!("presentation_policy input lacks `{key}`"))
                    })?,
                    64,
                )?;
                if key == "surface" {
                    if !matches!(value.as_str(), "tui" | "web" | "gui") {
                        return Err(PluginError::Protocol(String::from(
                            "presentation_policy surface must be tui, web or gui",
                        )));
                    }
                } else if !value.is_empty() && !safe_identifier(&value, 64) {
                    return Err(PluginError::Protocol(format!(
                        "presentation_policy {key} is not a safe identifier"
                    )));
                }
            }
            require_only_keys(object, &["style", "theme", "surface"], point)?;
        }
        "plugin_command_routing" => {
            let id = bounded_text(
                object.get("id").ok_or_else(|| {
                    PluginError::Protocol(String::from("plugin_command_routing input lacks `id`"))
                })?,
                64,
            )?;
            if !safe_identifier(&id, 64) {
                return Err(PluginError::Protocol(String::from(
                    "plugin_command_routing id is not a safe identifier",
                )));
            }
            bounded_text(
                object.get("surface").ok_or_else(|| {
                    PluginError::Protocol(String::from(
                        "plugin_command_routing input lacks `surface`",
                    ))
                })?,
                16,
            )?;
            if object.get("context").is_none() {
                return Err(PluginError::Protocol(String::from(
                    "plugin_command_routing input lacks `context`",
                )));
            }
            require_only_keys(object, &["id", "surface", "context"], point)?;
        }
        _ => {}
    }
    Ok(())
}

fn require_only_keys(
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
    point: &str,
) -> Result<(), PluginError> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(PluginError::Protocol(format!(
                "interceptor input for `{point}` has unknown field `{key}`"
            )));
        }
    }
    Ok(())
}

/// Validate a modify output against the point's mutable-field contract.
///
/// # Errors
///
/// Refuses unknown fields, empty objects, wrong value types, unsafe identifiers
/// and oversized output.
pub fn validate_interceptor_output(point: &str, output: &Value) -> Result<(), PluginError> {
    validate_interception_point(point)?;
    let encoded_len = serde_json::to_vec(output)
        .map_err(|error| PluginError::Protocol(error.to_string()))?
        .len();
    if encoded_len > MAX_INTERCEPTOR_BYTES {
        return Err(PluginError::Protocol(format!(
            "interceptor output is {encoded_len} bytes; limit is {MAX_INTERCEPTOR_BYTES}"
        )));
    }
    let object = require_object(output, "output")?;
    if object.is_empty() {
        return Err(PluginError::Protocol(format!(
            "interceptor output for `{point}` must change at least one field"
        )));
    }
    let allowed = mutable_fields(point);
    for (key, value) in object {
        if !allowed.contains(&key.as_str()) {
            return Err(PluginError::Protocol(format!(
                "interceptor output for `{point}` cannot change field `{key}`"
            )));
        }
        match (point, key.as_str()) {
            ("session_naming", "template") => {
                let template = bounded_text(value, 512)?;
                if template.trim().is_empty() {
                    return Err(PluginError::Protocol(String::from(
                        "session_naming template must not be empty",
                    )));
                }
            }
            ("prompt_augmentation", "prompt") => {
                bounded_text(value, MAX_INTERCEPTOR_BYTES)?;
            }
            ("presentation_policy", "style" | "theme") => {
                let name = bounded_text(value, 64)?;
                if !safe_identifier(&name, 64) {
                    return Err(PluginError::Protocol(format!(
                        "presentation_policy {key} is not a safe identifier"
                    )));
                }
            }
            ("plugin_command_routing", "id") => {
                let id = bounded_text(value, 64)?;
                if !safe_identifier(&id, 64) {
                    return Err(PluginError::Protocol(String::from(
                        "plugin_command_routing id is not a safe identifier",
                    )));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Merge one validated modify output into the current point value.
///
/// # Errors
///
/// Propagates validation failures and refuses a non-object current value.
pub fn apply_interceptor_output(
    point: &str,
    current: &mut Value,
    output: &Value,
) -> Result<Vec<String>, PluginError> {
    validate_interceptor_output(point, output)?;
    let Some(current_object) = current.as_object_mut() else {
        return Err(PluginError::Protocol(String::from(
            "interceptor current value must be an object",
        )));
    };
    let Some(output_object) = output.as_object() else {
        return Err(PluginError::Protocol(String::from(
            "interceptor output must be an object",
        )));
    };
    let mut changed = Vec::new();
    for (key, value) in output_object {
        current_object.insert(key.clone(), value.clone());
        changed.push(key.clone());
    }
    changed.sort();
    Ok(changed)
}

/// Validate one plugin interceptor response and its payload bounds.
///
/// # Errors
///
/// Refuses invalid modify output or oversized/empty denial reasons.
pub fn validate_interceptor_response(
    point: &str,
    response: &InterceptorResponse,
) -> Result<(), PluginError> {
    match response {
        InterceptorResponse::Allow => Ok(()),
        InterceptorResponse::Modify { output } => validate_interceptor_output(point, output),
        InterceptorResponse::Deny { reason } => {
            if reason.contains('\0') || reason.len() > MAX_INTERCEPTOR_REASON {
                return Err(PluginError::Protocol(format!(
                    "interceptor deny reason exceeds {MAX_INTERCEPTOR_REASON} bytes or contains NUL"
                )));
            }
            Ok(())
        }
    }
}

/// Parse one interceptor response value from a plugin.
///
/// # Errors
///
/// Refuses malformed responses and invalid outputs/reasons.
pub fn parse_interceptor_response(
    point: &str,
    value: Value,
) -> Result<InterceptorResponse, PluginError> {
    let response: InterceptorResponse = serde_json::from_value(value)
        .map_err(|error| PluginError::Protocol(format!("invalid interceptor response: {error}")))?;
    validate_interceptor_response(point, &response)?;
    Ok(response)
}

const MAX_LATENCY_SAMPLES: usize = 256;

/// Thread-safe interceptor counters and bounded latency samples.
#[derive(Debug, Default)]
pub struct InterceptorStats {
    total: AtomicU64,
    allowed: AtomicU64,
    modified: AtomicU64,
    denied: AtomicU64,
    failed: AtomicU64,
    timeouts: AtomicU64,
    fail_open: AtomicU64,
    latencies: Mutex<VecDeque<u64>>,
}

impl InterceptorStats {
    /// Record one interceptor decision and its measured latency.
    pub fn record(&self, decision: &str, latency_us: u64) {
        self.total.fetch_add(1, Ordering::Relaxed);
        match decision {
            "allow" => {
                self.allowed.fetch_add(1, Ordering::Relaxed);
            }
            "modify" => {
                self.modified.fetch_add(1, Ordering::Relaxed);
            }
            "deny" => {
                self.denied.fetch_add(1, Ordering::Relaxed);
            }
            _ => {
                self.failed.fetch_add(1, Ordering::Relaxed);
                if decision.contains("timeout") {
                    self.timeouts.fetch_add(1, Ordering::Relaxed);
                }
                if decision.starts_with("failed_open") {
                    self.fail_open.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if let Ok(mut latencies) = self.latencies.lock() {
            if latencies.len() >= MAX_LATENCY_SAMPLES {
                latencies.pop_front();
            }
            latencies.push_back(latency_us);
        }
    }

    /// Snapshot counters and compute p50/p95 latency in microseconds.
    #[must_use]
    pub fn snapshot(&self) -> InterceptorMetrics {
        let mut samples: Vec<u64> = self.latencies.lock().map_or_else(
            |_| Vec::new(),
            |latencies| latencies.iter().copied().collect(),
        );
        samples.sort_unstable();
        InterceptorMetrics {
            total: self.total.load(Ordering::Relaxed),
            allowed: self.allowed.load(Ordering::Relaxed),
            modified: self.modified.load(Ordering::Relaxed),
            denied: self.denied.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            timeouts: self.timeouts.load(Ordering::Relaxed),
            fail_open: self.fail_open.load(Ordering::Relaxed),
            p50_us: percentile(&samples, 500),
            p95_us: percentile(&samples, 950),
        }
    }
}

fn percentile(sorted: &[u64], per_mille: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let index = (sorted.len() * per_mille)
        .div_ceil(1_000)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted.get(index).copied().unwrap_or(0)
}

/// Build a trace record with bounded action text.
#[must_use]
pub fn trace_record(
    plugin: &str,
    interceptor: &str,
    point: &str,
    decision: &str,
    latency_us: u64,
) -> InterceptorTrace {
    InterceptorTrace {
        plugin: plugin.to_owned(),
        interceptor: interceptor.to_owned(),
        point: point.to_owned(),
        decision: decision.to_owned(),
        latency_us,
    }
}

/// Build the JSON payload accepted by plugin `interceptor.invoke`.
#[must_use]
pub fn invoke_params(id: &str, point: &str, input: &Value) -> Value {
    json!({"id": id, "point": point, "input": input})
}
