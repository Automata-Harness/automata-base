//! The closed set of codes.
//!
//! [`ErrorCode`] is an enum, so a code that is not a row of `docs/errors.md`
//! cannot be constructed, let alone emitted. That is the structural half of the
//! document's first rule: "an error that does not map to a code maps to
//! `internal.unexpected` with a correlation id, and that is a bug to file, not a
//! code to add quietly." A spelling that is not in the enum reaches
//! [`ErrorCode::parse`] as `None`, and the caller's only honest answer is
//! `InternalUnexpected`.
//!
//! Each code answers three questions, and each answer is a function of the
//! variant rather than a field somebody filled in:
//!
//! - [`ErrorCode::class`] - may the same call succeed later? One answer, never two.
//! - [`ErrorCode::category`] - which group of `docs/errors.md` is it in?
//! - [`ErrorCode::as_str`] - what is the stable spelling the model branches on?
//!
//! The fourth - what to do next - is not here: it is a sentence, it belongs with
//! the reader who needs it, and [`crate::replen_errors::Catalog`] holds it.

use core::fmt;

use crate::replen_errors::category::Category;
use crate::replen_errors::class::ErrorClass;

/// Every code a refusal can carry.
///
/// The variants are the rows of `docs/errors.md`, in the document's order. A
/// test reads the document and asserts that the set, the spelling and the class
/// of every variant agree with it, which is what makes "adding a code is a change
/// there first, then in code, then in a test" true rather than aspirational.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorCode {
    /// A policy refused the action.
    PermissionDenied,
    /// The decision was `ask` and no answer arrived before the timeout.
    PermissionAskTimeout,
    /// A grant that allowed the call has expired.
    PermissionGrantExpired,
    /// The path resolves outside the workspace root.
    PathOutsideWorkspace,
    /// The path does not exist under the workspace root.
    PathNotFound,
    /// The path is malformed, or cannot be resolved.
    PathInvalid,
    /// The landlock ruleset could not be applied.
    SandboxLandlockFailed,
    /// The named sandbox profile does not exist.
    SandboxProfileMissing,
    /// No sandbox backend on this platform can enforce the profile.
    SandboxBackendUnavailable,
    /// The session's kernel is not running.
    KernelNotRunning,
    /// The kernel crashed.
    KernelCrashed,
    /// The call outlived the cell's deadline.
    KernelTimeout,
    /// A snapshot could not be taken.
    KernelSnapshotFailed,
    /// The kernel answered a cell with an error instead of a result.
    KernelFailed,
    /// The session's older per-run logs could not be swept.
    SessionCollectFailed,
    /// The capability is not one this host declares.
    ToolUnknown,
    /// The capability was removed or moved to a canonical replacement.
    ToolRemoved,
    /// An argument is missing, unexpected, or the wrong type.
    ToolInvalidArgument,
    /// The capability ran and failed.
    ToolFailed,
    /// The call was cancelled before it finished.
    ToolCancelled,
    /// The network policy refused the host.
    NetBlocked,
    /// A delivered response body carried a registered credential.
    NetBodyRefused,
    /// The host name did not resolve.
    NetDnsFailed,
    /// The request did not complete within the deadline.
    NetTimeout,
    /// No source held a credential for the provider.
    SecretMissing,
    /// The credential file could not be read.
    SecretUnreadable,
    /// The credentials file is readable by others.
    SecretPermissionMode,
    /// The provider rejected the credential.
    ProviderAuthFailed,
    /// The provider rate-limited the call.
    ProviderRateLimited,
    /// The request exceeded the model's context window.
    ProviderContextOverflow,
    /// The provider returned a response the adapter could not parse.
    ProviderBadResponse,
    /// The provider did not answer within the deadline.
    ProviderTimeout,
    /// The provider refused the request with a status that is not a rate limit.
    ProviderRefused,
    /// The provider failed with a server error.
    ProviderServer,
    /// The transport failed before a response was read.
    ProviderTransport,
    /// The provider is not in the catalogue this build was told to use.
    ProviderNotAdmitted,
    /// The provider has no capability record for the model.
    ProviderUnknownModel,
    /// The model does not declare the capability the request needs.
    ProviderUnsupportedCapability,
    /// A checkout artifact is not accepted, or the request's window closed.
    TrustNotAccepted,
    /// The run's budget is spent.
    BudgetExhausted,
    /// The call's reservation exceeded what is left of the budget.
    BudgetReservationDenied,
    /// The document does not fit its schema.
    SchemaInvalid,
    /// The workspace's configuration layers could not be resolved.
    ConfigInvalid,
    /// The proposal was written against a state that has moved.
    StateConflict,
    /// The transition is not allowed from the current state.
    StateInvalidTransition,
    /// A gate step failed.
    GateFailed,
    /// The gate could not run because a required tool is missing.
    GateCannotRun,
    /// The git policy refused the operation.
    GitRefused,
    /// The merge produced a textual conflict.
    GitConflict,
    /// The MCP server did not answer.
    McpServerUnavailable,
    /// The MCP server returned an error.
    McpToolError,
    /// The harness failed in a way that is not the call's fault.
    InternalUnexpected,
    /// The frame is not a JSON-RPC message.
    ProtocolMalformedFrame,
    /// The frame exceeded the size limit.
    ProtocolFrameTooLarge,
    /// The message is not a request.
    ProtocolInvalidRequest,
    /// `session.create` named an agent this build does not declare.
    ProtocolUnknownAgent,
    /// The message carried a field the protocol does not define.
    ProtocolUnknownField,
    /// The method is not one this daemon serves.
    ProtocolUnknownMethod,
    /// The params do not fit the method's schema.
    ProtocolInvalidParams,
    /// The client and the daemon speak different protocol versions.
    ProtocolVersionMismatch,
    /// The client called a method before `hello`.
    ProtocolHandshakeRequired,
    /// The method is in the protocol and not implemented by this daemon yet.
    ProtocolUnsupportedMethod,
    /// The session id is not one this daemon holds.
    ProtocolUnknownSession,
}

impl ErrorCode {
    /// Every code, in the order `docs/errors.md` lists them.
    ///
    /// A test walks this rather than naming the set a second time, and the
    /// document test walks it too, so a variant that is not a row and a row that
    /// is not a variant are both red. The count is this constant's length and
    /// nowhere else: `Catalog::ENTRIES` is declared against it, and a test reads
    /// the enum's own source to prove no variant was left out of it.
    pub const ALL: [Self; 63] = [
        Self::PermissionDenied,
        Self::PermissionAskTimeout,
        Self::PermissionGrantExpired,
        Self::PathOutsideWorkspace,
        Self::PathNotFound,
        Self::PathInvalid,
        Self::SandboxLandlockFailed,
        Self::SandboxProfileMissing,
        Self::SandboxBackendUnavailable,
        Self::KernelNotRunning,
        Self::KernelCrashed,
        Self::KernelTimeout,
        Self::KernelSnapshotFailed,
        Self::KernelFailed,
        Self::SessionCollectFailed,
        Self::ToolUnknown,
        Self::ToolRemoved,
        Self::ToolInvalidArgument,
        Self::ToolFailed,
        Self::ToolCancelled,
        Self::NetBlocked,
        Self::NetBodyRefused,
        Self::NetDnsFailed,
        Self::NetTimeout,
        Self::SecretMissing,
        Self::SecretUnreadable,
        Self::SecretPermissionMode,
        Self::ProviderAuthFailed,
        Self::ProviderRateLimited,
        Self::ProviderContextOverflow,
        Self::ProviderBadResponse,
        Self::ProviderTimeout,
        Self::ProviderRefused,
        Self::ProviderServer,
        Self::ProviderTransport,
        Self::ProviderNotAdmitted,
        Self::ProviderUnknownModel,
        Self::ProviderUnsupportedCapability,
        Self::TrustNotAccepted,
        Self::BudgetExhausted,
        Self::BudgetReservationDenied,
        Self::SchemaInvalid,
        Self::ConfigInvalid,
        Self::StateConflict,
        Self::StateInvalidTransition,
        Self::GateFailed,
        Self::GateCannotRun,
        Self::GitRefused,
        Self::GitConflict,
        Self::McpServerUnavailable,
        Self::McpToolError,
        Self::InternalUnexpected,
        Self::ProtocolMalformedFrame,
        Self::ProtocolFrameTooLarge,
        Self::ProtocolInvalidRequest,
        Self::ProtocolUnknownAgent,
        Self::ProtocolUnknownField,
        Self::ProtocolUnknownMethod,
        Self::ProtocolInvalidParams,
        Self::ProtocolVersionMismatch,
        Self::ProtocolHandshakeRequired,
        Self::ProtocolUnsupportedMethod,
        Self::ProtocolUnknownSession,
    ];

    /// The stable spelling a model branches on.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PermissionDenied => "permission.denied",
            Self::PermissionAskTimeout => "permission.ask_timeout",
            Self::PermissionGrantExpired => "permission.grant_expired",
            Self::PathOutsideWorkspace => "path.outside_workspace",
            Self::PathNotFound => "path.not_found",
            Self::PathInvalid => "path.invalid",
            Self::SandboxLandlockFailed => "sandbox.landlock_failed",
            Self::SandboxProfileMissing => "sandbox.profile_missing",
            Self::SandboxBackendUnavailable => "sandbox.backend_unavailable",
            Self::KernelNotRunning => "kernel.not_running",
            Self::KernelCrashed => "kernel.crashed",
            Self::KernelTimeout => "kernel.timeout",
            Self::KernelSnapshotFailed => "kernel.snapshot_failed",
            Self::KernelFailed => "kernel.failed",
            Self::SessionCollectFailed => "session.collect_failed",
            Self::ToolUnknown => "tool.unknown",
            Self::ToolRemoved => "tool.removed",
            Self::ToolInvalidArgument => "tool.invalid_argument",
            Self::ToolFailed => "tool.failed",
            Self::ToolCancelled => "tool.cancelled",
            Self::NetBlocked => "net.blocked",
            Self::NetBodyRefused => "net.body_refused",
            Self::NetDnsFailed => "net.dns_failed",
            Self::NetTimeout => "net.timeout",
            Self::SecretMissing => "secret.missing",
            Self::SecretUnreadable => "secret.unreadable",
            Self::SecretPermissionMode => "secret.permission_mode",
            Self::ProviderAuthFailed => "provider.auth_failed",
            Self::ProviderRateLimited => "provider.rate_limited",
            Self::ProviderContextOverflow => "provider.context_overflow",
            Self::ProviderBadResponse => "provider.bad_response",
            Self::ProviderTimeout => "provider.timeout",
            Self::ProviderRefused => "provider.refused",
            Self::ProviderServer => "provider.server",
            Self::ProviderTransport => "provider.transport",
            Self::ProviderNotAdmitted => "provider.not_admitted",
            Self::ProviderUnknownModel => "provider.unknown_model",
            Self::ProviderUnsupportedCapability => "provider.unsupported_capability",
            Self::TrustNotAccepted => "trust.not_accepted",
            Self::BudgetExhausted => "budget.exhausted",
            Self::BudgetReservationDenied => "budget.reservation_denied",
            Self::SchemaInvalid => "schema.invalid",
            Self::ConfigInvalid => "config.invalid",
            Self::StateConflict => "state.conflict",
            Self::StateInvalidTransition => "state.invalid_transition",
            Self::GateFailed => "gate.failed",
            Self::GateCannotRun => "gate.cannot_run",
            Self::GitRefused => "git.refused",
            Self::GitConflict => "git.conflict",
            Self::McpServerUnavailable => "mcp.server_unavailable",
            Self::McpToolError => "mcp.tool_error",
            Self::InternalUnexpected => "internal.unexpected",
            Self::ProtocolMalformedFrame => "protocol.malformed_frame",
            Self::ProtocolFrameTooLarge => "protocol.frame_too_large",
            Self::ProtocolInvalidRequest => "protocol.invalid_request",
            Self::ProtocolUnknownAgent => "protocol.unknown_agent",
            Self::ProtocolUnknownField => "protocol.unknown_field",
            Self::ProtocolUnknownMethod => "protocol.unknown_method",
            Self::ProtocolInvalidParams => "protocol.invalid_params",
            Self::ProtocolVersionMismatch => "protocol.version_mismatch",
            Self::ProtocolHandshakeRequired => "protocol.handshake_required",
            Self::ProtocolUnsupportedMethod => "protocol.unsupported_method",
            Self::ProtocolUnknownSession => "protocol.unknown_session",
        }
    }

    /// The class `docs/errors.md` gives this code.
    ///
    /// One arm per variant, so a code cannot be in two classes at once and a new
    /// variant does not compile until somebody decides.
    #[must_use]
    pub const fn class(self) -> ErrorClass {
        match self {
            Self::PermissionDenied
            | Self::PermissionAskTimeout
            | Self::PermissionGrantExpired
            | Self::PathOutsideWorkspace
            | Self::PathNotFound
            | Self::PathInvalid
            | Self::SandboxLandlockFailed
            | Self::SandboxProfileMissing
            | Self::SandboxBackendUnavailable
            | Self::KernelSnapshotFailed
            | Self::KernelFailed
            | Self::ToolUnknown
            | Self::ToolRemoved
            | Self::ToolInvalidArgument
            | Self::ToolFailed
            | Self::ToolCancelled
            | Self::NetBlocked
            | Self::NetBodyRefused
            | Self::ProviderContextOverflow
            | Self::ProviderRefused
            | Self::ProviderUnsupportedCapability
            | Self::BudgetReservationDenied
            | Self::SchemaInvalid
            | Self::StateConflict
            | Self::StateInvalidTransition
            | Self::GateFailed
            | Self::GitRefused
            | Self::McpToolError
            | Self::ProtocolMalformedFrame
            | Self::ProtocolFrameTooLarge
            | Self::ProtocolInvalidRequest
            | Self::ProtocolUnknownAgent
            | Self::ProtocolUnknownField
            | Self::ProtocolUnknownMethod
            | Self::ProtocolInvalidParams
            | Self::ProtocolVersionMismatch
            | Self::ProtocolHandshakeRequired
            | Self::ProtocolUnsupportedMethod
            | Self::ProtocolUnknownSession => ErrorClass::Terminal,
            Self::KernelNotRunning
            | Self::KernelCrashed
            | Self::KernelTimeout
            | Self::NetDnsFailed
            | Self::NetTimeout
            | Self::ProviderRateLimited
            | Self::ProviderBadResponse
            | Self::ProviderTimeout
            | Self::ProviderServer
            | Self::ProviderTransport
            | Self::McpServerUnavailable => ErrorClass::Retryable,
            Self::SecretMissing
            | Self::SecretUnreadable
            | Self::SecretPermissionMode
            | Self::ProviderAuthFailed
            | Self::ProviderNotAdmitted
            | Self::ProviderUnknownModel
            | Self::TrustNotAccepted
            | Self::BudgetExhausted
            | Self::GateCannotRun
            | Self::GitConflict
            | Self::SessionCollectFailed
            | Self::ConfigInvalid
            | Self::InternalUnexpected => ErrorClass::NeedsHuman,
        }
    }

    /// The group of `docs/errors.md` this code sits under.
    #[must_use]
    pub const fn category(self) -> Category {
        match self {
            Self::PermissionDenied | Self::PermissionAskTimeout | Self::PermissionGrantExpired => {
                Category::Permission
            }
            Self::PathOutsideWorkspace | Self::PathNotFound | Self::PathInvalid => Category::Path,
            Self::SandboxLandlockFailed
            | Self::SandboxProfileMissing
            | Self::SandboxBackendUnavailable => Category::Sandbox,
            Self::KernelNotRunning
            | Self::KernelCrashed
            | Self::KernelTimeout
            | Self::KernelSnapshotFailed
            | Self::KernelFailed => Category::Kernel,
            Self::SessionCollectFailed => Category::Session,
            Self::ToolUnknown
            | Self::ToolRemoved
            | Self::ToolInvalidArgument
            | Self::ToolFailed
            | Self::ToolCancelled => Category::Tool,
            Self::NetBlocked | Self::NetBodyRefused | Self::NetDnsFailed | Self::NetTimeout => {
                Category::Net
            }
            Self::SecretMissing | Self::SecretUnreadable | Self::SecretPermissionMode => {
                Category::Secret
            }
            Self::ProviderAuthFailed
            | Self::ProviderRateLimited
            | Self::ProviderContextOverflow
            | Self::ProviderBadResponse
            | Self::ProviderTimeout
            | Self::ProviderRefused
            | Self::ProviderServer
            | Self::ProviderTransport
            | Self::ProviderNotAdmitted
            | Self::ProviderUnknownModel
            | Self::ProviderUnsupportedCapability => Category::Provider,
            Self::TrustNotAccepted => Category::Trust,
            Self::BudgetExhausted | Self::BudgetReservationDenied => Category::Budget,
            Self::SchemaInvalid => Category::Schema,
            Self::ConfigInvalid => Category::Config,
            Self::StateConflict | Self::StateInvalidTransition => Category::State,
            Self::GateFailed | Self::GateCannotRun => Category::Gate,
            Self::GitRefused | Self::GitConflict => Category::Git,
            Self::McpServerUnavailable | Self::McpToolError => Category::Mcp,
            Self::ProtocolMalformedFrame
            | Self::ProtocolFrameTooLarge
            | Self::ProtocolInvalidRequest
            | Self::ProtocolUnknownAgent
            | Self::ProtocolUnknownField
            | Self::ProtocolUnknownMethod
            | Self::ProtocolInvalidParams
            | Self::ProtocolVersionMismatch
            | Self::ProtocolHandshakeRequired
            | Self::ProtocolUnsupportedMethod
            | Self::ProtocolUnknownSession => Category::Protocol,
            Self::InternalUnexpected => Category::Internal,
        }
    }

    /// Whether the same call may succeed later, from the code's class.
    #[must_use]
    pub const fn retryable(self) -> bool {
        self.class().retryable()
    }

    /// The code a spelling names, when it names one.
    ///
    /// `None` is the answer for a spelling that is not a row of
    /// `docs/errors.md`, and the document's first rule says what to do with it:
    /// report [`ErrorCode::InternalUnexpected`] and file the bug. Returning a
    /// guess here would be the quiet code the rule forbids.
    #[must_use]
    pub fn parse(spelling: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|code| code.as_str() == spelling)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for ErrorCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ErrorCode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let spelling = String::deserialize(deserializer)?;
        Self::parse(&spelling).ok_or_else(|| {
            serde::de::Error::custom(format!("`{spelling}` is not a code in docs/errors.md"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_set_is_closed_and_the_spellings_are_unique() {
        let mut spellings: Vec<&str> = ErrorCode::ALL.iter().map(|code| code.as_str()).collect();
        let count = ErrorCode::ALL.len();
        assert_eq!(spellings.len(), count);
        spellings.sort_unstable();
        spellings.dedup();
        assert_eq!(
            spellings.len(),
            count,
            "two variants share a spelling, so `parse` is ambiguous"
        );
    }

    #[test]
    fn every_spelling_round_trips_through_parse() {
        for code in ErrorCode::ALL {
            assert_eq!(ErrorCode::parse(code.as_str()), Some(code), "{code}");
            assert_eq!(code.to_string(), code.as_str());
        }
        assert_eq!(ErrorCode::parse("tool.nope"), None);
        assert_eq!(ErrorCode::parse(""), None);
    }

    #[test]
    fn every_variant_the_enum_declares_is_in_all() {
        // `ALL` is hand-maintained, and a variant missing from it is invisible at
        // runtime: `parse`, the document test, `every_code_has_a_hint` and
        // `Catalog::entry` all walk `ALL`, so nothing in the crate would notice a
        // variant that the match arms know and the list forgot. The enum's own
        // source is the only complete census, and this repository already reads a
        // document rather than restating it (`tests/document.rs`), so the source
        // is read here too.
        let declared = variants_in(include_str!("code.rs"));
        assert_eq!(
            declared.len(),
            ErrorCode::ALL.len(),
            "the enum declares {} variants and `ALL` lists {}; a variant missing \
             from `ALL` is invisible to `parse`, to the document test and to the \
             catalogue",
            declared.len(),
            ErrorCode::ALL.len()
        );
        for name in declared {
            let expected = snake_case(name);
            assert!(
                ErrorCode::ALL
                    .iter()
                    .any(|code| code.as_str().replace('.', "_") == expected),
                "`{name}` is declared in the enum and has no entry in `ALL`"
            );
        }
    }

    /// `PermissionAskTimeout` -> `permission_ask_timeout`, the name every variant
    /// here is spelled by, so a declared variant can be matched to its spelling.
    fn snake_case(name: &str) -> String {
        let mut text = String::new();
        for (index, character) in name.char_indices() {
            if character.is_ascii_uppercase() {
                if index > 0 {
                    text.push('_');
                }
                text.push(character.to_ascii_lowercase());
            } else {
                text.push(character);
            }
        }
        text
    }

    /// The variant names declared in the `ErrorCode` enum body, from the source.
    ///
    /// A doc comment and a blank line are skipped; a variant is one line at the
    /// enum body's indentation that ends with a comma and starts with an
    /// uppercase letter. Nothing else in this file is shaped that way, and the
    /// count assertion below is what would notice if something were.
    fn variants_in(source: &str) -> Vec<&str> {
        let Some((_, body)) = source.split_once("pub enum ErrorCode {") else {
            return Vec::new();
        };
        let body = body.split_once("\n}").map_or(body, |(body, _)| body);
        body.lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter_map(|line| line.strip_suffix(','))
            .filter(|name| name.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
            .collect()
    }

    #[test]
    fn a_code_has_exactly_one_class_and_the_wire_carries_it() {
        // `retryable` is `class == Retryable`, so an assertion about the two
        // accessors would compare a function with itself and pass for any
        // implementation of `class`. What is asserted here is the shape the
        // surfaces read: the serde form of a code is its spelling and nothing
        // else, so a flag cannot be stored beside it, and the one place the
        // question is answered is `ErrorClass::retryable`. `replen-bridge` asserts
        // the same property over the catalogue capability's projection, which is
        // the JSON a model reads.
        for code in ErrorCode::ALL {
            let wire = serde_json::to_value(code).unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(
                wire,
                serde_json::Value::String(code.as_str().to_owned()),
                "`{code}` serialises as something other than its spelling"
            );
        }
        let retryable: Vec<&str> = ErrorClass::ALL
            .iter()
            .filter(|class| class.retryable())
            .map(|class| class.as_str())
            .collect();
        assert_eq!(retryable, ["retryable"], "one class retries, and only one");
    }

    #[test]
    fn every_category_owns_at_least_one_code() {
        for category in Category::ALL {
            assert!(
                ErrorCode::ALL
                    .iter()
                    .any(|code| code.category() == category),
                "`{category}` groups no code, so its heading in docs/errors.md is empty"
            );
        }
    }

    #[test]
    fn a_codes_namespace_is_its_category() {
        for code in ErrorCode::ALL {
            let spelling = code.as_str();
            let namespace = spelling.split_once('.').map(|(namespace, _)| namespace);
            assert_eq!(
                namespace,
                Some(code.category().as_str()),
                "`{spelling}` is filed under `{}`",
                code.category()
            );
        }
    }
}
