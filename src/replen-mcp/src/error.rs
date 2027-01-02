//! The typed refusals the client produces.
//!
//! Every variant carries the server it came from, because the only question a
//! caller has after a refusal is *which* server, and every variant that concerns
//! one tool carries the tool as well. That is what makes "a denied call is typed
//! and names the server and the capability" a property of the type rather than a
//! property of a sentence: a variant with no server field cannot be constructed.
//!
//! # The codes come from `docs/errors.md`
//!
//! [`McpError::code`] returns an [`ErrorCode`], so a surface that renders a
//! refusal renders the same code a capability refusal carries, and the model
//! branches on the code rather than on English. `mcp.call`'s permission refusal
//! is `permission.denied`; an unanswered `ask` is `permission.ask_timeout`; a
//! server that stopped answering is `mcp.server_unavailable`; an error the
//! server itself returned is `mcp.tool_error`.
//!
//! # What a refusal never carries
//!
//! No secret. A credential is resolved by [`crate::replen_mcp::SecretBroker`] and lives only
//! inside the header the transport writes; a refusal names the *key* that could
//! not be resolved ([`McpError::SecretMissing`]) and never a value, and no
//! variant has a field a value could be put in.

use core::fmt;

use crate::replen_errors::ErrorCode;

/// Why the client refused, or why a call failed.
#[derive(Debug)]
pub enum McpError {
    /// The policy refused the call.
    ///
    /// `reason` names the rule's origin - the class default, a rule or a grant -
    /// and never the resource's contents.
    Denied {
        /// The server whose tool was asked for.
        server: String,
        /// The tool.
        tool: String,
        /// What the policy said, in one clause.
        reason: String,
    },
    /// The decision was `ask` and nobody could answer it.
    NeedsConsent {
        /// The server whose tool was asked for.
        server: String,
        /// The tool.
        tool: String,
    },
    /// The server is not in the catalog this client holds.
    UnknownServer {
        /// The server that was named.
        server: String,
    },
    /// The tool is not in the index, so its schema was never loaded.
    UnknownTool {
        /// The server that was asked.
        server: String,
        /// The tool that was named.
        tool: String,
    },
    /// The server did not answer.
    Unavailable {
        /// The server.
        server: String,
        /// What failed, in one clause.
        reason: String,
    },
    /// A credential the server declared could not be resolved.
    ///
    /// The variant carries the key, never a value: a refusal that quoted the
    /// credential would be the leak the broker exists to prevent.
    SecretMissing {
        /// The server.
        server: String,
        /// The credential's key in the broker.
        key: String,
    },
    /// The frame is not a JSON-RPC message this client reads.
    Frame {
        /// The server.
        server: String,
        /// What was wrong with it.
        reason: String,
    },
    /// The frame exceeded the size limit.
    FrameTooLarge {
        /// The server.
        server: String,
        /// The limit the reader was given.
        limit: usize,
    },
    /// The server answered with a JSON-RPC error.
    Rpc {
        /// The server.
        server: String,
        /// The method that failed.
        method: String,
        /// The JSON-RPC code the server chose.
        code: i64,
        /// The server's message, which this crate does not rewrite.
        message: String,
    },
    /// The server's message is not the protocol this client speaks.
    Protocol {
        /// The server.
        server: String,
        /// What the protocol requires and what arrived.
        reason: String,
    },
    /// The exchange layer refused the request.
    ///
    /// The code is the exchange's: `replen-net` answers `net.blocked` for a host
    /// its policy does not allow, `net.timeout` for a deadline, and
    /// `net.body_refused` for a body carrying a registered credential.
    Exchange {
        /// The server.
        server: String,
        /// The code the exchange reported.
        code: ErrorCode,
        /// The exchange's reason, already redacted by it.
        reason: String,
    },
    /// The endpoint answered with a status that is not a protocol reply.
    Http {
        /// The server.
        server: String,
        /// The status the endpoint returned.
        status: u16,
    },
    /// A request was sent and no message came back.
    NoReply {
        /// The server.
        server: String,
    },
    /// The restart budget is spent.
    RestartExhausted {
        /// The server.
        server: String,
        /// How many restarts the budget allowed.
        attempts: u32,
    },
    /// The child process could not be started.
    Spawn {
        /// The program, as the spec named it.
        program: String,
        /// The operating system's reason.
        reason: String,
    },
    /// A transport or environment specification is refused.
    Config {
        /// The server, or the part of the spec that is wrong.
        subject: String,
        /// What is wrong with it.
        reason: String,
    },
}

impl McpError {
    /// The server this refusal is about.
    #[must_use]
    pub fn server(&self) -> &str {
        match self {
            Self::Denied { server, .. }
            | Self::NeedsConsent { server, .. }
            | Self::UnknownServer { server }
            | Self::UnknownTool { server, .. }
            | Self::Unavailable { server, .. }
            | Self::SecretMissing { server, .. }
            | Self::Frame { server, .. }
            | Self::FrameTooLarge { server, .. }
            | Self::Rpc { server, .. }
            | Self::Protocol { server, .. }
            | Self::Exchange { server, .. }
            | Self::Http { server, .. }
            | Self::NoReply { server }
            | Self::RestartExhausted { server, .. } => server,
            Self::Spawn { program, .. } => program,
            Self::Config { subject, .. } => subject,
        }
    }

    /// The tool this refusal is about, when it concerns one.
    #[must_use]
    pub fn tool(&self) -> Option<&str> {
        match self {
            Self::Denied { tool, .. }
            | Self::NeedsConsent { tool, .. }
            | Self::UnknownTool { tool, .. } => Some(tool),
            _ => None,
        }
    }

    /// The code from `docs/errors.md`.
    ///
    /// [`McpError::Config`] is `schema.invalid`, not `internal.unexpected`. A
    /// refused server spec - a profile that does not end with `--`, a `*`
    /// environment name, a credential over cleartext, a URL with no scheme - is a
    /// configuration the operator wrote and can fix, and `internal.unexpected`'s
    /// hint tells a model to file a bug against this tree.
    ///
    /// # The row does not fit perfectly, and this says so
    ///
    /// `schema.invalid`'s hint speaks of "the document" and "the line it is on",
    /// and an MCP server spec is a table in a configuration: it has a server name
    /// and a key, and no line. What does fit is the row's **class** - `terminal`,
    /// fix the named field, do not retry the same input - and the detail this
    /// variant returns, which names the subject and the violation. The honest fix
    /// is a `mcp.config_invalid` row with a hint of its own, and that is a change
    /// to `replen-errors`' closed set and to `docs/errors.md`, which X7.5b's scope
    /// does not claim; it is recorded as a suggestion rather than faked with a
    /// mapping that pretends the hint's words are this variant's.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::Denied { .. } => ErrorCode::PermissionDenied,
            Self::NeedsConsent { .. } => ErrorCode::PermissionAskTimeout,
            Self::UnknownServer { .. } | Self::UnknownTool { .. } => ErrorCode::ToolUnknown,
            Self::Unavailable { .. }
            | Self::NoReply { .. }
            | Self::RestartExhausted { .. }
            | Self::Http { .. }
            | Self::Spawn { .. } => ErrorCode::McpServerUnavailable,
            Self::SecretMissing { .. } => ErrorCode::SecretMissing,
            Self::Frame { .. } => ErrorCode::ProtocolMalformedFrame,
            Self::FrameTooLarge { .. } => ErrorCode::ProtocolFrameTooLarge,
            Self::Rpc { .. } => ErrorCode::McpToolError,
            Self::Protocol { .. } => ErrorCode::ProtocolInvalidRequest,
            Self::Exchange { code, .. } => *code,
            Self::Config { .. } => ErrorCode::SchemaInvalid,
        }
    }
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied {
                server,
                tool,
                reason,
            } => write!(
                f,
                "mcp server `{server}` refused `{tool}`: the policy denied it ({reason})"
            ),
            Self::NeedsConsent { server, tool } => write!(
                f,
                "mcp server `{server}` needs consent for `{tool}`: the policy answered \
                 `ask` and no client could answer it"
            ),
            Self::UnknownServer { server } => {
                write!(f, "no mcp server named `{server}` is configured")
            }
            Self::UnknownTool { server, tool } => write!(
                f,
                "mcp server `{server}` has no tool `{tool}` in the index; discover its \
                 tools before calling one"
            ),
            Self::Unavailable { server, reason } => {
                write!(f, "mcp server `{server}` is unavailable: {reason}")
            }
            Self::SecretMissing { server, key } => write!(
                f,
                "mcp server `{server}` declares the credential `{key}` and the secret \
                 broker could not resolve it"
            ),
            Self::Frame { server, reason } => {
                write!(
                    f,
                    "mcp server `{server}` sent a frame that is not JSON-RPC: {reason}"
                )
            }
            Self::FrameTooLarge { server, limit } => write!(
                f,
                "mcp server `{server}` sent a frame longer than {limit} bytes"
            ),
            Self::Rpc {
                server,
                method,
                code,
                message,
            } => write!(
                f,
                "mcp server `{server}` answered `{method}` with error {code}: {message}"
            ),
            Self::Protocol { server, reason } => {
                write!(f, "mcp server `{server}` broke the protocol: {reason}")
            }
            Self::Exchange {
                server,
                code,
                reason,
            } => write!(
                f,
                "the exchange for mcp server `{server}` refused the request ({code}): {reason}"
            ),
            Self::Http { server, status } => write!(
                f,
                "mcp server `{server}` answered with HTTP status {status}, not a protocol reply"
            ),
            Self::NoReply { server } => {
                write!(f, "mcp server `{server}` answered with no message")
            }
            Self::RestartExhausted { server, attempts } => write!(
                f,
                "mcp server `{server}` exhausted its restart budget of {attempts}"
            ),
            Self::Spawn { program, reason } => {
                write!(
                    f,
                    "the mcp child `{program}` could not be started: {reason}"
                )
            }
            Self::Config { subject, reason } => {
                write!(
                    f,
                    "the mcp configuration for `{subject}` is refused: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for McpError {}

#[cfg(test)]
mod tests {
    use crate::replen_errors::ErrorCode;

    use super::McpError;

    /// A refused configuration names the operator's fix, not a bug report.
    #[test]
    fn a_configuration_refusal_maps_to_a_code_that_names_the_configuration() {
        let error = McpError::Config {
            subject: "stand-in".to_owned(),
            reason: "the profile must end with `--`".to_owned(),
        };
        assert_eq!(error.code(), ErrorCode::SchemaInvalid);
        assert_ne!(error.code(), ErrorCode::InternalUnexpected);
        assert!(error.to_string().contains("stand-in"), "{error}");
    }

    /// Every variant still names its server, which is what makes a refusal
    /// actionable without reading the sentence.
    #[test]
    fn every_refusal_names_the_server_it_is_about() {
        let errors = [
            McpError::UnknownServer {
                server: "a".to_owned(),
            },
            McpError::UnknownTool {
                server: "b".to_owned(),
                tool: "t".to_owned(),
            },
            McpError::Denied {
                server: "c".to_owned(),
                tool: "t".to_owned(),
                reason: "a rule".to_owned(),
            },
            McpError::SecretMissing {
                server: "d".to_owned(),
                key: "k".to_owned(),
            },
        ];
        let expected = ["a", "b", "c", "d"];
        for (error, server) in errors.iter().zip(expected) {
            assert_eq!(error.server(), server);
            assert!(error.to_string().contains(server), "{error}");
        }
    }
}
