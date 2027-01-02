//! The protocol decoders: bytes in, [`Frame`]s out.
//!
//! One module per wire format. Everything a format knows - the name of its
//! usage fields, the shape of its tool-call fragments, the word it uses for a
//! stop - is inside its own module and nowhere else. What crosses the boundary
//! is [`Frame`], which has none of those names.
//!
//! This is where "`OI`-compatible is a spectrum, not a boolean" gets paid for.
//! The spectrum is the set of field names a decoder tolerates, and every one of
//! them is a line in one of these files rather than a branch in the turn loop.
//!
//! # A protocol may refuse a request before it is built
//!
//! [`check`] is the pre-flight for a protocol whose own limits a request can
//! break: the messages protocol's four cache markers and its thinking budget
//! are constraints of the API, not of the crate, so they are checked here rather
//! than discovered in a 400. The cache-count bound is the one check every
//! protocol shares, because it is a fact about the plan rather than about the
//! wire.

pub mod anthropic;
pub mod chat;
pub mod gemini;
pub mod net;
pub mod responses;

use serde_json::Value;

use crate::replen_provider::capability::{Bounded, Capability};
use crate::replen_provider::error::Error;
use crate::replen_provider::frame::Frame;
use crate::replen_provider::protocol::Protocol;
use crate::replen_provider::request::CompletionRequest;
use crate::replen_provider::sse::SseEvent;

/// What one stream event meant.
pub enum Decoded {
    /// These frames.
    Frames(Vec<Frame>),
    /// The stream said it was over, after these frames.
    ///
    /// A chat-completions stream says so with a sentinel and no frames; a
    /// responses stream says so with a terminal event that also carries the
    /// usage. One variant covers both, which is why the frames come with it.
    Done(Vec<Frame>),
    /// Nothing this decoder cares about.
    Ignored,
}

/// Decode one event for `protocol`.
pub fn decode(protocol: Protocol, event: &SseEvent) -> Result<Decoded, Error> {
    match protocol {
        Protocol::ChatCompletions => chat::decode(event),
        Protocol::Responses => responses::decode(event),
        Protocol::Messages => anthropic::decode(event),
        Protocol::Gemini => gemini::decode(event),
    }
}

/// Refuse a request `protocol` cannot express, before a body is built.
///
/// The cache-count bound is checked for every protocol, because a request
/// carrying five boundaries is a context-compiler bug that would silently
/// degrade on the one protocol that places markers. Everything else is the
/// protocol's own business.
pub fn check(
    protocol: Protocol,
    request: &CompletionRequest,
    capability: &Capability,
) -> Result<(), Error> {
    match protocol {
        Protocol::ChatCompletions | Protocol::Responses => request.check_cache(),
        Protocol::Messages => anthropic::check(request, capability),
        Protocol::Gemini => gemini::check(request, capability),
    }
}

/// A request body, and the clamp its output limit took.
///
/// Every wire encoder answers with this rather than the bare JSON so the clamp
/// decision `Capability::bound_max_output` made cannot be dropped on the way
/// out: the adapter carries it on the [`crate::replen_provider::EventStream`] it returns, and a
/// caller learns the limit instead of meeting a silent cut.
pub struct Built {
    /// The JSON the transport sends.
    pub(crate) body: Value,
    /// The bound, when the request asked for more than the model will produce.
    /// `None` when the limit was honoured or the request named none.
    pub(crate) clamped: Option<Bounded>,
}

impl core::ops::Deref for Built {
    type Target = Value;

    /// The body, so a caller that only wants the JSON reads it as one.
    fn deref(&self) -> &Self::Target {
        &self.body
    }
}

impl core::fmt::Display for Built {
    /// The JSON, for a test's assertion message.
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.body.fmt(formatter)
    }
}

/// Build the request body for `protocol`.
pub fn body(protocol: Protocol, request: &CompletionRequest, capability: &Capability) -> Built {
    match protocol {
        Protocol::ChatCompletions => chat::body(request, capability),
        Protocol::Responses => responses::body(request, capability),
        Protocol::Messages => anthropic::body(request, capability),
        Protocol::Gemini => gemini::body(request, capability),
    }
}

/// The message of an error a provider reported as text.
///
/// Providers disagree about where the message lives - `error.message`,
/// `message`, or the whole body - and an error that says "an error happened" is
/// an error nobody can act on, so all three are tried.
pub fn error_message(payload: &str) -> String {
    serde_json::from_str::<Value>(payload).map_or_else(
        |_| crate::replen_provider::error::excerpt(payload),
        |value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .or_else(|| value.get("message").and_then(Value::as_str))
                .map_or_else(
                    || crate::replen_provider::error::excerpt(payload),
                    str::to_owned,
                )
        },
    )
}
