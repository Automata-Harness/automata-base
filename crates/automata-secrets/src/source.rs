//! Where a credential came from, and what a provider entry declares.
//!
//! A [`Source`] is the answer `auth list` prints next to the tail of the
//! value: `keyring`, `file <path>` or `environment <VARIABLE>`. It is also
//! what the audit record stores, because "a credential was used, from this
//! source" is the fact worth keeping and the value never is.

use core::fmt;
use std::path::PathBuf;

/// One of the three places a credential can come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The operating system's secret store.
    Keyring,
    /// The credentials file.
    File {
        /// The file that was read.
        path: PathBuf,
    },
    /// An environment variable.
    Environment {
        /// The variable's name.
        variable: String,
    },
}

impl Source {
    /// The one-line description used by errors, `auth list` and the audit log.
    #[must_use]
    pub fn describe(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Keyring => f.write_str("keyring"),
            Source::File { path } => write!(f, "file {}", path.display()),
            Source::Environment { variable } => write!(f, "environment {variable}"),
        }
    }
}

/// What one provider declares: the name it is keyed by, the environment
/// variable that may carry it, and the keyring service it lives under.
///
/// The environment variable is declared, never guessed. A harness that derives
/// `OPENAI_API_KEY` from the provider name is a harness that inherits a key
/// nobody said it could have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEntry {
    provider: String,
    environment: String,
    keyring_service: String,
}

impl ProviderEntry {
    /// A provider with no environment variable and the default keyring
    /// service, `automata`.
    #[must_use]
    pub fn new(provider: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            environment: String::new(),
            keyring_service: "automata".to_owned(),
        }
    }

    /// Declare the environment variable that may carry this credential.
    #[must_use]
    pub fn with_env(mut self, variable: impl Into<String>) -> Self {
        self.environment = variable.into();
        self
    }

    /// Declare the keyring service the credential lives under.
    #[must_use]
    pub fn with_keyring_service(mut self, service: impl Into<String>) -> Self {
        self.keyring_service = service.into();
        self
    }

    /// The name the credentials file and the audit log key on.
    #[must_use]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// The declared environment variable, or the empty string when none is
    /// declared.
    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// The keyring service.
    #[must_use]
    pub fn keyring_service(&self) -> &str {
        &self.keyring_service
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_declares_its_variable_rather_than_deriving_one() {
        let entry = ProviderEntry::new("openai");
        assert_eq!(entry.environment(), "");
        assert_eq!(entry.keyring_service(), "automata");

        let declared = entry.with_env("OPENAI_API_KEY");
        assert_eq!(declared.environment(), "OPENAI_API_KEY");
        assert_eq!(declared.provider(), "openai");
    }

    #[test]
    fn a_source_renders_the_three_forms() {
        assert_eq!(Source::Keyring.to_string(), "keyring");
        assert_eq!(
            Source::File {
                path: PathBuf::from("/home/u/.config/automata/credentials.toml")
            }
            .to_string(),
            "file /home/u/.config/automata/credentials.toml"
        );
        assert_eq!(
            Source::Environment {
                variable: "OPENAI_API_KEY".to_owned()
            }
            .to_string(),
            "environment OPENAI_API_KEY"
        );
    }
}
