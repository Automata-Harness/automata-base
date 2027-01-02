//! The JSON-RPC 2.0 envelope.
//!
//! Three shapes, and the shape is decided by which members are present:
//!
//! - a **request** has `id` and `method`, and gets exactly one response;
//! - a **notification** has `method` and no `id`, and gets no response;
//! - a **response** has `id` and exactly one of `result` or `error`.
//!
//! Parsing is strict on purpose. The envelope accepts six member names and no
//! others, `jsonrpc` must be the string `"2.0"`, and `params` must be an object
//! or absent: positional parameters are refused because a protocol with named
//! parameters can grow a field and a protocol with positional ones cannot.
//!
//! Strictness is what makes an unknown member a typed refusal instead of a
//! silent default. A client that spells `prompt` where the protocol says `text`
//! is told so; it is not told that it forgot `text`.

use core::fmt;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::replen_proto::error::{ErrorObject, Refusal};
use crate::replen_proto::frame::FrameError;
use crate::replen_proto::method::Method;

/// The only JSON-RPC version this protocol speaks.
pub const JSONRPC: &str = "2.0";

/// The member names a message envelope may carry.
const ENVELOPE_FIELDS: &[&str] = &["jsonrpc", "id", "method", "params", "result", "error"];

/// A request identifier: a number or a string, echoed back untouched.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum RequestId {
    /// A number, the common case.
    Number(u64),
    /// A string, for a client whose ids are not numbers.
    Text(String),
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => write!(f, "{number}"),
            Self::Text(text) => f.write_str(text),
        }
    }
}

impl Serialize for RequestId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Number(number) => serializer.serialize_u64(*number),
            Self::Text(text) => serializer.serialize_str(text),
        }
    }
}

impl RequestId {
    /// Read an identifier out of a JSON value.
    fn from_value(value: &Value) -> Result<Self, Refusal> {
        match value {
            Value::Number(number) => number
                .as_u64()
                .map(RequestId::Number)
                .ok_or_else(|| Refusal::invalid_request("`id` is not a non-negative integer")),
            Value::String(text) => Ok(Self::Text(text.clone())),
            _ => Err(Refusal::invalid_request(
                "`id` is neither a number nor a string",
            )),
        }
    }
}

/// A client request: an identifier, a method name and its parameters.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Request {
    /// Echoed back on the response.
    pub id: RequestId,
    /// The method name, exactly as it appears in the protocol.
    pub method: String,
    /// The parameters object, absent when the method takes none.
    pub params: Option<Value>,
}

/// A server notification: an event pushed to a subscriber.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Notification {
    /// The notification name. [`crate::replen_proto::event::EVENT_METHOD`] is the only one
    /// this protocol defines.
    pub method: String,
    /// Its payload.
    pub params: Option<Value>,
}

/// A response: the identifier, then exactly one of a result or an error.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Response {
    /// The request's identifier, or `None` when the request could not be read.
    pub id: Option<RequestId>,
    /// The result, or the refusal.
    pub outcome: Result<Value, ErrorObject>,
}

impl Response {
    /// A successful response.
    #[must_use]
    pub const fn result(id: RequestId, value: Value) -> Self {
        Self {
            id: Some(id),
            outcome: Ok(value),
        }
    }

    /// A refusal in answer to a request.
    #[must_use]
    pub fn refusal(id: RequestId, refusal: Refusal) -> Self {
        Self {
            id: Some(id),
            outcome: Err(ErrorObject::new(refusal)),
        }
    }

    /// A refusal in answer to something that had no readable identifier.
    #[must_use]
    pub fn unattributed(refusal: Refusal) -> Self {
        Self {
            id: None,
            outcome: Err(ErrorObject::new(refusal)),
        }
    }

    /// The result, when there is one.
    #[must_use]
    pub fn value(&self) -> Option<&Value> {
        self.outcome.as_ref().ok()
    }

    /// The refusal, when there is one.
    #[must_use]
    pub fn error(&self) -> Option<&ErrorObject> {
        self.outcome.as_ref().err()
    }
}

/// One frame: a request, a notification or a response.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    /// A client request.
    Request(Request),
    /// A server notification.
    Notification(Notification),
    /// A response.
    Response(Response),
}

impl Message {
    /// Parse one frame.
    ///
    /// The refusal carries the reason: which member is unknown, which member is
    /// missing, which member is the wrong type.
    ///
    /// # Errors
    ///
    /// Returns a [`Refusal`] naming the member that is unknown, missing or of
    /// the wrong type. A frame that is not JSON is
    /// [`crate::replen_proto::error::Code::MalformedFrame`]; a JSON value that is not a
    /// message is [`crate::replen_proto::error::Code::InvalidRequest`].
    pub fn parse(text: &str) -> Result<Self, Refusal> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| Refusal::malformed_frame(error.to_string()))?;
        let Value::Object(object) = value else {
            return Err(Refusal::invalid_request(
                "a message is a JSON object, not a scalar or an array",
            ));
        };
        check_members(&object, "envelope")?;
        match object.get("jsonrpc") {
            Some(Value::String(version)) if version == JSONRPC => {}
            Some(Value::String(version)) => {
                return Err(Refusal::invalid_request(format!(
                    "`jsonrpc` is \"{version}\", not \"{JSONRPC}\"",
                )));
            }
            Some(_) => {
                return Err(Refusal::invalid_request("`jsonrpc` is not a string"));
            }
            None => return Err(Refusal::invalid_request("`jsonrpc` is missing")),
        }
        let has_method = object.contains_key("method");
        let has_outcome = object.contains_key("result") || object.contains_key("error");
        if has_method && has_outcome {
            return Err(Refusal::invalid_request(
                "a message carries `method` or `result`/`error`, never both",
            ));
        }
        if has_method {
            let method = match object.get("method") {
                Some(Value::String(method)) => method.clone(),
                Some(_) => return Err(Refusal::invalid_request("`method` is not a string")),
                None => return Err(Refusal::invalid_request("`method` is missing")),
            };
            let params = params_of(&object)?;
            return match object.get("id") {
                Some(id) => Ok(Self::Request(Request {
                    id: RequestId::from_value(id)?,
                    method,
                    params,
                })),
                None => Ok(Self::Notification(Notification { method, params })),
            };
        }
        if !has_outcome {
            return Err(Refusal::invalid_request(
                "a message needs `method`, or `result`/`error`",
            ));
        }
        let id = match object.get("id") {
            None => {
                return Err(Refusal::invalid_request(
                    "a response needs `id`, even when it is null",
                ));
            }
            Some(Value::Null) => None,
            Some(id) => Some(RequestId::from_value(id)?),
        };
        let outcome = match (object.get("result"), object.get("error")) {
            (Some(result), None) => Ok(result.clone()),
            (None, Some(error)) => Err(parse_error(error)?),
            (Some(_), Some(_)) => {
                return Err(Refusal::invalid_request(
                    "a response carries `result` or `error`, never both",
                ));
            }
            (None, None) => {
                return Err(Refusal::invalid_request(
                    "a response needs `result` or `error`",
                ));
            }
        };
        Ok(Self::Response(Response { id, outcome }))
    }

    /// Serialize to one frame.
    ///
    /// # Errors
    ///
    /// Returns [`FrameError::Encode`] when the message cannot be serialized.
    pub fn to_frame(&self) -> Result<String, FrameError> {
        serde_json::to_string(self).map_err(FrameError::Encode)
    }

    /// The method name, for a request or a notification.
    #[must_use]
    pub fn method_name(&self) -> Option<&str> {
        match self {
            Self::Request(request) => Some(&request.method),
            Self::Notification(notification) => Some(&notification.method),
            Self::Response(_) => None,
        }
    }
}

impl Serialize for Message {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Request(request) => RequestWire {
                jsonrpc: JSONRPC,
                id: &request.id,
                method: &request.method,
                params: request.params.as_ref(),
            }
            .serialize(serializer),
            Self::Notification(notification) => NotificationWire {
                jsonrpc: JSONRPC,
                method: &notification.method,
                params: notification.params.as_ref(),
            }
            .serialize(serializer),
            Self::Response(response) => match &response.outcome {
                Ok(result) => ResponseWire {
                    jsonrpc: JSONRPC,
                    id: response.id.as_ref(),
                    result: Some(result),
                    error: None,
                }
                .serialize(serializer),
                Err(error) => ResponseWire {
                    jsonrpc: JSONRPC,
                    id: response.id.as_ref(),
                    result: None,
                    error: Some(error),
                }
                .serialize(serializer),
            },
        }
    }
}

#[derive(Serialize)]
struct RequestWire<'a> {
    jsonrpc: &'static str,
    id: &'a RequestId,
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a Value>,
}

#[derive(Serialize)]
struct NotificationWire<'a> {
    jsonrpc: &'static str,
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a Value>,
}

#[derive(Serialize)]
struct ResponseWire<'a> {
    jsonrpc: &'static str,
    id: Option<&'a RequestId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a ErrorObject>,
}

/// Refuse any envelope member the protocol does not define.
fn check_members(object: &Map<String, Value>, place: &str) -> Result<(), Refusal> {
    for key in object.keys() {
        if !ENVELOPE_FIELDS.contains(&key.as_str()) {
            return Err(Refusal::unknown_field(key, place));
        }
    }
    Ok(())
}

/// The `params` member, which must be an object or absent.
fn params_of(object: &Map<String, Value>) -> Result<Option<Value>, Refusal> {
    match object.get("params") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(_)) => Ok(object.get("params").cloned()),
        Some(_) => Err(Refusal::invalid_params(
            "`params` is an object of named parameters, not a scalar or an array",
        )),
    }
}

/// Read the `error` member of a response.
fn parse_error(value: &Value) -> Result<ErrorObject, Refusal> {
    let Value::Object(object) = value else {
        return Err(Refusal::invalid_request("`error` is not an object"));
    };
    for key in object.keys() {
        if !["code", "message", "data"].contains(&key.as_str()) {
            return Err(Refusal::unknown_field(key, "error"));
        }
    }
    let code = match object.get("code") {
        Some(Value::Number(code)) => code
            .as_i64()
            .and_then(|code| i32::try_from(code).ok())
            .ok_or_else(|| Refusal::invalid_request("`error.code` is not a 32-bit integer"))?,
        Some(_) => return Err(Refusal::invalid_request("`error.code` is not a number")),
        None => return Err(Refusal::invalid_request("`error.code` is missing")),
    };
    let message = match object.get("message") {
        Some(Value::String(message)) => message.clone(),
        Some(_) => return Err(Refusal::invalid_request("`error.message` is not a string")),
        None => return Err(Refusal::invalid_request("`error.message` is missing")),
    };
    let data = match object.get("data") {
        Some(data) => serde_json::from_value::<Refusal>(data.clone()).map_err(|error| {
            Refusal::invalid_request(format!("`error.data` is not a refusal: {error}"))
        })?,
        None => Refusal::internal(message.clone()),
    };
    Ok(ErrorObject {
        code,
        message,
        data,
    })
}

/// Decode a method's parameters, refusing an unknown member first.
///
/// The unknown-member check runs before the decode so the refusal names the
/// field instead of quoting serde at the caller.
///
/// # Errors
///
/// Returns [`Refusal`] with [`crate::replen_proto::error::Code::UnknownField`] when `params`
/// carries a member the method does not declare, and
/// [`crate::replen_proto::error::Code::InvalidParams`] when `params` is not an object or its
/// members do not match `T`.
pub fn decode_params<T: DeserializeOwned>(
    method: Method,
    params: Option<&Value>,
) -> Result<T, Refusal> {
    let object = match params {
        None => Map::new(),
        Some(Value::Object(object)) => object.clone(),
        // `params_of` refused anything but an object before this was called,
        // so this arm is unreachable from a decoded message. The fallback stays
        // a typed refusal for a direct caller; the assertion says that no
        // decoded path reaches it, so a reader does not see a second guard.
        Some(_) => {
            debug_assert!(false, "params_of admits only an object or nothing");
            return Err(Refusal::invalid_params(
                "`params` is an object of named parameters, not a scalar or an array",
            ));
        }
    };
    for key in object.keys() {
        if !method.allowed_fields().contains(&key.as_str()) {
            return Err(Refusal::unknown_field(key, "params"));
        }
    }
    serde_json::from_value(Value::Object(object))
        .map_err(|error| Refusal::invalid_params(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_proto::error::Code;

    #[test]
    fn a_request_round_trips() -> Result<(), Box<dyn std::error::Error>> {
        let message = Message::Request(Request {
            id: RequestId::Number(7),
            method: "session.prompt".to_owned(),
            params: Some(serde_json::json!({"session": "sess_x", "text": "hi"})),
        });
        let frame = message.to_frame()?;
        let parsed = Message::parse(&frame)?;
        assert_eq!(parsed, message);
        Ok(())
    }

    #[test]
    fn a_notification_has_no_identifier_and_no_response() {
        let text = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":1}}"#;
        let parsed = Message::parse(text);
        assert!(
            matches!(parsed, Ok(Message::Notification(_))),
            "unexpected: {parsed:?}"
        );
    }

    #[test]
    fn a_string_identifier_is_echoed_untouched() -> Result<(), FrameError> {
        let message = Message::Request(Request {
            id: RequestId::Text("a-1".to_owned()),
            method: "session.list".to_owned(),
            params: None,
        });
        let frame = message.to_frame()?;
        assert!(frame.contains(r#""id":"a-1""#), "{frame}");
        assert_eq!(Message::parse(&frame), Ok(message));
        Ok(())
    }

    #[test]
    fn an_unknown_envelope_member_is_a_typed_refusal() {
        let text = r#"{"jsonrpc":"2.0","id":1,"method":"session.list","prompt":"hi"}"#;
        let refusal = Message::parse(text).err();
        assert!(
            matches!(
                refusal,
                Some(Refusal {
                    code: Code::UnknownField,
                    ..
                })
            ),
            "unexpected: {refusal:?}"
        );
        if let Some(refusal) = refusal {
            assert_eq!(
                refusal.details.as_ref().map(|d| &d["field"]),
                Some(&serde_json::json!("prompt"))
            );
        }
    }

    #[test]
    fn a_wrong_jsonrpc_version_is_a_typed_refusal() {
        let text = r#"{"jsonrpc":"1.0","id":1,"method":"session.list"}"#;
        assert!(matches!(
            Message::parse(text),
            Err(Refusal {
                code: Code::InvalidRequest,
                ..
            })
        ));
    }

    #[test]
    fn positional_params_are_refused() {
        let text = r#"{"jsonrpc":"2.0","id":1,"method":"session.list","params":[1,2]}"#;
        assert!(matches!(
            Message::parse(text),
            Err(Refusal {
                code: Code::InvalidParams,
                ..
            })
        ));
    }

    #[test]
    fn a_frame_that_is_not_json_is_a_malformed_frame() {
        let refusal = Message::parse("not json");
        assert!(matches!(
            refusal,
            Err(Refusal {
                code: Code::MalformedFrame,
                ..
            })
        ));
    }

    #[test]
    fn a_response_round_trips_both_ways() -> Result<(), Box<dyn std::error::Error>> {
        let refusal = Refusal::unknown_method("session.delete");
        let message = Message::Response(Response::refusal(RequestId::Number(3), refusal.clone()));
        let frame = message.to_frame()?;
        let parsed = Message::parse(&frame)?;
        let Message::Response(response) = parsed else {
            return Err("the frame did not parse as a response".into());
        };
        assert_eq!(response.id, Some(RequestId::Number(3)));
        let error = response.error();
        assert_eq!(error.map(ErrorObject::code), Some(Code::UnknownMethod));
        assert_eq!(
            error.map(|error| error.data.clone()),
            Some(refusal),
            "the refusal survives the wire"
        );
        Ok(())
    }

    #[test]
    fn an_unattributed_refusal_serializes_a_null_identifier() -> Result<(), FrameError> {
        let message = Message::Response(Response::unattributed(Refusal::malformed_frame("bad")));
        let frame = message.to_frame()?;
        assert!(frame.contains(r#""id":null"#), "{frame}");
        Ok(())
    }

    #[test]
    fn a_response_with_both_result_and_error_is_refused() {
        let text = r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":-1,"message":"x"}}"#;
        assert!(matches!(
            Message::parse(text),
            Err(Refusal {
                code: Code::InvalidRequest,
                ..
            })
        ));
    }

    #[test]
    fn a_response_without_an_identifier_is_refused() {
        let text = r#"{"jsonrpc":"2.0","result":{}}"#;
        assert!(matches!(
            Message::parse(text),
            Err(Refusal {
                code: Code::InvalidRequest,
                ..
            })
        ));
    }
}
