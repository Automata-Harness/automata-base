//! The typed refusal every client branches on.
//!
//! Two layers, and they are both needed:
//!
//! - JSON-RPC 2.0 requires an integer `error.code` from a small fixed set, so a
//!   client that knows nothing about this protocol can still classify a
//!   failure as "I sent nonsense" or "the server broke".
//! - `docs/errors.md` requires a stable string `code`, one sentence of prose,
//!   structured `details` and a derived `retryable`. The integer is the
//!   transport's opinion; the string is the contract.
//!
//! So a refusal carries both: the integer goes in `error.code`, the envelope
//! from `docs/errors.md` goes in `error.data`. A client branches on the string,
//! never on the message.
//!
//! The set is closed. `docs/errors.md` says adding a code is a change to the
//! document first, then in code, then in a test, so every code this module
//! emits is a row there.

use core::fmt;

use crate::replen_core::VersionMismatch;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// JSON-RPC 2.0 parse error: the frame is not JSON.
pub const PARSE_ERROR: i32 = -32700;
/// JSON-RPC 2.0 invalid request: JSON, but not a message.
pub const INVALID_REQUEST: i32 = -32600;
/// JSON-RPC 2.0 method not found.
pub const METHOD_NOT_FOUND: i32 = -32601;
/// JSON-RPC 2.0 invalid params.
pub const INVALID_PARAMS: i32 = -32602;
/// JSON-RPC 2.0 internal error.
pub const INTERNAL_ERROR: i32 = -32603;
/// JSON-RPC 2.0 implementation-defined server errors start here.
pub const SERVER_ERROR: i32 = -32000;

/// The longest `message` a refusal may carry, from `docs/errors.md`.
pub const MAX_MESSAGE: usize = 240;

/// The class of a failure, from `docs/errors.md`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Class {
    /// The same call with the same input cannot succeed.
    Terminal,
    /// The same call may succeed later.
    Retryable,
    /// The run stops until a person decides.
    NeedsHuman,
}

impl Class {
    /// Whether the same call may succeed later.
    #[must_use]
    pub const fn retryable(self) -> bool {
        matches!(self, Self::Retryable)
    }

    /// The class name, as `docs/errors.md` spells it.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Retryable => "retryable",
            Self::NeedsHuman => "needs-human",
        }
    }
}

/// Generate the closed set and the list of every member from one list.
///
/// [`Code::ALL`] is written by this macro from the same list that writes the
/// enum, so a variant added to the set appears in `ALL` in the same edit. A
/// hand-written `ALL` can silently omit a variant, and a test that only
/// iterates `ALL` then never sees it; generating both closes that hole rather
/// than asking a reviewer to notice it.
macro_rules! codes {
    ($(
        $(#[$meta:meta])*
        $variant:ident,
    )+) => {
        /// The closed set of codes this crate can emit.
        ///
        /// Every variant is one row of `docs/errors.md`. The set is closed on purpose: a
        /// failure that fits no row is [`Code::Internal`] and a bug to file, not a code
        /// to add quietly.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
        pub enum Code {
            $(
                $(#[$meta])*
                $variant,
            )+
        }

        impl Code {
            /// Every code this crate can emit.
            ///
            /// Generated from the same list as the enum, so it cannot omit a
            /// variant the enum has. [`Code::text`] is exhaustive, so every
            /// member of this list has a wire string as well.
            pub const ALL: &'static [Code] = &[$(Code::$variant),+];
        }
    };
}

codes! {
    /// The frame is not JSON, or is not UTF-8.
    #[serde(rename = "protocol.malformed_frame")]
    MalformedFrame,
    /// The frame is longer than the configured maximum.
    #[serde(rename = "protocol.frame_too_large")]
    FrameTooLarge,
    /// The JSON is not a JSON-RPC 2.0 message.
    #[serde(rename = "protocol.invalid_request")]
    InvalidRequest,
    /// A member of the envelope or of `params` is not part of the contract.
    #[serde(rename = "protocol.unknown_field")]
    UnknownField,
    /// The method name is not in the protocol.
    #[serde(rename = "protocol.unknown_method")]
    UnknownMethod,
    /// `params` does not match the method's schema.
    #[serde(rename = "protocol.invalid_params")]
    InvalidParams,
    /// The client's protocol version is not readable by this build.
    #[serde(rename = "protocol.version_mismatch")]
    VersionMismatch,
    /// A method was called before the handshake completed.
    #[serde(rename = "protocol.handshake_required")]
    HandshakeRequired,
    /// The method is in the protocol but this daemon does not implement it.
    #[serde(rename = "protocol.unsupported_method")]
    UnsupportedMethod,
    /// The session named by the request does not exist.
    #[serde(rename = "protocol.unknown_session")]
    UnknownSession,
    /// The session names an agent profile this daemon does not know.
    #[serde(rename = "protocol.unknown_agent")]
    UnknownAgent,
    /// The budget pool could not promise one ordinary turn.
    #[serde(rename = "budget.exhausted")]
    BudgetExhausted,
    /// No provider is configured for this daemon, so no turn can be run.
    #[serde(rename = "provider.not_admitted")]
    ProviderNotAdmitted,
    /// A checkout artifact is not accepted, or the trust window closed.
    #[serde(rename = "trust.not_accepted")]
    TrustNotAccepted,
    /// The broker refused an action on a resource.
    #[serde(rename = "permission.denied")]
    PermissionDenied,
    /// A handler ran and could not answer.
    #[serde(rename = "tool.failed")]
    ToolFailed,
    /// A failure that fits no other row: file it, do not widen the set.
    #[serde(rename = "internal.unexpected")]
    Internal,
}

impl Code {
    /// The stable string a client branches on.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::MalformedFrame => "protocol.malformed_frame",
            Self::FrameTooLarge => "protocol.frame_too_large",
            Self::InvalidRequest => "protocol.invalid_request",
            Self::UnknownField => "protocol.unknown_field",
            Self::UnknownMethod => "protocol.unknown_method",
            Self::InvalidParams => "protocol.invalid_params",
            Self::VersionMismatch => "protocol.version_mismatch",
            Self::HandshakeRequired => "protocol.handshake_required",
            Self::UnsupportedMethod => "protocol.unsupported_method",
            Self::UnknownSession => "protocol.unknown_session",
            Self::UnknownAgent => "protocol.unknown_agent",
            Self::BudgetExhausted => "budget.exhausted",
            Self::ProviderNotAdmitted => "provider.not_admitted",
            Self::TrustNotAccepted => "trust.not_accepted",
            Self::PermissionDenied => "permission.denied",
            Self::ToolFailed => "tool.failed",
            Self::Internal => "internal.unexpected",
        }
    }

    /// The JSON-RPC 2.0 integer that carries this code.
    #[must_use]
    pub const fn rpc(self) -> i32 {
        match self {
            Self::MalformedFrame => PARSE_ERROR,
            Self::InvalidRequest | Self::UnknownField | Self::FrameTooLarge => INVALID_REQUEST,
            Self::UnknownMethod => METHOD_NOT_FOUND,
            Self::InvalidParams => INVALID_PARAMS,
            Self::VersionMismatch => SERVER_ERROR,
            Self::HandshakeRequired => SERVER_ERROR - 1,
            Self::UnsupportedMethod => SERVER_ERROR - 2,
            Self::UnknownSession => SERVER_ERROR - 3,
            Self::BudgetExhausted => SERVER_ERROR - 4,
            Self::ProviderNotAdmitted => SERVER_ERROR - 5,
            Self::UnknownAgent => SERVER_ERROR - 6,
            Self::TrustNotAccepted => SERVER_ERROR - 7,
            Self::PermissionDenied => SERVER_ERROR - 8,
            Self::ToolFailed => SERVER_ERROR - 9,
            Self::Internal => INTERNAL_ERROR,
        }
    }

    /// The class the code belongs to, from `docs/errors.md`.
    ///
    /// A refused prompt has two classes, not one. An unknown agent is a client
    /// mistake the same call cannot fix; a budget the pool cannot promise, or a
    /// daemon with no provider admitted, needs a person to change something
    /// outside the request. Collapsing the second into `terminal` would tell a
    /// client not to try a call that becomes valid as soon as the pool is raised
    /// or a provider is configured.
    #[must_use]
    pub const fn class(self) -> Class {
        match self {
            Self::Internal
            | Self::BudgetExhausted
            | Self::ProviderNotAdmitted
            | Self::TrustNotAccepted => Class::NeedsHuman,
            _ => Class::Terminal,
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// One refusal: the code, one sentence, structured detail.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Refusal {
    /// The stable code.
    pub code: Code,
    /// One sentence: what failed, why, what to do next. ASCII, bounded.
    pub message: String,
    /// Structured detail. Never a secret, never a provider payload.
    pub details: Option<Value>,
    /// The call this refusal answers, written by the daemon from the request
    /// rather than by a handler.
    pub correlation_id: Option<String>,
}

impl Refusal {
    /// Build a refusal from a code and one sentence.
    #[must_use]
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
            correlation_id: None,
        }
    }

    /// Attach structured detail.
    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// Attach the call this refusal answers.
    #[must_use]
    pub fn with_correlation(mut self, correlation: impl Into<String>) -> Self {
        self.correlation_id = Some(correlation.into());
        self
    }

    /// Whether the same call may succeed later.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        self.code.class().retryable()
    }

    /// The class of this refusal.
    #[must_use]
    pub const fn class(&self) -> Class {
        self.code.class()
    }

    /// A frame that is not JSON or not UTF-8.
    #[must_use]
    pub fn malformed_frame(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(
            Code::MalformedFrame,
            format!("the frame is not a readable JSON-RPC message: {reason}"),
        )
        .with_details(details(&[("reason", Value::String(reason))]))
    }

    /// A frame longer than the configured maximum.
    #[must_use]
    pub fn frame_too_large(limit: usize) -> Self {
        Self::new(
            Code::FrameTooLarge,
            format!("the frame is longer than {limit} bytes: split it or raise the limit"),
        )
        .with_details(details(&[("limit", Value::from(limit as u64))]))
    }

    /// JSON that is not a JSON-RPC 2.0 message.
    #[must_use]
    pub fn invalid_request(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(
            Code::InvalidRequest,
            format!("the message is not a valid request: {reason}"),
        )
        .with_details(details(&[("reason", Value::String(reason))]))
    }

    /// A member that is not part of the contract.
    ///
    /// `place` is `envelope` or `params`, so a client knows which object to fix.
    #[must_use]
    pub fn unknown_field(field: &str, place: &str) -> Self {
        Self::new(
            Code::UnknownField,
            format!(
                "`{field}` is not a field of this protocol: remove it or raise the protocol version"
            ),
        )
        .with_details(details(&[
            ("field", Value::String(field.to_owned())),
            ("in", Value::String(place.to_owned())),
        ]))
    }

    /// A method name that is not in the protocol.
    #[must_use]
    pub fn unknown_method(method: &str) -> Self {
        Self::new(
            Code::UnknownMethod,
            format!("`{method}` is not a method of this protocol: check the method list"),
        )
        .with_details(details(&[("method", Value::String(method.to_owned()))]))
    }

    /// `params` that does not match the method's schema.
    #[must_use]
    pub fn invalid_params(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(
            Code::InvalidParams,
            format!("the parameters do not match the method: {reason}"),
        )
        .with_details(details(&[("reason", Value::String(reason))]))
    }

    /// A client version this build cannot read, naming both versions.
    #[must_use]
    pub fn version_mismatch(mismatch: VersionMismatch) -> Self {
        let (found, supported) = match mismatch {
            VersionMismatch::Major { found, supported }
            | VersionMismatch::Minor { found, supported } => (found, supported),
        };
        Self::new(
            Code::VersionMismatch,
            format!(
                "protocol {found} is not readable here: this daemon speaks {supported}, so move one side",
            ),
        )
        .with_details(details(&[
            ("client", Value::String(found.to_string())),
            ("server", Value::String(supported.to_string())),
        ]))
    }

    /// A method called before the handshake.
    #[must_use]
    pub fn handshake_required() -> Self {
        Self::new(
            Code::HandshakeRequired,
            "no handshake yet: send `hello` with your protocol version before any other method",
        )
    }

    /// A method the protocol defines but this daemon does not implement.
    #[must_use]
    pub fn unsupported(method: &str) -> Self {
        Self::new(
            Code::UnsupportedMethod,
            format!("`{method}` is not implemented by this daemon yet: it is in the protocol, not in the build"),
        )
        .with_details(details(&[("method", Value::String(method.to_owned()))]))
    }

    /// A session that does not exist.
    #[must_use]
    pub fn unknown_session(session: crate::replen_core::SessionId) -> Self {
        Self::new(
            Code::UnknownSession,
            format!("session {session} does not exist here: call `session.list` to see what does"),
        )
        .with_details(details(&[("session", Value::String(session.to_string()))]))
    }

    /// An agent profile the daemon does not know.
    #[must_use]
    pub fn unknown_agent(name: &str) -> Self {
        Self::new(
            Code::UnknownAgent,
            format!(
                "`{name}` is not an agent this daemon knows: name one of plan, orchestrator, \
                 implementer or reviewer"
            ),
        )
        .with_details(details(&[("agent", Value::String(name.to_owned()))]))
    }

    /// The broker refused an action on a resource.
    ///
    /// `action` and `resource` are the request as it arrived, echoed rather than
    /// re-spelled, so a client can match the refusal to the call it made;
    /// `reason` is the broker's own sentence - the rule that refused, or the
    /// class default that answered - and never a sentence this crate invented.
    ///
    /// The code is the one `docs/errors.md` already lists for a refused tool
    /// call, and the protocol did not need it until an adapter became a
    /// capability surface: driving an application is an action the broker
    /// decides like any other (`A6.31`).
    #[must_use]
    pub fn permission_denied(action: &str, resource: &str, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(
            Code::PermissionDenied,
            format!("{action} {resource} was refused: {reason}"),
        )
        .with_details(details(&[
            ("action", Value::String(action.to_owned())),
            ("resource", Value::String(resource.to_owned())),
            ("reason", Value::String(reason)),
        ]))
    }

    /// A budget pool that could not promise one ordinary turn.
    ///
    /// The prompt is refused rather than accepted and stopped: nothing was
    /// spent, the run id would carry no turn, and a person raising the pool is
    /// the documented answer (`SPEC.md` section 4, rung 5).
    #[must_use]
    pub fn budget_exhausted(requested: u64, available: u64) -> Self {
        Self::new(
            Code::BudgetExhausted,
            format!(
                "the budget could not reserve {requested} weighted tokens for one turn: \
                 {available} were available, so raise the pool and prompt again"
            ),
        )
        .with_details(details(&[
            ("requested", Value::from(requested)),
            ("available", Value::from(available)),
        ]))
    }

    /// A daemon with no provider admitted, so no turn can run.
    ///
    /// Admission is the provider catalogue's answer, not the prompt's: a build
    /// with no catalogue entry has nowhere to send the request, and saying so
    /// before a run id is minted is the difference between a refusal and a
    /// failure a run never had.
    #[must_use]
    pub fn provider_not_admitted() -> Self {
        Self::new(
            Code::ProviderNotAdmitted,
            "no provider is admitted for this daemon: add an approved provider catalogue entry with a \
             usable credential (or a local/mock provider) and restart it, then prompt again",
        )
    }

    /// A failure that fits no other row.
    #[must_use]
    pub fn internal(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(
            Code::Internal,
            format!("an internal failure stopped the call: {reason}"),
        )
        .with_details(details(&[("reason", Value::String(reason))]))
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Refusal {}

/// Build a `details` object from pairs.
fn details(pairs: &[(&str, Value)]) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert((*key).to_owned(), value.clone());
    }
    Value::Object(map)
}

/// A refusal as it appears inside a JSON-RPC `error` object.
///
/// The integer and the sentence are duplicated at the top level because
/// JSON-RPC 2.0 requires them there; `data` carries the envelope a client
/// branches on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ErrorObject {
    /// The JSON-RPC integer code.
    pub code: i32,
    /// The JSON-RPC message: the same sentence as the refusal.
    pub message: String,
    /// The `docs/errors.md` envelope.
    pub data: Refusal,
}

impl ErrorObject {
    /// Wrap a refusal.
    #[must_use]
    pub fn new(refusal: Refusal) -> Self {
        Self {
            code: refusal.code.rpc(),
            message: refusal.message.clone(),
            data: refusal,
        }
    }

    /// The refusal inside.
    #[must_use]
    pub const fn refusal(&self) -> &Refusal {
        &self.data
    }

    /// The stable code, for a client that only reads the string.
    #[must_use]
    pub const fn code(&self) -> Code {
        self.data.code
    }
}

impl From<Refusal> for ErrorObject {
    fn from(refusal: Refusal) -> Self {
        Self::new(refusal)
    }
}

impl Serialize for ErrorObject {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct ObjectWire<'a> {
            code: i32,
            message: &'a str,
            data: &'a Refusal,
        }
        ObjectWire {
            code: self.code,
            message: &self.message,
            data: &self.data,
        }
        .serialize(serializer)
    }
}

/// The wire form of a refusal: `docs/errors.md` plus the derived `retryable`.
#[derive(Serialize, Deserialize)]
struct Wire {
    code: Code,
    message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
    #[serde(default)]
    retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    correlation_id: Option<String>,
}

impl Serialize for Refusal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Wire {
            code: self.code,
            message: self.message.clone(),
            details: self.details.clone(),
            retryable: self.retryable(),
            correlation_id: self.correlation_id.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Refusal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = Wire::deserialize(deserializer)?;
        // `retryable` is derived from the class, never trusted from the wire.
        Ok(Self {
            code: wire.code,
            message: wire.message,
            details: wire.details,
            correlation_id: wire.correlation_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_has_a_distinct_text_and_a_json_rpc_integer() {
        let mut texts: Vec<&str> = Code::ALL.iter().map(|code| code.text()).collect();
        texts.sort_unstable();
        let unique = texts.len();
        texts.dedup();
        assert_eq!(texts.len(), unique, "two codes share a text: {texts:?}");
        for &code in Code::ALL {
            assert!(
                code.rpc() < 0,
                "{} has a non-negative JSON-RPC code",
                code.text()
            );
            assert!(code.text().is_ascii(), "{} is not ASCII", code.text());
        }
    }

    #[test]
    fn every_code_serialises_as_its_text() -> Result<(), Box<dyn std::error::Error>> {
        // `ALL` is generated from the same list as the enum, so this iterates
        // every variant the set can emit. The check is that serde's
        // `#[serde(rename)]` and `text()` agree: two names for one code would
        // make the string a client branches on depend on which side built it.
        for &code in Code::ALL {
            let wire = serde_json::to_value(code)?;
            assert_eq!(
                wire,
                Value::String(code.text().to_owned()),
                "{} serialises as a different string than it names",
                code.text()
            );
        }
        Ok(())
    }

    #[test]
    fn retryable_is_derived_from_the_class() {
        // No code this crate emits is retryable: every refusal here is a
        // client bug that the same call cannot fix. The class is still derived
        // from the code, so a retryable refusal from a producer elsewhere
        // arrives as retryable without the wire being able to claim it.
        assert!(Class::Retryable.retryable());
        assert!(!Refusal::unknown_method("x").retryable());
        assert!(!Refusal::internal("x").retryable());
        assert_eq!(Code::Internal.class(), Class::NeedsHuman);
        // A refused prompt separates "fix the request" from "a person must
        // change the pool or configure a provider".
        assert_eq!(Code::UnknownAgent.class(), Class::Terminal);
        assert_eq!(Code::BudgetExhausted.class(), Class::NeedsHuman);
        assert_eq!(Code::ProviderNotAdmitted.class(), Class::NeedsHuman);
        assert!(!Refusal::budget_exhausted(2, 1).retryable());
    }

    #[test]
    fn a_version_mismatch_names_both_versions() {
        let refusal = Refusal::version_mismatch(VersionMismatch::Major {
            found: crate::replen_core::Version::new(2, 0),
            supported: crate::replen_core::Version::new(1, 0),
        });
        assert!(refusal.message.contains("2.0"), "{}", refusal.message);
        assert!(refusal.message.contains("1.0"), "{}", refusal.message);
        assert_eq!(refusal.code, Code::VersionMismatch);
    }

    #[test]
    fn every_message_is_ascii_and_bounded() {
        let session = crate::replen_core::SessionId::generate();
        let refusals = [
            Refusal::malformed_frame("expected value at line 1 column 1"),
            Refusal::frame_too_large(1024),
            Refusal::invalid_request("`jsonrpc` is not \"2.0\""),
            Refusal::unknown_field("prompt", "params"),
            Refusal::unknown_method("session.delete"),
            Refusal::invalid_params("missing field `session`"),
            Refusal::version_mismatch(VersionMismatch::Minor {
                found: crate::replen_core::Version::new(1, 9),
                supported: crate::replen_core::Version::new(1, 0),
            }),
            Refusal::handshake_required(),
            Refusal::unsupported("run.get"),
            Refusal::unknown_session(session),
            Refusal::unknown_agent("wizard"),
            Refusal::budget_exhausted(250_000, 1_000),
            Refusal::provider_not_admitted(),
            Refusal::internal("the projection lock was poisoned"),
        ];
        for refusal in refusals {
            assert!(
                refusal.message.is_ascii(),
                "{} is not ASCII: {}",
                refusal.code,
                refusal.message
            );
            assert!(
                refusal.message.len() <= MAX_MESSAGE,
                "{} is {} bytes: {}",
                refusal.code,
                refusal.message.len(),
                refusal.message
            );
            assert!(
                refusal.message.ends_with(|c: char| c != ' '),
                "{} ends in a space",
                refusal.code
            );
        }
    }

    #[test]
    fn the_wire_form_carries_the_derived_retryable() -> Result<(), serde_json::Error> {
        let refusal = Refusal::unknown_method("session.delete");
        let value = serde_json::to_value(&refusal)?;
        assert_eq!(value["code"], "protocol.unknown_method");
        assert_eq!(value["retryable"], false);
        assert_eq!(value["details"]["method"], "session.delete");

        // A peer cannot set `retryable` to something the class forbids.
        let forged = serde_json::json!({
            "code": "protocol.unknown_method",
            "message": "nope",
            "retryable": true
        });
        let parsed: Refusal = serde_json::from_value(forged)?;
        assert!(!parsed.retryable(), "the wire value overrode the class");
        assert_eq!(parsed.code, Code::UnknownMethod);
        Ok(())
    }

    #[test]
    fn the_error_object_duplicates_the_integer_and_the_sentence() {
        let refusal = Refusal::unknown_method("session.delete");
        let object = ErrorObject::new(refusal.clone());
        assert_eq!(object.code, METHOD_NOT_FOUND);
        assert_eq!(object.message, refusal.message);
        assert_eq!(object.code(), Code::UnknownMethod);
    }
}
