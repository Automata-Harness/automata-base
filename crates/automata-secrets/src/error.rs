//! The typed refusals credential resolution produces.
//!
//! Every variant names the thing an operator can act on: the provider, the
//! path, the line, the actual mode, the actual owner, the sources that were
//! tried. None of them carries a value, and that is a rule rather than a
//! habit: an error is the string most likely to be pasted into a chat window.
//!
//! The codes are the ones `docs/errors.md` already declares - `secret.missing`,
//! `secret.unreadable`, `secret.permission_mode` - so a caller that branches on
//! [`SecretError::code`] branches on the closed set, not on prose.

use std::fmt;
use std::path::PathBuf;

/// Why a credential could not be produced, or why a credentials file was
/// refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    /// No source had a credential for the provider.
    Missing {
        /// The provider that was asked for.
        provider: String,
        /// Every source consulted, in order, as it was described at the time.
        tried: Vec<String>,
    },
    /// The value read for a provider was empty, so nothing was stored.
    Empty {
        /// The provider that was asked for.
        provider: String,
    },
    /// The provider name is not one the credentials file grammar accepts.
    ///
    /// The name is deliberately not carried: it occupies the position a
    /// provider name goes in, but a person can paste a value there by mistake,
    /// and a refusal is one more output that must not carry one.
    InvalidProvider,
    /// The credentials file grants access beyond `0600`.
    PermissionMode {
        /// The file that was refused.
        path: PathBuf,
        /// Its mode, including the file-type bits, as `stat` reported it.
        mode: u32,
    },
    /// The credentials file is not owned by the user running the harness.
    Owner {
        /// The file that was refused.
        path: PathBuf,
        /// The uid that owns it.
        owner: u32,
        /// The uid that was expected, when the platform could establish one.
        expected: Option<u32>,
    },
    /// The credentials file could not be read.
    Unreadable {
        /// The file that was refused.
        path: PathBuf,
        /// The underlying reason, as the operating system phrased it.
        message: String,
    },
    /// The credentials file could not be written.
    Unwritable {
        /// The file that could not be written.
        path: PathBuf,
        /// The underlying reason.
        message: String,
    },
    /// A line of the credentials file is not `provider = "value"`.
    Malformed {
        /// The file that was refused.
        path: PathBuf,
        /// The 1-based line number.
        line: usize,
        /// What is wrong with it, in terms that never quote the line.
        message: String,
    },
    /// The value could not be read from the caller's input.
    Input {
        /// The underlying reason.
        message: String,
    },
    /// The OS keyring could not be written or deleted.
    KeyringUnavailable {
        /// Why the keyring operation failed.
        reason: String,
    },
}

impl SecretError {
    /// The stable code from `docs/errors.md`.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            SecretError::Missing { .. }
            | SecretError::Empty { .. }
            | SecretError::InvalidProvider => "secret.missing",
            SecretError::PermissionMode { .. } => "secret.permission_mode",
            SecretError::Owner { .. }
            | SecretError::Unreadable { .. }
            | SecretError::Unwritable { .. }
            | SecretError::Malformed { .. }
            | SecretError::Input { .. }
            | SecretError::KeyringUnavailable { .. } => "secret.unreadable",
        }
    }

    /// The path the refusal is about, when it is about one.
    #[must_use]
    pub fn path(&self) -> Option<&std::path::Path> {
        match self {
            SecretError::PermissionMode { path, .. }
            | SecretError::Owner { path, .. }
            | SecretError::Unreadable { path, .. }
            | SecretError::Unwritable { path, .. }
            | SecretError::Malformed { path, .. } => Some(path),
            SecretError::Missing { .. }
            | SecretError::Empty { .. }
            | SecretError::InvalidProvider
            | SecretError::Input { .. }
            | SecretError::KeyringUnavailable { .. } => None,
        }
    }
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretError::Missing { provider, tried } => {
                write!(
                    f,
                    "no credential for provider `{provider}`; tried {}",
                    tried.join(", ")
                )
            }
            SecretError::Empty { provider } => write!(
                f,
                "the value read for provider `{provider}` is empty; nothing was stored"
            ),
            SecretError::InvalidProvider => f.write_str(crate::file::PROVIDER_NAME_RULE),
            SecretError::PermissionMode { path, mode } => write!(
                f,
                "the credentials file {} has mode {mode:04o}; it must grant nothing beyond 0600",
                path.display()
            ),
            SecretError::Owner {
                path,
                owner,
                expected: Some(expected),
            } => write!(
                f,
                "the credentials file {} is owned by uid {owner}, not by uid {expected}",
                path.display()
            ),
            SecretError::Owner {
                path,
                owner,
                expected: None,
            } => write!(
                f,
                "the credentials file {} is owned by uid {owner}; this platform cannot \
                 establish the current user's uid, so ownership cannot be confirmed",
                path.display()
            ),
            SecretError::Unreadable { path, message } => {
                write!(
                    f,
                    "cannot read the credentials file {}: {message}",
                    path.display()
                )
            }
            SecretError::Unwritable { path, message } => write!(
                f,
                "cannot write the credentials file {}: {message}",
                path.display()
            ),
            SecretError::Malformed {
                path,
                line,
                message,
            } => write!(
                f,
                "the credentials file {}:{line} is malformed: {message}",
                path.display()
            ),
            SecretError::Input { message } => write!(f, "cannot read the value: {message}"),
            SecretError::KeyringUnavailable { reason } => write!(
                f,
                "the OS keyring could not be updated: {reason}; use the credentials file or an environment variable"
            ),
        }
    }
}

impl std::error::Error for SecretError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codes_are_the_documented_ones() {
        assert_eq!(
            SecretError::Missing {
                provider: "openai".to_owned(),
                tried: Vec::new(),
            }
            .code(),
            "secret.missing"
        );
        assert_eq!(
            SecretError::PermissionMode {
                path: PathBuf::from("/tmp/c.toml"),
                mode: 0o644,
            }
            .code(),
            "secret.permission_mode"
        );
        assert_eq!(SecretError::InvalidProvider.code(), "secret.missing");
        assert_eq!(
            SecretError::Owner {
                path: PathBuf::from("/tmp/c.toml"),
                owner: 1001,
                expected: Some(1000),
            }
            .code(),
            "secret.unreadable"
        );
    }

    #[test]
    fn a_loose_mode_is_named_with_the_actual_mode() {
        let error = SecretError::PermissionMode {
            path: PathBuf::from("/home/u/.config/automata/credentials.toml"),
            mode: 0o644,
        };
        let rendered = error.to_string();
        assert!(rendered.contains("0644"), "{rendered}");
        assert!(rendered.contains("credentials.toml"), "{rendered}");
    }

    #[test]
    fn a_foreign_owner_is_named_with_both_uids() {
        let error = SecretError::Owner {
            path: PathBuf::from("/tmp/c.toml"),
            owner: 1001,
            expected: Some(1000),
        };
        let rendered = error.to_string();
        assert!(rendered.contains("1001"), "{rendered}");
        assert!(rendered.contains("1000"), "{rendered}");
    }

    #[test]
    fn a_malformed_file_names_the_line() {
        let error = SecretError::Malformed {
            path: PathBuf::from("/tmp/c.toml"),
            line: 7,
            message: "expected `provider = \"value\"`".to_owned(),
        };
        assert!(error.to_string().contains(":7"), "{error}");
    }
}
