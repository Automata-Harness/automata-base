//! The typed refusals the provider surface produces.
//!
//! Every variant is something a caller branches on, and [`Error::code`] is a row
//! of the closed set `docs/errors.md` declares. A caller that matches on `code`
//! never matches on prose, and prose is what changes when a provider changes its
//! mind. The variants that answer `internal.unexpected` fall into two groups, and
//! the difference matters to a reader of the refusal:
//!
//! - Four describe a request the harness built that contradicts itself - more
//!   cache boundaries than a protocol honours, a boundary that names a message
//!   the request does not have, a boundary on a message that puts no block on the
//!   wire, and a reasoning budget the output limit cannot hold. The document files
//!   those as a bug to report rather than a code to add quietly.
//! - Two describe a legal model turn the harness cannot match. A provider that
//!   identifies tool results by name (`SPEC.md` 7.1 names that quirk) can answer
//!   with two pending calls under one name, or with a result that matches no
//!   pending call. The harness refuses to guess which call was meant, so the run
//!   stops as needs-human with the name and the count rather than silently
//!   answering the wrong call.
//!
//! Two of these are *pre-call* refusals - [`Error::UnknownModel`] and
//! [`Error::Unsupported`] - and they exist so that a request cannot reach the
//! wire at all. That is the property `SPEC.md` section 7.1 asks for: a
//! capability the model lacks is refused before the call, not discovered in a
//! 400 that has already been billed.
//!
//! No variant carries a credential, a URL query string, or a response body
//! longer than [`EXCERPT_LEN`]. An error is the string most likely to be pasted
//! into a chat window, so it is the string with the least to leak.
//!
//! One variant is not a refusal the provider made: [`Error::Net`] carries
//! `replen-net`'s typed refusal, and [`Error::code`] maps every one of its shapes
//! into the same closed set rather than flattening it to a string. The two
//! shapes the client gives no code of their own are decided on the variant.

use core::fmt;
use std::time::Duration;

use crate::replen_errors::ErrorCode;

use crate::replen_provider::capability::Feature;

/// How much of a provider's own text an error will quote.
///
/// A provider that echoes a request back in its error body would otherwise put
/// a whole conversation into a log line. The daemon still passes the message
/// through the redaction filter; this is the bound that makes that affordable.
pub const EXCERPT_LEN: usize = 512;

/// Cut `text` to [`EXCERPT_LEN`] characters, on a character boundary.
#[must_use]
pub fn excerpt(text: &str) -> String {
    match text.char_indices().nth(EXCERPT_LEN) {
        None => text.to_owned(),
        Some((cut, _)) => format!("{}...", &text[..cut]),
    }
}

/// What can go wrong before, during, or after a provider call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The model is not in the provider's capability table.
    ///
    /// Refused rather than defaulted: a conservative guess at a model's
    /// capabilities makes a tool call fail as "unsupported" instead of naming
    /// the model nobody registered.
    UnknownModel {
        /// The provider that was asked.
        provider: String,
        /// The model it does not know.
        model: String,
    },
    /// The request asked for something the model's capability record does not
    /// carry.
    Unsupported {
        /// The provider that was asked.
        provider: String,
        /// The model whose record was read.
        model: String,
        /// The capability that is missing.
        feature: Feature,
    },
    /// Two pending calls share the name a tool result was keyed by, so the
    /// result cannot be matched without guessing.
    AmbiguousToolResult {
        /// The tool name that is not unique.
        name: String,
        /// How many pending calls carry it.
        calls: usize,
    },
    /// The request named more cache boundaries than any protocol will honour.
    ///
    /// Refused rather than truncated: dropping the extra boundaries would cache
    /// less than the context compiler asked for, and the cost report would show
    /// the miss without a reason.
    TooManyCacheBreakpoints {
        /// How many the request named.
        count: usize,
        /// How many can be honoured.
        max: usize,
    },
    /// A cache boundary names a message the request does not have.
    CacheBreakpointOutOfRange {
        /// The message index the boundary named.
        index: usize,
        /// How many messages the request has.
        messages: usize,
    },
    /// A cache boundary names a message whose last emitted block is empty or
    /// absent, so no block can carry the marker.
    CacheBreakpointUnplaceable {
        /// The message index the boundary named.
        index: usize,
    },
    /// The output limit leaves no room for the reasoning budget the effort
    /// setting asks for, and the API requires the budget to be smaller.
    OutputTooSmallForReasoning {
        /// The output limit the request would send.
        max_output: u32,
        /// The smallest thinking budget the API accepts.
        minimum: u32,
    },
    /// A tool result named a tool that no pending call asked for.
    UnresolvedToolResult {
        /// The tool name that matched nothing.
        name: String,
    },
    /// The wire was malformed: a payload that is not JSON, a closed call whose
    /// arguments are not JSON, or a stream that stopped in the middle of a
    /// value it had claimed to finish.
    BadResponse {
        /// What was wrong, bounded by [`EXCERPT_LEN`].
        detail: String,
    },
    /// The provider refused with 429.
    RateLimited {
        /// What it asked the caller to wait, when it said.
        retry_after: Option<Duration>,
    },
    /// The provider failed with a 5xx.
    Server {
        /// The status.
        status: u16,
        /// Its message, bounded by [`EXCERPT_LEN`].
        message: String,
    },
    /// The provider refused with a status that is neither 429 nor 5xx.
    Refused {
        /// The status.
        status: u16,
        /// Its message, bounded by [`EXCERPT_LEN`].
        message: String,
    },
    /// The bytes never arrived.
    Transport {
        /// What the transport said, bounded by [`EXCERPT_LEN`].
        message: String,
    },
    /// A policy or spend gate refused the call before it was built or sent.
    Denied {
        /// Closed-set error code (permission denied/ask timeout/budget).
        code: ErrorCode,
        /// The refusal message, already redacted and free of prompts/secrets.
        message: String,
    },
    /// The network client refused, or failed, the request.
    ///
    /// The refusal stays typed rather than flattening to a string, because
    /// [`Error::code`] has to map it into the closed set. The client's own four
    /// rows are kept: `net.blocked` for a policy refusal, `net.body_refused` for
    /// a delivered body that carried a registered credential, `net.dns_failed`
    /// and `net.timeout`. The two shapes `replen-net` gives no code of their own are
    /// decided here: [`crate::replen_net::NetError::Transport`] - a connection reset, a
    /// refusal or a TLS failure - is [`ErrorCode::ProviderTransport`], the same
    /// transient class as [`Error::Transport`]; [`crate::replen_net::NetError::Artifact`] -
    /// a body that could not be written or opened - is
    /// [`ErrorCode::InternalUnexpected`] and terminal, because a full disk is a
    /// local needs-human failure and a retry would spend another provider call
    /// without fixing it. The other fifteen shapes are the terminal
    /// `net.blocked` policy refusals `replen-net` already gives them.
    ///
    /// Flattening the variant to one code would lose that distinction: every
    /// network refusal would inherit one class, and a retry storm against a
    /// policy that cannot change its mind is the failure this avoids.
    Net(crate::replen_net::NetError),
}

impl Error {
    /// The code a caller branches on, from the closed set of `docs/errors.md`.
    ///
    /// The return type is [`ErrorCode`], not a string: the set is held by the enum
    /// rather than by a test that reads the document, so a spelling that is not a
    /// row cannot be produced here at all, and [`Error::retryable`] reads the class
    /// off the code without a parse and without a fallback.
    ///
    /// Six variants have no code of their own and answer `internal.unexpected`:
    /// four describe a request the harness built that contradicts itself, and two -
    /// an ambiguous tool result and an unresolved one - describe a legal model turn
    /// the harness cannot match. `docs/errors.md` files both groups as a bug to
    /// report rather than a code to add quietly, and the module note says which is
    /// which.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::UnknownModel { .. } => ErrorCode::ProviderUnknownModel,
            Self::Unsupported { .. } => ErrorCode::ProviderUnsupportedCapability,
            Self::AmbiguousToolResult { .. }
            | Self::UnresolvedToolResult { .. }
            | Self::TooManyCacheBreakpoints { .. }
            | Self::CacheBreakpointOutOfRange { .. }
            | Self::CacheBreakpointUnplaceable { .. }
            | Self::OutputTooSmallForReasoning { .. } => ErrorCode::InternalUnexpected,
            Self::BadResponse { .. } => ErrorCode::ProviderBadResponse,
            Self::RateLimited { .. } => ErrorCode::ProviderRateLimited,
            Self::Server { .. } => ErrorCode::ProviderServer,
            // A 401 or a 403 is the provider rejecting the credential, which is
            // `provider.auth_failed` and a person's problem; any other status is
            // the request being refused, which is the caller's.
            Self::Refused { status, .. } if matches!(*status, 401 | 403) => {
                ErrorCode::ProviderAuthFailed
            }
            Self::Refused { .. } => ErrorCode::ProviderRefused,
            Self::Transport { .. } => ErrorCode::ProviderTransport,
            Self::Denied { code, .. } => *code,
            Self::Net(error) => net_code(error),
        }
    }

    /// Whether retrying the same request could succeed.
    ///
    /// Read from the code's class rather than decided a second time here: the
    /// document's rule is that the class decides `retryable`, and a flag computed
    /// beside it is the second source that can disagree. `provider.bad_response`
    /// is therefore retryable - one retry, then terminal - because that is the row
    /// the document gives it.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        self.code().retryable()
    }

    /// A bad-response refusal, with the detail bounded.
    pub fn bad_response(detail: impl Into<String>) -> Self {
        Self::BadResponse {
            detail: excerpt(&detail.into()),
        }
    }
}

/// The code an `replen_net` refusal carries in the closed set.
///
/// All twenty shapes are matched, so a variant added to `replen-net` is a
/// compile error here until its code is decided. The client's own rows are
/// kept, and the two shapes it maps to the catch-all are decided here for the
/// reasons [`Error::Net`] states. The body refusal has a row of its own: the
/// socket opened and a response arrived, so it is not a policy refusal made
/// before the call. The other fifteen are the terminal `net.blocked` policy
/// refusals its own `code` already gives them; no shape is left to a string or
/// to a fallback.
const fn net_code(error: &crate::replen_net::NetError) -> ErrorCode {
    use crate::replen_net::NetError;
    match error {
        NetError::DnsFailed { .. } => ErrorCode::NetDnsFailed,
        NetError::Timeout { .. } => ErrorCode::NetTimeout,
        // A connection reset, a refusal or a TLS failure: the bytes never
        // arrived, the same transient class as `Error::Transport`.
        NetError::Transport { .. } => ErrorCode::ProviderTransport,
        // A full disk is local and needs a person; retrying the provider call
        // would spend tokens without fixing it.
        NetError::Artifact { .. } => ErrorCode::InternalUnexpected,
        // The body was delivered and carried a registered credential, so it was
        // not written; the same request would deliver the same body.
        NetError::BodyCarriesCredential { .. } => ErrorCode::NetBodyRefused,
        // The policy refusals. `replen-net` gives every one of them `net.blocked`,
        // and none of them can succeed later.
        NetError::NetworkOff
        | NetError::SchemeDenied { .. }
        | NetError::HostDenied { .. }
        | NetError::PortDenied { .. }
        | NetError::PathDenied { .. }
        | NetError::MethodDenied { .. }
        | NetError::UserInfoDenied { .. }
        | NetError::Malformed { .. }
        | NetError::AddressDenied { .. }
        | NetError::RequestTooLarge { .. }
        | NetError::ResponseTooLarge { .. }
        | NetError::TooManyRedirects { .. }
        | NetError::RedirectWithoutLocation { .. }
        | NetError::ProxyNotLoopback { .. }
        | NetError::BadMode { .. } => ErrorCode::NetBlocked,
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownModel { provider, model } => write!(
                formatter,
                "provider `{provider}` has no capability record for model `{model}`"
            ),
            Self::Unsupported {
                provider,
                model,
                feature,
            } => write!(
                formatter,
                "model `{model}` on provider `{provider}` does not support `{feature}`"
            ),
            Self::AmbiguousToolResult { name, calls } => write!(
                formatter,
                "{calls} pending calls are named `{name}`, so a tool result keyed by \
                 name cannot be matched without guessing; key it by call id"
            ),
            Self::UnresolvedToolResult { name } => write!(
                formatter,
                "no pending call is named `{name}`, so the tool result matches nothing"
            ),
            Self::TooManyCacheBreakpoints { count, max } => write!(
                formatter,
                "the request names {count} cache breakpoints and at most {max} can be \
                 honoured; the boundaries come from the context compiler, not from a \
                 per-turn guess"
            ),
            Self::CacheBreakpointOutOfRange { index, messages } => write!(
                formatter,
                "cache breakpoint {index} names a message the request does not have: \
                 it carries {messages}"
            ),
            Self::CacheBreakpointUnplaceable { index } => write!(
                formatter,
                "cache breakpoint {index} names a message whose last emitted block is \
                 empty or absent, so no block can carry the marker"
            ),
            Self::OutputTooSmallForReasoning {
                max_output,
                minimum,
            } => write!(
                formatter,
                "an output limit of {max_output} tokens leaves no room for the \
                 {minimum}-token reasoning budget the effort setting asks for"
            ),
            Self::BadResponse { detail } => write!(formatter, "malformed response: {detail}"),
            Self::RateLimited {
                retry_after: Some(after),
            } => write!(
                formatter,
                "rate limited, retry after {} ms",
                after.as_millis()
            ),
            Self::RateLimited { retry_after: None } => {
                formatter.write_str("rate limited, no retry-after given")
            }
            Self::Server { status, message } => {
                write!(formatter, "provider failed with {status}: {message}")
            }
            Self::Refused { status, message } => {
                write!(formatter, "provider refused with {status}: {message}")
            }
            Self::Transport { message } => write!(formatter, "transport failed: {message}"),
            Self::Denied { code, message } => write!(formatter, "{code}: {message}"),
            Self::Net(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use crate::replen_errors::{ErrorClass, ErrorCode};
    use crate::replen_net::{IpClass, NetError};

    use super::{EXCERPT_LEN, Error, excerpt};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// One of every variant, so a test walks the set instead of naming it twice.
    fn every_variant() -> Vec<Error> {
        vec![
            Error::UnknownModel {
                provider: String::from("p"),
                model: String::from("m"),
            },
            Error::Unsupported {
                provider: String::from("p"),
                model: String::from("m"),
                feature: crate::replen_provider::capability::Feature::Tools,
            },
            Error::AmbiguousToolResult {
                name: String::from("repl"),
                calls: 2,
            },
            Error::UnresolvedToolResult {
                name: String::from("repl"),
            },
            Error::TooManyCacheBreakpoints { count: 5, max: 4 },
            Error::CacheBreakpointOutOfRange {
                index: 3,
                messages: 2,
            },
            Error::CacheBreakpointUnplaceable { index: 1 },
            Error::OutputTooSmallForReasoning {
                max_output: 512,
                minimum: 1_024,
            },
            Error::bad_response("x"),
            Error::RateLimited { retry_after: None },
            Error::Server {
                status: 500,
                message: String::from("x"),
            },
            Error::Refused {
                status: 400,
                message: String::from("x"),
            },
            Error::Refused {
                status: 401,
                message: String::from("x"),
            },
            Error::Transport {
                message: String::from("x"),
            },
            Error::Denied {
                code: ErrorCode::PermissionDenied,
                message: String::from("model.call refused"),
            },
            // One instance is enough for the `Error` census; the mapping of every
            // `replen_net` shape has its own pinning test below.
            Error::Net(crate::replen_net::NetError::NetworkOff),
        ]
    }

    #[test]
    fn the_retryable_flag_is_the_class_the_document_gives_the_code() -> Fallible {
        // The flag is read from the code's class rather than decided a second time
        // here, and this is what would go red if a second decision came back: the
        // two answers would disagree on `provider.bad_response`, which the document
        // makes retryable and a hand-written list of "transient" variants did not.
        for error in every_variant() {
            let code = error.code();
            assert_eq!(
                error.retryable(),
                code.class() == ErrorClass::Retryable,
                "`{code}` says retryable={} and its class is `{}`",
                error.retryable(),
                code.class()
            );
        }
        Ok(())
    }

    /// Every `NetError` variant, as one list: the pattern that recognizes it,
    /// the sample the test exercises, and the typed code the provider mapping
    /// must give it.
    ///
    /// The macro expands the patterns into an exhaustive `match`, so a variant
    /// added to `replen-net` is an E0004 here until it has a row - and a row *is* a
    /// sample, so a decided arm cannot go unexercised. The earlier version kept
    /// the samples in a second array; a variant added to the decision match but
    /// not the array was a decision nothing tested.
    macro_rules! net_error_rows {
        ($(
            $pattern:pat => ($sample:expr, $code:expr, $retryable:expr $(,)?)
        ),+ $(,)?) => {
            fn net_rows() -> Vec<(NetError, ErrorCode, bool)> {
                vec![$(($sample, $code, $retryable)),+]
            }

            fn net_variant_name(error: &NetError) -> &'static str {
                match error {
                    $($pattern => stringify!($pattern),)+
                }
            }
        };
    }

    net_error_rows! {
        NetError::NetworkOff => (NetError::NetworkOff, ErrorCode::NetBlocked, false),
        NetError::SchemeDenied { .. } => (
            NetError::SchemeDenied {
                scheme: String::from("ftp"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::HostDenied { .. } => (
            NetError::HostDenied {
                host: String::from("example.test"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::PortDenied { .. } => (
            NetError::PortDenied {
                host: String::from("example.test"),
                port: 8_080,
                allowed: 443,
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::PathDenied { .. } => (
            NetError::PathDenied {
                host: String::from("example.test"),
                path: String::from("/v1/chat/completions"),
                prefix: String::from("/v1"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::MethodDenied { .. } => (
            NetError::MethodDenied {
                method: String::from("GET"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::UserInfoDenied { .. } => (
            NetError::UserInfoDenied {
                host: String::from("example.test"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::Malformed { .. } => (
            NetError::Malformed {
                target: String::from("https://example.test"),
                reason: String::from("the host is empty"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::AddressDenied { .. } => (
            NetError::AddressDenied {
                host: String::from("example.test"),
                address: std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1)),
                class: IpClass::Private,
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::DnsFailed { .. } => (
            NetError::DnsFailed {
                host: String::from("example.test"),
                message: String::from("no such name"),
            },
            ErrorCode::NetDnsFailed,
            true,
        ),
        NetError::Timeout { .. } => (
            NetError::Timeout {
                host: String::from("example.test"),
                limit_ms: 30_000,
            },
            ErrorCode::NetTimeout,
            true,
        ),
        NetError::RequestTooLarge { .. } => (
            NetError::RequestTooLarge {
                limit: 1_048_576,
                size: 2_097_152,
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::ResponseTooLarge { .. } => (
            NetError::ResponseTooLarge {
                host: String::from("example.test"),
                limit: 1_048_576,
                read: 1_200_000,
                path: std::path::PathBuf::from("/tmp/body-0.bin"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::BodyCarriesCredential { .. } => (
            NetError::BodyCarriesCredential {
                host: String::from("example.test"),
            },
            ErrorCode::NetBodyRefused,
            false,
        ),
        NetError::TooManyRedirects { .. } => (
            NetError::TooManyRedirects { limit: 4 },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::RedirectWithoutLocation { .. } => (
            NetError::RedirectWithoutLocation {
                status: 302,
                host: String::from("example.test"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        // A connection reset, a refusal or a TLS failure: the bytes never
        // arrived, the same transient class as `Error::Transport`.
        NetError::Transport { .. } => (
            NetError::Transport {
                host: String::from("example.test"),
                message: String::from("connection reset"),
            },
            ErrorCode::ProviderTransport,
            true,
        ),
        // A full disk is local and needs a person; retrying the provider call
        // would spend tokens without fixing it.
        NetError::Artifact { .. } => (
            NetError::Artifact {
                path: std::path::PathBuf::from("/tmp/body-0.bin"),
                message: String::from("no space left on device"),
            },
            ErrorCode::InternalUnexpected,
            false,
        ),
        NetError::ProxyNotLoopback { .. } => (
            NetError::ProxyNotLoopback {
                host: String::from("proxy.example.test"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
        NetError::BadMode { .. } => (
            NetError::BadMode {
                text: String::from("sometimes"),
            },
            ErrorCode::NetBlocked,
            false,
        ),
    }

    #[test]
    fn every_net_error_variant_is_mapped_into_the_closed_set() -> Fallible {
        let rows = net_rows();
        let mut names: Vec<&'static str> = Vec::new();
        for (sample, code, retryable) in &rows {
            // One row per variant: two rows sampling the same one would leave
            // the variant the copy-paste dropped with no sample at all.
            let name = net_variant_name(sample);
            assert!(
                !names.contains(&name),
                "two rows sample the same variant `{name}`"
            );
            names.push(name);
            let wrapped = Error::Net(sample.clone());
            assert_eq!(wrapped.code(), *code, "{wrapped:?}");
            assert_eq!(wrapped.retryable(), *retryable, "{wrapped:?}");
            // `retryable` is the class of the code, not a second flag beside it.
            assert_eq!(
                wrapped.retryable(),
                code.class() == ErrorClass::Retryable,
                "{wrapped:?}"
            );
        }
        Ok(())
    }

    /// The variant name of an error, for the census below.
    ///
    /// Exhaustive by construction: adding a variant to [`Error`] without an arm
    /// here does not compile, which is what makes the census a census rather than
    /// a second hand-kept list.
    fn variant_name(error: &Error) -> &'static str {
        match error {
            Error::UnknownModel { .. } => "UnknownModel",
            Error::Unsupported { .. } => "Unsupported",
            Error::AmbiguousToolResult { .. } => "AmbiguousToolResult",
            Error::UnresolvedToolResult { .. } => "UnresolvedToolResult",
            Error::TooManyCacheBreakpoints { .. } => "TooManyCacheBreakpoints",
            Error::CacheBreakpointOutOfRange { .. } => "CacheBreakpointOutOfRange",
            Error::CacheBreakpointUnplaceable { .. } => "CacheBreakpointUnplaceable",
            Error::OutputTooSmallForReasoning { .. } => "OutputTooSmallForReasoning",
            Error::BadResponse { .. } => "BadResponse",
            Error::RateLimited { .. } => "RateLimited",
            Error::Server { .. } => "Server",
            Error::Refused { .. } => "Refused",
            Error::Transport { .. } => "Transport",
            Error::Denied { .. } => "Denied",
            Error::Net(..) => "Net",
        }
    }

    /// The variant names declared in the `Error` enum body, read from the source.
    ///
    /// `every_variant()` is hand-maintained, and a variant missing from it is
    /// invisible to both tests above: they walk the list, not the enum. The enum's
    /// own source is the only complete census, and this repository already reads a
    /// document rather than restating it, so it reads the source here too. A
    /// variant is a line at the enum body's indentation that starts with an
    /// uppercase letter; a doc comment starts with `/` and a field is indented
    /// further, so nothing else in the body matches.
    fn declared_variants() -> Vec<&'static str> {
        let source = include_str!("error.rs");
        let Some((_, body)) = source.split_once("pub enum Error {") else {
            return Vec::new();
        };
        let body = body.split_once("\n}").map_or(body, |(body, _)| body);
        body.lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|line| line.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
            .map(|line| {
                let end = line
                    .find(|character: char| {
                        !(character.is_ascii_alphanumeric() || character == '_')
                    })
                    .unwrap_or(line.len());
                &line[..end]
            })
            .collect()
    }

    #[test]
    fn every_variant_the_enum_declares_is_in_the_fixture() {
        // The census the second review asked for: `every_variant()` is a hand-kept
        // list, so a variant added later would escape every test in this file. The
        // enum's own source is read, and every name it declares has to be covered
        // by an entry in `every_variant()`.
        let declared = declared_variants();
        assert!(
            !declared.is_empty(),
            "the `Error` enum body was not found in this file's source"
        );
        let mut covered: Vec<&str> = every_variant().iter().map(variant_name).collect();
        covered.sort_unstable();
        covered.dedup();
        for name in &declared {
            assert!(
                covered.contains(name),
                "`{name}` is declared in the enum and has no entry in `every_variant`, so \
                 no test in this file walks it"
            );
        }
        assert_eq!(
            covered.len(),
            declared.len(),
            "`every_variant` names a variant the enum does not declare: {covered:?} against \
             {declared:?}"
        );
    }

    #[test]
    fn an_excerpt_is_bounded_and_says_so() -> Fallible {
        let long = "x".repeat(EXCERPT_LEN + 50);
        let cut = excerpt(&long);
        assert!(cut.ends_with("..."), "a cut excerpt must say it was cut");
        assert_eq!(cut.chars().count(), EXCERPT_LEN + 3);
        assert_eq!(excerpt("short"), "short");
        Ok(())
    }

    #[test]
    fn an_excerpt_cuts_on_a_character_boundary() -> Fallible {
        // A multi-byte character straddling the limit must be dropped whole,
        // not split into invalid UTF-8. The escape keeps the source ASCII.
        let text = format!("{}\u{e9}", "x".repeat(EXCERPT_LEN));
        let cut = excerpt(&text);
        assert!(cut.ends_with("..."), "the cut says so: {cut}");
        assert_eq!(cut.chars().count(), EXCERPT_LEN + 3);
        assert!(
            !cut.contains('\u{e9}'),
            "the straddling character was split"
        );
        Ok(())
    }

    #[test]
    fn only_transient_failures_are_retryable() -> Fallible {
        assert!(Error::RateLimited { retry_after: None }.retryable());
        assert!(
            Error::Server {
                status: 503,
                message: String::new()
            }
            .retryable()
        );
        assert!(
            Error::Transport {
                message: String::from("timed out")
            }
            .retryable()
        );
        // The document gives `provider.bad_response` one retry, so a malformed body
        // is retryable here too. A 400 and a rejected credential are not.
        assert!(Error::bad_response("x").retryable());
        assert!(
            !Error::Refused {
                status: 400,
                message: String::new()
            }
            .retryable()
        );
        assert!(
            !Error::Refused {
                status: 401,
                message: String::new()
            }
            .retryable()
        );
        Ok(())
    }
}
