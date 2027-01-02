// SPDX-License-Identifier: MIT OR Apache-2.0
//! Fake HTTP exchanges and secret brokers for the MCP transport tests.

use std::sync::{Arc, Mutex};

use replen_base::replen_errors::ErrorCode;
use replen_base::replen_mcp::{
    Exchange, ExchangeError, ExchangeRequest, ExchangeResponse, Secret, SecretBroker, SecretRefusal,
};
use serde_json::{Value, json};

/// A broker that holds one value, for a test that needs a resolved credential.
pub struct StaticBroker {
    value: String,
}

impl StaticBroker {
    /// A broker holding `value` under every key.
    pub fn holding(value: &str) -> Box<dyn SecretBroker> {
        Box::new(Self {
            value: value.to_owned(),
        })
    }
}

impl SecretBroker for StaticBroker {
    fn resolve(&self, _key: &str) -> Result<Secret, SecretRefusal> {
        Ok(Secret::new(self.value.clone()))
    }
}

/// One recorded HTTP request.
pub type Seen = Arc<Mutex<Vec<ExchangeRequest>>>;

/// An exchange that answers from a closure and records what it was asked.
pub struct FakeExchange<F> {
    respond: F,
    seen: Seen,
}

impl<F> FakeExchange<F>
where
    F: FnMut(&ExchangeRequest) -> Result<ExchangeResponse, ExchangeError> + Send + 'static,
{
    /// An exchange, and the log it writes.
    pub fn pair(respond: F) -> (Box<dyn Exchange>, Seen) {
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        (
            Box::new(Self {
                respond,
                seen: Arc::clone(&seen),
            }),
            seen,
        )
    }
}

impl<F> Exchange for FakeExchange<F>
where
    F: FnMut(&ExchangeRequest) -> Result<ExchangeResponse, ExchangeError> + Send,
{
    fn post(&mut self, request: &ExchangeRequest) -> Result<ExchangeResponse, ExchangeError> {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(request.clone());
        }
        (self.respond)(request)
    }
}

/// A JSON reply carrying `result` for the id in the request body.
///
/// A notification has no id, and a notification's answer is `202` with no body:
/// replying to one with a response would put a message in the queue that no
/// request asked for.
///
/// # Errors
///
/// Returns an exchange refusal when the body is not the JSON-RPC request this
/// test wrote.
pub fn reply_with(
    request: &ExchangeRequest,
    result: &Value,
) -> Result<ExchangeResponse, ExchangeError> {
    let message: Value = serde_json::from_str(request.body())
        .map_err(|error| ExchangeError::new(ErrorCode::InternalUnexpected, error.to_string()))?;
    let Some(id) = message.get("id").cloned() else {
        return Ok(ExchangeResponse::new(202, Vec::new(), String::new()));
    };
    Ok(ExchangeResponse::new(
        200,
        vec![("content-type".to_owned(), "application/json".to_owned())],
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
    ))
}

/// The method a recorded request carried.
///
/// # Errors
///
/// Returns an exchange refusal when the body is not JSON.
pub fn method_of(request: &ExchangeRequest) -> Result<String, ExchangeError> {
    let message: Value = serde_json::from_str(request.body())
        .map_err(|error| ExchangeError::new(ErrorCode::InternalUnexpected, error.to_string()))?;
    Ok(message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

/// The requests an exchange was given, cloned out of the log.
///
/// # Errors
///
/// Returns a reason when the log's mutex is poisoned.
pub fn seen(seen: &Seen) -> Result<Vec<ExchangeRequest>, Box<dyn std::error::Error>> {
    let guard = seen
        .lock()
        .map_err(|error| format!("the request log is poisoned: {error}"))?;
    Ok(guard.clone())
}
