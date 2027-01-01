//! The JSON-RPC 2.0 messages MCP carries, and the one parser for them.
//!
//! MCP is JSON-RPC 2.0 with a `initialize` handshake and a handful of methods
//! named `tools/*` and `notifications/*`. This module owns the *frame's*
//! contents - the id, the method, the result-or-error - and nothing about any
//! method's payload. The payload of `tools/list` is rendered by the adapter that
//! owns the schema table (`replen-knowledge`, `replen-lsp`), and the payload of
//! `tools/call` is the server's business: this crate carries it.
//!
//! # Three shapes, and a server request is refused
//!
//! A message is a request (a method and an id), a notification (a method and no
//! id) or a response (an id and a result or an error). A **server-sent request**
//! is a fourth shape MCP allows - `sampling/createMessage`, `roots/list`,
//! `elicitation/create` - and this client declares no capability for any of them
//! in `initialize`, so a conforming server never sends one. One that does is
//! refused as [`crate::replen_mcp::McpError::Protocol`] rather than answered, because
//! answering would mean this crate held an opinion about a method it does not
//! implement.
//!
//! # The protocol version
//!
//! [`PROTOCOL_VERSION`] is the one version this client speaks, and it is what
//! `initialize` asks for. MCP lets a server answer with a different version it
//! supports; a client that then continued would be guessing about framing it was
//! not written for, so the client refuses and names both versions. That refusal
//! is `protocol.invalid_request` and it happens once, at handshake time, instead
//! of at the first message the version changed the meaning of.

use core::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The one MCP protocol version this client speaks.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// A JSON-RPC id: a number this client chose, or a string a server chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    /// The id this client assigns, in order from one.
    Number(u64),
    /// An id a server assigned to a notification it named.
    Text(String),
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => write!(f, "{number}"),
            Self::Text(text) => write!(f, "{text}"),
        }
    }
}

/// A JSON-RPC error object, as the server sent it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    /// The code the server chose. JSON-RPC reserves the range -32768 to -32000.
    pub code: i64,
    /// The server's message. This crate does not rewrite it.
    pub message: String,
    /// Whatever the server attached. Opaque: MCP defines no shape for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

// Hand-written rather than derived: `serde_json::Value` is `PartialEq` and not
// `Eq`, so a derived `Eq` would not compile, and `derive_partial_eq_without_eq`
// cannot see that through the field.
impl PartialEq for RpcError {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code && self.message == other.message && self.data == other.data
    }
}

/// What a response carries.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The method succeeded.
    Ok(Value),
    /// The method failed, in the server's words.
    Err(RpcError),
}

/// One JSON-RPC message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// A method call this client makes.
    Request {
        /// The id this client chose.
        id: Id,
        /// The method.
        method: String,
        /// The params, or `null`.
        params: Value,
    },
    /// A method call with no reply.
    Notification {
        /// The method.
        method: String,
        /// The params, or `null`.
        params: Value,
    },
    /// An answer to a request.
    Response {
        /// The id of the request being answered.
        id: Id,
        /// The result or the error.
        outcome: Outcome,
    },
}

impl Message {
    /// A request with a fresh id.
    #[must_use]
    pub fn request(id: Id, method: impl Into<String>, params: Value) -> Self {
        Self::Request {
            id,
            method: method.into(),
            params,
        }
    }

    /// A notification: the same shape without an id.
    #[must_use]
    pub fn notification(method: impl Into<String>, params: Value) -> Self {
        Self::Notification {
            method: method.into(),
            params,
        }
    }

    /// The method, for a request or a notification.
    #[must_use]
    pub fn method(&self) -> Option<&str> {
        match self {
            Self::Request { method, .. } | Self::Notification { method, .. } => Some(method),
            Self::Response { .. } => None,
        }
    }

    /// The id, for a request or a response.
    #[must_use]
    pub const fn id(&self) -> Option<&Id> {
        match self {
            Self::Request { id, .. } | Self::Response { id, .. } => Some(id),
            Self::Notification { .. } => None,
        }
    }

    /// The wire form: one JSON object, `jsonrpc` first.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Request { id, method, params } => {
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            }
            Self::Notification { method, params } => {
                json!({"jsonrpc": "2.0", "method": method, "params": params})
            }
            Self::Response { id, outcome } => match outcome {
                Outcome::Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Outcome::Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
            },
        }
    }

    /// Parse one message out of one frame.
    ///
    /// # Errors
    ///
    /// Returns [`ParseError::Json`] when the text is not JSON, and
    /// [`ParseError::Malformed`] when the JSON is not a message: a missing or
    /// wrong `jsonrpc` member, a response with neither `result` nor `error`, or
    /// an id that is neither a number nor a string.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let value: Value = serde_json::from_str(text).map_err(ParseError::Json)?;
        let object = value
            .as_object()
            .ok_or(ParseError::Malformed("the frame is not a JSON object"))?;
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(ParseError::Malformed(
                "the frame does not carry `jsonrpc: \"2.0\"`",
            ));
        }
        let id = object.get("id").map(Id::parse).transpose()?;
        if let Some(method) = object.get("method") {
            let method = method
                .as_str()
                .ok_or(ParseError::Malformed("`method` is not a string"))?
                .to_owned();
            let params = object.get("params").cloned().unwrap_or(Value::Null);
            return match id {
                Some(id) => Ok(Self::Request { id, method, params }),
                None => Ok(Self::Notification { method, params }),
            };
        }
        let id = id.ok_or(ParseError::Malformed(
            "the frame is neither a request nor a response: it has no id and no method",
        ))?;
        match (object.get("result"), object.get("error")) {
            (Some(result), _) => Ok(Self::Response {
                id,
                outcome: Outcome::Ok(result.clone()),
            }),
            (None, Some(error)) => Ok(Self::Response {
                id,
                outcome: Outcome::Err(parse_error(error)?),
            }),
            (None, None) => Err(ParseError::Malformed(
                "the response carries neither `result` nor `error`",
            )),
        }
    }
}

impl Id {
    fn parse(value: &Value) -> Result<Self, ParseError> {
        match value {
            Value::Number(number) => number
                .as_u64()
                .map(Id::Number)
                .ok_or(ParseError::Malformed("the id is not an unsigned integer")),
            Value::String(text) => Ok(Self::Text(text.clone())),
            _ => Err(ParseError::Malformed(
                "the id is neither a number nor a string",
            )),
        }
    }
}

fn parse_error(value: &Value) -> Result<RpcError, ParseError> {
    let object: &Map<String, Value> = value
        .as_object()
        .ok_or(ParseError::Malformed("`error` is not an object"))?;
    let code = object
        .get("code")
        .and_then(Value::as_i64)
        .ok_or(ParseError::Malformed("`error.code` is not an integer"))?;
    let message = object
        .get("message")
        .and_then(Value::as_str)
        .ok_or(ParseError::Malformed("`error.message` is not a string"))?;
    Ok(RpcError {
        code,
        message: message.to_owned(),
        data: object.get("data").cloned(),
    })
}

/// Why a frame is not a message.
#[derive(Debug)]
pub enum ParseError {
    /// The text is not JSON.
    Json(serde_json::Error),
    /// The JSON is not a JSON-RPC message.
    Malformed(&'static str),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(f, "not JSON: {error}"),
            Self::Malformed(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for ParseError {}
