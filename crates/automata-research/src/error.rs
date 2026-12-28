//! The typed refusals this crate answers with.
//!
//! A research failure is not one thing. "The identifier names nothing", "the
//! source is down", "the call ran past its deadline" and "the store cannot be
//! written" need different reactions from a caller, and a model that receives
//! only `tool.failed` has to read English to tell them apart. Each variant
//! carries its own stable `research-*` spelling, so the degraded list, a
//! refusal's detail and a later reader agree.
//!
//! # Why this is not `automata-errors`
//!
//! The closed set in `docs/errors.md` has no row for "a source answered and has
//! no record under this identifier": `path.not_found` is about the filesystem
//! and `mcp.server_unavailable` is about an MCP server. Adding a row belongs to
//! `automata-errors`, which this item does not own, so the crate follows
//! `automata_lsp`'s rule: the call crosses the bridge as one of the set's general
//! codes and the research spelling travels in the structured detail, where a
//! caller branches on it without reading a sentence.

use core::fmt;

use automata_bridge::{ErrorCode, ErrorEnvelope};
use serde_json::{Value, json};

/// A refusal from a source, a parser, the store or an argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResearchError {
    /// The caller asked for something the parameters cannot express.
    InvalidArgument {
        /// The parameter name.
        field: &'static str,
        /// What was wrong with it.
        detail: String,
    },
    /// The source answered, and has nothing under that identifier.
    ///
    /// Deliberately distinct from [`ResearchError::Unavailable`]: a source that
    /// is down must never read as "this paper does not exist".
    NotFound {
        /// The identifier and the source that was asked.
        detail: String,
    },
    /// A source could not be reached, or answered something unusable.
    Unavailable {
        /// The source name (`crossref`, `openalex`, `arxiv`), or the URL when
        /// the transport failed before a source was named.
        source: String,
        /// What it said.
        detail: String,
    },
    /// A call exceeded its deadline.
    Timeout {
        /// What was running.
        operation: String,
        /// The budget in milliseconds.
        millis: u64,
    },
    /// A defect on our side: a store that cannot be written, a malformed
    /// fixture, a policy that cannot be built.
    Internal {
        /// What failed.
        detail: String,
    },
}

impl ResearchError {
    /// The stable spelling a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgument { .. } => "research-invalid-argument",
            Self::NotFound { .. } => "research-not-found",
            Self::Unavailable { .. } => "research-unavailable",
            Self::Timeout { .. } => "research-timeout",
            Self::Internal { .. } => "research-internal",
        }
    }

    /// The structured detail a refusal carries.
    #[must_use]
    pub fn details(&self) -> Value {
        match self {
            Self::InvalidArgument { field, detail } => json!({
                "field": field,
                "detail": detail,
            }),
            Self::NotFound { detail } | Self::Internal { detail } => {
                json!({"detail": detail})
            }
            Self::Unavailable { source, detail } => json!({
                "source": source,
                "detail": detail,
            }),
            Self::Timeout { operation, millis } => json!({
                "operation": operation,
                "millis": millis,
            }),
        }
    }

    /// This refusal as the bridge's typed envelope.
    ///
    /// The closed set has no `research.*` row, so the code is the honest general
    /// one and the research spelling travels in `details.research_code`. A
    /// timeout is `net.timeout` because that is exactly what it is - the
    /// request did not finish inside the deadline - and it is the one code here
    /// whose class is `retryable`.
    #[must_use]
    pub fn to_envelope(&self) -> ErrorEnvelope {
        let code = match self {
            Self::InvalidArgument { .. } => ErrorCode::ToolInvalidArgument,
            Self::Timeout { .. } => ErrorCode::NetTimeout,
            Self::Internal { .. } => ErrorCode::InternalUnexpected,
            Self::NotFound { .. } | Self::Unavailable { .. } => ErrorCode::ToolFailed,
        };
        ErrorEnvelope::new(
            code,
            self.to_string(),
            json!({"research_code": self.code(), "research": self.details()}),
            "",
        )
    }
}

impl fmt::Display for ResearchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument { field, detail } => {
                write!(formatter, "`{field}`: {detail}")
            }
            Self::NotFound { detail } => write!(formatter, "not found: {detail}"),
            Self::Unavailable { source, detail } => {
                write!(formatter, "{source} is unavailable: {detail}")
            }
            Self::Timeout { operation, millis } => {
                write!(formatter, "{operation} exceeded {millis} ms")
            }
            Self::Internal { detail } => write!(formatter, "internal error: {detail}"),
        }
    }
}

impl std::error::Error for ResearchError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_variant() -> Vec<ResearchError> {
        vec![
            ResearchError::InvalidArgument {
                field: "id",
                detail: "empty".to_owned(),
            },
            ResearchError::NotFound {
                detail: "nothing".to_owned(),
            },
            ResearchError::Unavailable {
                source: "crossref".to_owned(),
                detail: "http 503".to_owned(),
            },
            ResearchError::Timeout {
                operation: "search".to_owned(),
                millis: 10_000,
            },
            ResearchError::Internal {
                detail: "store".to_owned(),
            },
        ]
    }

    #[test]
    fn every_variant_carries_its_spelling_a_detail_and_an_envelope() {
        for error in every_variant() {
            assert!(
                error.code().starts_with("research-"),
                "`{}` is not namespaced",
                error.code()
            );
            assert_ne!(error.to_string(), "");
            let envelope = error.to_envelope();
            assert!(
                envelope.details["research_code"] == Value::String(error.code().to_owned()),
                "{envelope:?}"
            );
        }
    }

    #[test]
    fn a_not_found_is_terminal_and_a_timeout_is_retryable() {
        let missing = ResearchError::NotFound {
            detail: "nothing".to_owned(),
        }
        .to_envelope();
        assert_eq!(missing.code, ErrorCode::ToolFailed);
        assert!(!missing.retryable(), "a missing paper is not retried");

        let slow = ResearchError::Timeout {
            operation: "GET x".to_owned(),
            millis: 20_000,
        }
        .to_envelope();
        assert_eq!(slow.code, ErrorCode::NetTimeout);
        assert!(slow.retryable(), "a deadline may be met on the next try");
    }

    #[test]
    fn an_argument_is_the_invalid_argument_code_not_a_general_failure() {
        let envelope = ResearchError::InvalidArgument {
            field: "id",
            detail: "empty".to_owned(),
        }
        .to_envelope();
        assert_eq!(envelope.code, ErrorCode::ToolInvalidArgument);
        assert_eq!(envelope.details["research"]["field"], "id");
    }
}
