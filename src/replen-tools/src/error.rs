//! The typed refusals the registry produces.
//!
//! Both variants carry a code from the closed set in `docs/errors.md`, and this
//! module names codes rather than inventing them:
//!
//! - `tool.unknown` for a configuration that names a backend this build does
//!   not know. The details are the key that named it, the name, the listing
//!   that was consulted, and the fallback the registry would have used. That is
//!   the runtime action the table prescribes for the code: "return the namespace
//!   listing that was consulted".
//! - `schema.invalid` for a `tools.toml` under the marker that does not fit the document
//!   shape at all - a syntax the reader does not accept, an unknown capability,
//!   a missing version. The line is carried whenever there is one to carry.
//!
//! Both are `terminal`. Retrying the same configuration cannot start working,
//! so the caller must change the file; a refusal that looked retryable would be
//! retried by the model and burn budget on a fixed input.
//!
//! The code is [`ErrorCode`] and the class is [`ErrorClass`], both from
//! `replen-errors`, which owns the taxonomy. Neither is a string here: a string is a
//! spelling the model has to compare by hand, and a stringly class is a class that
//! can disagree with the code it came from.

use core::fmt;

use crate::replen_errors::{ErrorClass, ErrorCode};

use crate::replen_tools::capability::Capability;

/// The code for a backend name the build does not know.
pub const UNKNOWN_BACKEND: ErrorCode = ErrorCode::ToolUnknown;

/// The code for a `tools.toml` under the marker that does not fit the shape.
pub const BAD_CONFIG: ErrorCode = ErrorCode::SchemaInvalid;

/// Why a capability could not be resolved, or why the file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// The configuration names a backend this build does not know.
    ///
    /// The registry refuses instead of falling back, and it reports what it
    /// would have fallen back to, so the operator can fix the file in one edit
    /// rather than by guessing what the default was.
    UnknownBackend {
        /// The capability that could not be resolved.
        capability: Capability,
        /// The configuration key that chose the name.
        key: String,
        /// The name the configuration asked for.
        requested: String,
        /// The names this build does know for the capability.
        alternatives: Vec<String>,
        /// The backend the registry would use without the key, when there is
        /// one.
        fallback: Option<String>,
    },
    /// `tools.toml` under the marker does not fit the document shape.
    Config {
        /// The 1-based line, when the problem is on one.
        line: Option<usize>,
        /// What is wrong, in one clause.
        message: String,
    },
}

impl ToolError {
    /// The stable, machine-readable code.
    ///
    /// The model branches on this and never on [`Display`](fmt::Display).
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::UnknownBackend { .. } => UNKNOWN_BACKEND,
            Self::Config { .. } => BAD_CONFIG,
        }
    }

    /// The error class, as `docs/errors.md` defines it.
    ///
    /// Derived from the code rather than stated: a refusal that could claim a
    /// class of its own would be a refusal that could claim to be retryable.
    #[must_use]
    pub const fn class(&self) -> ErrorClass {
        self.code().class()
    }

    /// The configuration key that chose the backend, when the refusal is about
    /// a choice.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::UnknownBackend { key, .. } => Some(key),
            Self::Config { .. } => None,
        }
    }

    /// The backend name that was asked for.
    #[must_use]
    pub fn requested(&self) -> Option<&str> {
        match self {
            Self::UnknownBackend { requested, .. } => Some(requested),
            Self::Config { .. } => None,
        }
    }

    /// The names the build does know for that capability.
    #[must_use]
    pub fn alternatives(&self) -> &[String] {
        match self {
            Self::UnknownBackend { alternatives, .. } => alternatives,
            Self::Config { .. } => &[],
        }
    }

    /// The backend the registry would use if the key were absent.
    #[must_use]
    pub fn fallback(&self) -> Option<&str> {
        match self {
            Self::UnknownBackend { fallback, .. } => fallback.as_deref(),
            Self::Config { .. } => None,
        }
    }

    /// The line the configuration problem is on, when it is on one.
    #[must_use]
    pub const fn line(&self) -> Option<usize> {
        match self {
            Self::Config { line, .. } => *line,
            Self::UnknownBackend { .. } => None,
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBackend {
                capability,
                key,
                requested,
                alternatives,
                fallback,
            } => {
                write!(
                    f,
                    "`{key}` names backend `{requested}`, which this build does not know; \
                     known backends for {capability}: "
                )?;
                if alternatives.is_empty() {
                    f.write_str("none")?;
                } else {
                    f.write_str(&alternatives.join(", "))?;
                }
                match fallback {
                    Some(name) => write!(f, "; without that key the registry would use `{name}`"),
                    None => f.write_str("; there is no default backend to fall back to"),
                }
            }
            Self::Config { line, message } => match line {
                Some(line) => write!(f, "tools.toml line {line}: {message}"),
                None => write!(f, "tools.toml: {message}"),
            },
        }
    }
}

impl std::error::Error for ToolError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn unknown() -> ToolError {
        ToolError::UnknownBackend {
            capability: Capability::Search,
            key: "tools.backends.search".to_owned(),
            requested: "katana".to_owned(),
            alternatives: vec!["ripgrep".to_owned(), "ugrep".to_owned()],
            fallback: Some("ripgrep".to_owned()),
        }
    }

    #[test]
    fn the_codes_are_the_closed_set() {
        assert_eq!(unknown().code(), ErrorCode::ToolUnknown);
        assert_eq!(
            ToolError::Config {
                line: None,
                message: String::new()
            }
            .code(),
            ErrorCode::SchemaInvalid
        );
        assert_eq!(unknown().class(), ErrorClass::Terminal);
        assert!(!unknown().code().retryable());
    }

    #[test]
    fn an_unknown_backend_renders_one_sentence_naming_key_name_and_fallback() {
        let rendered = unknown().to_string();
        assert!(rendered.contains("tools.backends.search"), "{rendered}");
        assert!(rendered.contains("katana"), "{rendered}");
        assert!(rendered.contains("ripgrep, ugrep"), "{rendered}");
        assert!(rendered.contains("would use `ripgrep`"), "{rendered}");
        assert!(
            rendered.len() <= 240,
            "the model-facing sentence is {} characters",
            rendered.len()
        );
        assert!(rendered.is_ascii(), "{rendered}");
    }

    #[test]
    fn a_refusal_without_a_fallback_says_so_rather_than_going_quiet() {
        let error = ToolError::UnknownBackend {
            capability: Capability::Ast,
            key: "tools.backends.ast".to_owned(),
            requested: "ast-grep".to_owned(),
            alternatives: Vec::new(),
            fallback: None,
        };
        let rendered = error.to_string();
        assert!(rendered.contains("none"), "{rendered}");
        assert!(rendered.contains("no default backend"), "{rendered}");
    }

    #[test]
    fn a_config_refusal_renders_its_line_when_it_has_one() {
        let error = ToolError::Config {
            line: Some(7),
            message: "`serch` is not a capability".to_owned(),
        };
        assert_eq!(error.line(), Some(7));
        assert!(error.to_string().contains("line 7"), "{error}");
        assert!(
            ToolError::Config {
                line: None,
                message: "no version".to_owned()
            }
            .to_string()
            .starts_with("tools.toml: "),
            "a refusal without a line still names the file"
        );
    }

    #[test]
    fn the_accessors_answer_nothing_for_a_config_refusal() {
        let error = ToolError::Config {
            line: None,
            message: "no version".to_owned(),
        };
        assert_eq!(error.key(), None);
        assert_eq!(error.requested(), None);
        assert_eq!(error.alternatives(), &[] as &[String]);
        assert_eq!(error.fallback(), None);
    }
}
