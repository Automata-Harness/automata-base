//! The typed refusals configuration produces.
//!
//! Every variant names where the problem is, in the terms an operator can act
//! on: the file, the line when one can be located, and the key. A refusal is
//! never a bare string, because a caller that has to match on prose is a caller
//! that will one day match the wrong prose.
//!
//! The `Display` and `Error` implementations are written out rather than
//! derived: `thiserror` is not a dependency of this crate, because adding one
//! would edit `Cargo.lock`, which no single item owns.

use std::fmt;
use std::path::{Path, PathBuf};

use automata_core::VersionMismatch;

/// Where a configuration value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// A file on disk.
    File(PathBuf),
    /// A file delivered by an organization's managed policy layer.
    Managed(PathBuf),
    /// A `--set key=value` session flag.
    SessionFlag {
        /// The flag as it was written.
        flag: String,
    },
    /// The compiled-in defaults, `config/defaults.toml`.
    Builtin,
}

impl Origin {
    /// A file origin.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Origin::File(path.into())
    }

    /// A managed-policy file origin.
    pub fn managed(path: impl Into<PathBuf>) -> Self {
        Origin::Managed(path.into())
    }

    /// Whether this origin is the organization-managed policy layer.
    #[must_use]
    pub fn is_managed(&self) -> bool {
        matches!(self, Origin::Managed(_))
    }

    /// The path behind this origin, when it is a file.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Origin::File(path) | Origin::Managed(path) => Some(path),
            Origin::SessionFlag { .. } | Origin::Builtin => None,
        }
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::File(path) => write!(f, "{}", path.display()),
            Origin::Managed(path) => write!(f, "managed policy {}", path.display()),
            Origin::SessionFlag { flag } => write!(f, "session flag `{flag}`"),
            Origin::Builtin => f.write_str("built-in defaults"),
        }
    }
}

/// A 1-based line, when one could be located.
///
/// Displays as `":12"` or as nothing, so it composes into an error message
/// without a conditional in the middle of the sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line(Option<usize>);

impl Line {
    /// A located line.
    #[must_use]
    pub fn at(line: usize) -> Self {
        Self(Some(line))
    }

    /// A line that could not be located.
    #[must_use]
    pub fn unknown() -> Self {
        Self(None)
    }

    /// The number, when one was located.
    #[must_use]
    pub fn number(self) -> Option<usize> {
        self.0
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.map_or(Ok(()), |line| write!(f, ":{line}"))
    }
}

/// The nearest known keys, rendered as a "did you mean" tail.
///
/// Displays as the empty string when there is nothing to suggest, so it
/// composes into a message without a conditional.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Suggestions(Vec<String>);

impl Suggestions {
    /// Build a suggestion tail from the nearest known keys.
    #[must_use]
    pub fn new(keys: Vec<String>) -> Self {
        Self(keys)
    }

    /// The keys themselves.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

impl fmt::Display for Suggestions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return Ok(());
        }
        f.write_str("; did you mean ")?;
        for (index, key) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "`{key}`")?;
        }
        Ok(())
    }
}

/// Everything that can go wrong while resolving configuration.
#[derive(Debug)]
pub enum ConfigError {
    /// A file that should be readable is not.
    Read {
        /// Which file.
        origin: Origin,
        /// The line, always unknown for a read failure.
        line: Line,
        /// The underlying I/O failure.
        source: std::io::Error,
    },

    /// The file is not TOML.
    Syntax {
        /// Which file.
        origin: Origin,
        /// The 1-based line.
        line: usize,
        /// The 1-based column.
        column: usize,
        /// The parser's own message.
        message: String,
    },

    /// The file holds a key the schema does not know.
    UnknownKey {
        /// Which file.
        origin: Origin,
        /// The line the key sits on, when it could be located.
        line: Line,
        /// The dotted key path.
        key: String,
    },

    /// The file is TOML the schema cannot accept: a wrong type, or a value
    /// outside an enumeration.
    Invalid {
        /// Which file.
        origin: Origin,
        /// The line the offending value sits on, when one could be located.
        line: Line,
        /// The deserializer's message, which names the key path.
        message: String,
    },

    /// `explain` was asked about a key that is not part of the schema.
    UnknownKeyRequest {
        /// The key that was asked about.
        key: String,
        /// The nearest known keys.
        suggestions: Suggestions,
    },

    /// A layer declares a protocol or schema version this build cannot read.
    Version {
        /// Which layer declared it.
        origin: Origin,
        /// The typed refusal from `automata-core`.
        source: VersionMismatch,
    },

    /// The built-in defaults are missing a table, so nothing can be resolved.
    Incomplete {
        /// Which table.
        source: crate::schema::MissingDefault,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Read {
                origin,
                line,
                source,
            } => write!(f, "{origin}{line}: cannot be read: {source}"),
            ConfigError::Syntax {
                origin,
                line,
                column,
                message,
            } => write!(f, "{origin}:{line}:{column}: {message}"),
            ConfigError::UnknownKey { origin, line, key } => write!(
                f,
                "{origin}{line}: unknown key `{key}`; a mistyped key is an error, not a default"
            ),
            ConfigError::Invalid {
                origin,
                line,
                message,
            } => write!(f, "{origin}{line}: {message}"),
            ConfigError::UnknownKeyRequest { key, suggestions } => {
                write!(f, "`{key}` is not a configuration key{suggestions}")
            }
            ConfigError::Version { origin, source } => write!(f, "{origin}: {source}"),
            ConfigError::Incomplete { source } => write!(f, "{source}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Read { source, .. } => Some(source),
            ConfigError::Version { source, .. } => Some(source),
            ConfigError::Incomplete { source } => Some(source),
            _ => None,
        }
    }
}

impl ConfigError {
    /// The key the error is about, when it is about one.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            ConfigError::UnknownKey { key, .. } | ConfigError::UnknownKeyRequest { key, .. } => {
                Some(key)
            }
            _ => None,
        }
    }

    /// The line the error is about, when one was located.
    #[must_use]
    pub fn line(&self) -> Option<usize> {
        match self {
            ConfigError::UnknownKey { line, .. } | ConfigError::Invalid { line, .. } => {
                line.number()
            }
            ConfigError::Syntax { line, .. } => Some(*line),
            _ => None,
        }
    }

    /// The file the error is about, when it is about one.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        let origin = match self {
            ConfigError::Read { origin, .. }
            | ConfigError::Syntax { origin, .. }
            | ConfigError::UnknownKey { origin, .. }
            | ConfigError::Invalid { origin, .. }
            | ConfigError::Version { origin, .. } => origin,
            ConfigError::UnknownKeyRequest { .. } | ConfigError::Incomplete { .. } => return None,
        };
        origin.path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use automata_core::WORKSPACE_MARKER;

    /// The file name a refusal is asserted to name, built from the marker.
    fn git_file() -> String {
        format!("{WORKSPACE_MARKER}/git.toml")
    }

    #[test]
    fn an_unknown_key_names_the_file_line_and_key() {
        let error = ConfigError::UnknownKey {
            origin: Origin::file(git_file()),
            line: Line::at(4),
            key: "git.bogus".to_owned(),
        };
        let rendered = error.to_string();
        assert!(rendered.contains(&git_file()), "{rendered}");
        assert!(rendered.contains(":4:"), "{rendered}");
        assert!(rendered.contains("`git.bogus`"), "{rendered}");
        assert_eq!(error.line(), Some(4));
        assert_eq!(error.key(), Some("git.bogus"));
    }

    #[test]
    fn a_line_that_was_not_located_does_not_render_a_number() {
        let error = ConfigError::UnknownKey {
            origin: Origin::SessionFlag {
                flag: "git.bogus=on".to_owned(),
            },
            line: Line::unknown(),
            key: "git.bogus".to_owned(),
        };
        let rendered = error.to_string();
        assert!(
            !rendered.chars().any(|character| character.is_ascii_digit()),
            "a line number was rendered: {rendered}"
        );
        assert!(rendered.contains("session flag"), "{rendered}");
    }

    #[test]
    fn suggestions_are_rendered_when_present() {
        let error = ConfigError::UnknownKeyRequest {
            key: "git.histroy".to_owned(),
            suggestions: Suggestions::new(vec!["git.history".to_owned()]),
        };
        assert!(error.to_string().contains("did you mean `git.history`"));
    }

    #[test]
    fn no_suggestions_render_as_nothing() {
        let error = ConfigError::UnknownKeyRequest {
            key: "nonsense".to_owned(),
            suggestions: Suggestions::default(),
        };
        assert_eq!(error.to_string(), "`nonsense` is not a configuration key");
    }
}
