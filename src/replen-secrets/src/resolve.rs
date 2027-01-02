//! Resolution: keyring, then file, then environment.
//!
//! First match wins, and the three outcomes are distinct:
//!
//! - a source that *has* the credential ends the search;
//! - a source that answers "not here" moves the search on;
//! - a source that cannot be asked moves the search on, and says why, so
//!   `secret.missing` can list what was tried;
//! - a source that is *wrong* - a loose mode, a foreign owner, a malformed
//!   file - ends the search with a refusal. It does not fall through, because
//!   falling through would resolve the provider from a weaker source while the
//!   operator believed the file was the answer.
//!
//! The keyring is a trait with an unavailable default (see
//! [`crate::replen_secrets::keyring`]), the environment is a trait (see [`crate::replen_secrets::env`]), and
//! the file is a path. That is what makes the order testable without a
//! keyring, without mutating the process environment, and without a real
//! credential anywhere on the machine.

use core::fmt;

use crate::replen_secrets::env::{Environment, ProcessEnvironment};
use crate::replen_secrets::error::SecretError;
use crate::replen_secrets::file::CredentialsFile;
use crate::replen_secrets::keyring::{Keyring, KeyringOutcome, SystemKeyring};
use crate::replen_secrets::secret::Secret;
use crate::replen_secrets::source::{ProviderEntry, Source};

/// One credential, where it came from, and which provider it belongs to.
///
/// The value is behind [`Resolved::expose`]. Everything else on this type -
/// the provider, the source, the summary, the audit record - is safe to print
/// and is what every log line should carry instead.
pub struct Resolved {
    provider: String,
    source: Source,
    secret: Secret,
}

impl Resolved {
    /// The provider the credential belongs to.
    #[must_use]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Where it came from.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }

    /// The value, by reference.
    #[must_use]
    pub const fn secret(&self) -> &Secret {
        &self.secret
    }

    /// The value, as a string. The one call that hands a secret out.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.secret.expose()
    }

    /// The line `auth list` prints: provider, tail, source.
    #[must_use]
    pub fn summary(&self) -> crate::replen_secrets::auth::CredentialSummary {
        crate::replen_secrets::auth::CredentialSummary::new(
            &self.provider,
            &self.secret,
            self.source.clone(),
        )
    }

    /// The audit record: that a credential was used, and from where.
    #[must_use]
    pub fn audit(&self) -> crate::replen_secrets::AuditRecord {
        crate::replen_secrets::AuditRecord::new(&self.provider, self.source.clone())
    }
}

impl fmt::Debug for Resolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resolved")
            .field("provider", &self.provider)
            .field("source", &self.source)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

/// The resolver.
///
/// [`Broker::new`] is the production wiring: the unavailable keyring, the
/// process environment, and the default credentials file. The `with_*` methods
/// replace one part, which is how a test pins the order down and how a later
/// item plugs a real keyring in.
pub struct Broker {
    keyring: Box<dyn Keyring>,
    environment: Box<dyn Environment>,
    file: CredentialsFile,
}

impl Broker {
    /// The production wiring.
    #[must_use]
    pub fn new() -> Self {
        Self {
            keyring: Box::new(SystemKeyring),
            environment: Box::new(ProcessEnvironment),
            file: CredentialsFile::at(CredentialsFile::default_path()),
        }
    }

    /// Replace the keyring backend.
    #[must_use]
    pub fn with_keyring(mut self, keyring: Box<dyn Keyring>) -> Self {
        self.keyring = keyring;
        self
    }

    /// Replace the environment.
    #[must_use]
    pub fn with_environment(mut self, environment: Box<dyn Environment>) -> Self {
        self.environment = environment;
        self
    }

    /// Replace the credentials file.
    #[must_use]
    pub fn with_file(mut self, file: CredentialsFile) -> Self {
        self.file = file;
        self
    }

    /// The credentials file this broker reads.
    #[must_use]
    pub const fn file(&self) -> &CredentialsFile {
        &self.file
    }

    /// Resolve one provider, first match wins.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError::Missing`] when the keyring, the credentials file
    /// and the declared environment variable all lack a value; the refusal
    /// names every source tried. A credentials file that is present and
    /// unusable ends the search rather than falling through, so
    /// [`SecretError::PermissionMode`], [`SecretError::Owner`],
    /// [`SecretError::Unreadable`] and [`SecretError::Malformed`] are returned
    /// as [`CredentialsFile::read`] produces them.
    pub fn resolve(&self, entry: &ProviderEntry) -> Result<Resolved, SecretError> {
        let mut tried: Vec<String> = Vec::new();

        // 1. The OS secret store.
        match self.keyring.get(entry.keyring_service(), entry.provider()) {
            KeyringOutcome::Found(secret) => {
                // An empty value is a misconfiguration, not a credential: the
                // keyring answered, and the answer is nothing to use. Refuse
                // rather than fall through, exactly as a wrong file refuses.
                if secret.is_empty() {
                    return Err(SecretError::Empty {
                        provider: entry.provider().to_owned(),
                    });
                }
                return Ok(Resolved {
                    provider: entry.provider().to_owned(),
                    source: Source::Keyring,
                    secret,
                });
            }
            KeyringOutcome::Absent => tried.push(Source::Keyring.describe()),
            // A keyring that cannot be asked is folded into `tried` and the
            // search moves on, so a later miss answers `SecretError::Missing`,
            // which `key_presence` maps to `KeyPresence::Absent`. That is right
            // for "no backend compiled in" and wrong for a locked store: the
            // operator would be told to add a key that exists. No production
            // path wires a keyring backend - `Broker::new` installs
            // `UnavailableKeyring` and `ProviderEntry::new` declares no
            // environment variable, so the credentials file is the only real
            // source - though a test reaches the state through the public
            // `with_keyring` seam, which is why this is recorded rather than
            // guarded. It becomes reachable in production the day a keyring
            // backend is wired. That change owes an `Unknown` answer here
            // rather than this fold.
            KeyringOutcome::Unavailable { reason } => {
                tried.push(format!("keyring ({reason})"));
            }
        }

        // 2. The credentials file. A file that is there and wrong refuses the
        //    resolution instead of falling through: `read` has already decided.
        let mut credentials = self.file.read()?;
        if let Some(secret) = credentials.remove(entry.provider()) {
            // A file that names the provider with an empty value is a wrong
            // source, not a miss: `openai = ""` is a misconfiguration, and
            // returning it would resolve an empty credential while the
            // operator believed the file held one. Refuse it here, as `set`
            // does before it writes, so the two ends of the file agree.
            if secret.is_empty() {
                return Err(SecretError::Empty {
                    provider: entry.provider().to_owned(),
                });
            }
            return Ok(Resolved {
                provider: entry.provider().to_owned(),
                source: Source::File {
                    path: self.file.path().to_path_buf(),
                },
                secret,
            });
        }
        tried.push(
            Source::File {
                path: self.file.path().to_path_buf(),
            }
            .describe(),
        );

        // 3. The environment variable the entry declares, and no other.
        if entry.environment().is_empty() {
            tried.push("environment (no variable declared)".to_owned());
        } else if let Some(value) = self.environment.get(entry.environment()) {
            if !value.is_empty() {
                return Ok(Resolved {
                    provider: entry.provider().to_owned(),
                    source: Source::Environment {
                        variable: entry.environment().to_owned(),
                    },
                    secret: Secret::new(value),
                });
            }
            tried.push(format!("environment {} (empty)", entry.environment()));
        } else {
            tried.push(format!("environment {} (unset)", entry.environment()));
        }

        Err(SecretError::Missing {
            provider: entry.provider().to_owned(),
            tried,
        })
    }
}

impl Default for Broker {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Broker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Broker")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_secrets::env::MapEnvironment;
    use std::path::PathBuf;

    use crate::replen_testkit::TempDir;

    /// A keyring that answers with one fixed credential.
    struct FixedKeyring(Option<Secret>);

    impl Keyring for FixedKeyring {
        fn get(&self, _service: &str, _account: &str) -> KeyringOutcome {
            self.0.as_ref().map_or_else(
                || KeyringOutcome::Absent,
                |secret| KeyringOutcome::Found(Secret::new(secret.expose())),
            )
        }
    }

    fn broker_with_file(path: &str) -> Broker {
        Broker::new().with_file(CredentialsFile::at(PathBuf::from(path)))
    }

    #[test]
    fn the_environment_answers_last() {
        let broker = broker_with_file("/nonexistent/replen/credentials.toml").with_environment(
            Box::new(MapEnvironment::new().with("REPLEN_TEST_KEY", "from-environment")),
        );
        let entry = ProviderEntry::new("openai").with_env("REPLEN_TEST_KEY");
        let resolved = match broker.resolve(&entry) {
            Ok(resolved) => resolved,
            Err(error) => panic!("the environment must answer: {error}"),
        };
        assert_eq!(resolved.provider(), "openai");
        assert!(matches!(
            resolved.source(),
            Source::Environment { variable } if variable == "REPLEN_TEST_KEY"
        ));
        assert!(
            resolved.expose() == "from-environment",
            "the environment value is the one resolved"
        );
    }

    #[test]
    fn the_keyring_answers_first() {
        let broker = broker_with_file("/nonexistent/replen/credentials.toml")
            .with_keyring(Box::new(FixedKeyring(Some(Secret::new("from-keyring")))))
            .with_environment(Box::new(
                MapEnvironment::new().with("REPLEN_TEST_KEY", "from-environment"),
            ));
        let entry = ProviderEntry::new("openai").with_env("REPLEN_TEST_KEY");
        let resolved = match broker.resolve(&entry) {
            Ok(resolved) => resolved,
            Err(error) => panic!("the keyring must answer: {error}"),
        };
        assert!(matches!(resolved.source(), Source::Keyring));
        assert!(
            resolved.expose() == "from-keyring",
            "the keyring value is the one resolved"
        );
    }

    #[test]
    fn an_unavailable_keyring_falls_through_to_the_environment() {
        // The default backend is `UnavailableKeyring`, so this is also the
        // production path on a machine with no secret store.
        let broker = broker_with_file("/nonexistent/replen/credentials.toml").with_environment(
            Box::new(MapEnvironment::new().with("REPLEN_TEST_KEY", "from-environment")),
        );
        let entry = ProviderEntry::new("openai").with_env("REPLEN_TEST_KEY");
        let resolved = match broker.resolve(&entry) {
            Ok(resolved) => resolved,
            Err(error) => panic!("an unavailable keyring is not an error: {error}"),
        };
        assert!(matches!(resolved.source(), Source::Environment { .. }));
    }

    #[test]
    fn an_absent_keyring_entry_is_reported_in_the_miss() {
        let broker = broker_with_file("/nonexistent/replen/credentials.toml")
            .with_keyring(Box::new(FixedKeyring(None)));
        let entry = ProviderEntry::new("openai").with_env("REPLEN_TEST_KEY");
        let Err(error) = broker.resolve(&entry) else {
            panic!("nothing should have answered");
        };
        assert_eq!(error.code(), "secret.missing");
        let rendered = error.to_string();
        assert!(
            rendered.contains("keyring"),
            "the miss did not name the keyring"
        );
        assert!(
            rendered.contains("REPLEN_TEST_KEY"),
            "the miss did not name the variable"
        );
        assert!(
            rendered.contains("openai"),
            "the miss did not name the provider"
        );
    }

    #[test]
    fn an_undeclared_variable_is_never_read() {
        let broker = broker_with_file("/nonexistent/replen/credentials.toml").with_environment(
            Box::new(MapEnvironment::new().with("OPENAI_API_KEY", "never-declared")),
        );
        let entry = ProviderEntry::new("openai");
        match broker.resolve(&entry) {
            Ok(_) => panic!("an undeclared variable must not be inherited"),
            Err(error) => {
                assert!(
                    error.to_string().contains("no variable declared"),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn an_empty_variable_is_not_a_credential() {
        let broker = broker_with_file("/nonexistent/replen/credentials.toml")
            .with_environment(Box::new(MapEnvironment::new().with("REPLEN_TEST_KEY", "")));
        let entry = ProviderEntry::new("openai").with_env("REPLEN_TEST_KEY");
        match broker.resolve(&entry) {
            Ok(_) => panic!("an empty variable is not a credential"),
            Err(error) => assert!(error.to_string().contains("empty"), "{error}"),
        }
    }

    /// Write a credentials file at `0600` owned by this user, the way a
    /// correct store is laid out, and return it with the directory guard.
    fn private_file(name: &str, text: &str) -> (TempDir, CredentialsFile) {
        use std::io::Write as _;
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};

        let dir = match TempDir::new(name) {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        };
        let path = dir.join("credentials.toml");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(0o600);
        let mut handle = match options.open(&path) {
            Ok(handle) => handle,
            Err(error) => panic!("the test wrote the file, so the open must succeed: {error}"),
        };
        if let Err(error) = handle.write_all(text.as_bytes()) {
            panic!("the test wrote the file, so the write must succeed: {error}");
        }
        drop(handle);
        // The umask masks the creation mode; set it afterwards so the test is
        // independent of the host's umask.
        if let Err(error) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        {
            panic!("the mode must be settable: {error}");
        }
        let owner = match std::fs::metadata(&path) {
            Ok(metadata) => metadata.uid(),
            Err(error) => panic!("the test wrote the file, so it must be statable: {error}"),
        };
        (dir, CredentialsFile::at(&path).with_expected_owner(owner))
    }

    #[test]
    fn an_empty_file_value_is_not_a_credential() {
        // `openai = ""` in a `0600` file is a misconfiguration, not a miss: the
        // file names the provider and holds nothing. Resolution must refuse
        // with `secret.missing` and `Empty`, never return an empty `Secret`
        // with `source = File`.
        let (_dir, file) = private_file("empty-file-value", "openai = \"\"\n");
        let broker = Broker::new().with_file(file);
        let entry = ProviderEntry::new("openai");
        match broker.resolve(&entry) {
            Ok(resolved) => panic!(
                "an empty file value must be refused, not resolved from {}",
                resolved.source()
            ),
            Err(error) => assert!(
                matches!(error, SecretError::Empty { ref provider } if provider == "openai"),
                "the refusal must be `Empty` for openai, got {error:?}"
            ),
        }
    }

    #[test]
    fn an_empty_keyring_value_is_not_a_credential() {
        // The keyring answering with an empty value is the same wrong source:
        // it is a misconfiguration, and falling through would resolve the
        // provider from a weaker source while the store held the answer.
        let broker = broker_with_file("/nonexistent/replen/credentials.toml")
            .with_keyring(Box::new(FixedKeyring(Some(Secret::new("")))))
            .with_environment(Box::new(
                MapEnvironment::new().with("REPLEN_TEST_KEY", "from-environment"),
            ));
        let entry = ProviderEntry::new("openai").with_env("REPLEN_TEST_KEY");
        match broker.resolve(&entry) {
            Ok(_) => panic!("an empty keyring value must be refused, not fall through"),
            Err(error) => assert!(
                matches!(error, SecretError::Empty { .. }),
                "the refusal must be `Empty`, got {error:?}"
            ),
        }
    }

    #[test]
    fn a_loose_file_refuses_rather_than_falling_through() {
        // The file is not 0600, and the environment *does* have an answer.
        // Resolution must still refuse: a wrong file is a refusal, not a miss.
        let dir = match TempDir::new("resolve-loose-file") {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        };
        let path = dir.join("credentials.toml");
        if let Err(error) = std::fs::write(&path, "openai = \"sk-live-0123456789\"\n") {
            panic!("the test wrote the file, so the write must succeed: {error}");
        }
        let mode = 0o644;
        if let Err(error) = std::fs::set_permissions(
            &path,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(mode),
        ) {
            panic!("the mode must be settable: {error}");
        }

        let broker = Broker::new()
            .with_file(CredentialsFile::at(&path))
            .with_environment(Box::new(
                MapEnvironment::new().with("REPLEN_TEST_KEY", "from-environment"),
            ));
        let entry = ProviderEntry::new("openai").with_env("REPLEN_TEST_KEY");
        match broker.resolve(&entry) {
            Ok(_) => panic!("a 0644 credentials file must refuse the resolution"),
            Err(error) => assert_eq!(error.code(), "secret.permission_mode"),
        }
    }

    #[test]
    fn the_debug_form_carries_no_value() {
        let resolved = Resolved {
            provider: "openai".to_owned(),
            source: Source::Keyring,
            secret: Secret::new("sk-live-0123456789"),
        };
        let rendered = format!("{resolved:?}");
        assert!(
            !rendered.contains("sk-live"),
            "the debug form printed a value"
        );
        assert!(
            rendered.contains("openai"),
            "the debug form lost the provider"
        );
    }
}
