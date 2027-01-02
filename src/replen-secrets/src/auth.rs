//! The `auth` surface: `set`, `list`, `remove`.
//!
//! Three rules, and they are the whole point of the module:
//!
//! - **`set` reads the value from a reader, never from argv.** A command line
//!   is visible to every process on the machine through `ps` and lands in the
//!   shell history; a value typed into stdin does not. The CLI hands
//!   [`set`] stdin and nothing else.
//! - **`list` prints provider, tail and source.** Never the value, not even
//!   truncated to something useful. [`CredentialSummary`] has no field that
//!   could hold one.
//! - **A write goes to the credentials file at `0600`.** `set` and `remove`
//!   read the file, change one entry, and write it back through
//!   [`CredentialsFile::write`], which creates the new file at `0600` from the
//!   start and refuses to touch a file that is already wrong.

use std::fmt;
use std::io::Read;

use zeroize::Zeroize;

use crate::replen_secrets::error::SecretError;
use crate::replen_secrets::file::{Credentials, CredentialsFile};
use crate::replen_secrets::secret::{LastFour, Secret};
use crate::replen_secrets::source::Source;

/// What `auth list` prints for one provider.
///
/// There is deliberately no field for the value, and no `From<&Secret>` that
/// could be mistaken for one: a summary is built from a provider name, a tail
/// and a source.
#[derive(Clone, PartialEq, Eq)]
pub struct CredentialSummary {
    provider: String,
    tail: LastFour,
    source: Source,
}

impl CredentialSummary {
    /// Build a summary. The tail is derived from the secret and the secret is
    /// dropped.
    #[must_use]
    pub fn new(provider: &str, secret: &Secret, source: Source) -> Self {
        Self {
            provider: provider.to_owned(),
            tail: secret.last_four(),
            source,
        }
    }

    /// The provider name.
    #[must_use]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// The last four characters, or the mask when the value is too short.
    #[must_use]
    pub const fn tail(&self) -> &LastFour {
        &self.tail
    }

    /// Where the credential came from.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }
}

impl fmt::Display for CredentialSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:<16} {}  {}", self.provider, self.tail, self.source)
    }
}

impl fmt::Debug for CredentialSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Store a credential in the credentials file.
///
/// The value is read from `input` - stdin, in the CLI - and whitespace
/// around it is trimmed, because an interactive paste or `echo` can add leading
/// and trailing spaces, tabs or newlines. An empty value is refused: storing
/// nothing under a provider name is how a later run resolves an empty
/// credential and fails somewhere far from here.
///
/// The provider name is checked against the file grammar before the value is
/// read. A name the parser would refuse must never be written: the store it
/// produced would be one only a hand edit could recover from.
///
/// # Errors
///
/// Returns [`SecretError::InvalidProvider`] when `provider` is not one the
/// credentials file grammar accepts, [`SecretError::Input`] when `input`
/// cannot be read, and [`SecretError::Empty`] when the value read is empty.
/// Reading the existing file returns [`SecretError::Unreadable`],
/// [`SecretError::Malformed`], [`SecretError::PermissionMode`] or
/// [`SecretError::Owner`], and writing the new one returns
/// [`SecretError::Unwritable`]. A file that is not there yet is an empty set,
/// not an error.
pub fn set<R: Read>(
    file: &CredentialsFile,
    provider: &str,
    mut input: R,
) -> Result<CredentialSummary, SecretError> {
    if !crate::replen_secrets::file::valid_provider_name(provider) {
        return Err(SecretError::InvalidProvider);
    }

    let mut buffer = String::new();
    if let Err(error) = input.read_to_string(&mut buffer) {
        buffer.zeroize();
        return Err(SecretError::Input {
            message: error.to_string(),
        });
    }

    let trimmed = buffer.trim();
    if trimmed.is_empty() {
        buffer.zeroize();
        return Err(SecretError::Empty {
            provider: provider.to_owned(),
        });
    }
    let secret = Secret::new(trimmed);
    // The buffer held the untrimmed input; the `Secret` holds its own copy.
    // This one must not survive the call.
    buffer.zeroize();

    let mut credentials = file.read()?;
    let summary = CredentialSummary::new(
        provider,
        &secret,
        Source::File {
            path: file.path().to_path_buf(),
        },
    );
    credentials.insert(provider, secret);
    file.write(&credentials)?;
    Ok(summary)
}

/// Store a credential in the OS keyring.
///
/// Reads the value from `input` exactly as [`set`] does, never from argv.
/// Returns a summary whose source is [`Source::Keyring`]; the value itself is
/// dropped after the keyring write.
///
/// # Errors
///
/// Returns [`SecretError::InvalidProvider`] for an invalid provider name,
/// [`SecretError::Input`] when reading fails, [`SecretError::Empty`] for an
/// empty value, and [`SecretError::KeyringUnavailable`] when the OS store
/// cannot be written.
pub fn set_keyring<R: Read>(
    keyring: &dyn crate::replen_secrets::keyring::Keyring,
    service: &str,
    provider: &str,
    input: R,
) -> Result<CredentialSummary, SecretError> {
    if !crate::replen_secrets::file::valid_provider_name(provider) {
        return Err(SecretError::InvalidProvider);
    }
    let secret = read_input(provider, input)?;
    let summary = CredentialSummary::new(provider, &secret, Source::Keyring);
    match keyring.set(service, provider, &secret) {
        crate::replen_secrets::keyring::KeyringWriteOutcome::Stored => Ok(summary),
        crate::replen_secrets::keyring::KeyringWriteOutcome::Unavailable { reason } => {
            Err(SecretError::KeyringUnavailable { reason })
        }
    }
}

/// Remove one credential from the OS keyring.
///
/// Returns whether the keyring had an entry to remove.
///
/// # Errors
///
/// Returns [`SecretError::KeyringUnavailable`] when the store cannot be asked.
pub fn remove_keyring(
    keyring: &dyn crate::replen_secrets::keyring::Keyring,
    service: &str,
    provider: &str,
) -> Result<bool, SecretError> {
    if !crate::replen_secrets::file::valid_provider_name(provider) {
        return Err(SecretError::InvalidProvider);
    }
    match keyring.delete(service, provider) {
        crate::replen_secrets::keyring::KeyringDeleteOutcome::Removed => Ok(true),
        crate::replen_secrets::keyring::KeyringDeleteOutcome::Absent => Ok(false),
        crate::replen_secrets::keyring::KeyringDeleteOutcome::Unavailable { reason } => {
            Err(SecretError::KeyringUnavailable { reason })
        }
    }
}

/// Move every plaintext credentials-file entry into the OS keyring.
///
/// Each entry is written to the keyring first; the file is rewritten without
/// the migrated entries only after all writes succeed. A keyring write failure
/// leaves the file unchanged and returns [`SecretError::KeyringUnavailable`].
/// Returns the providers that were migrated.
///
/// # Errors
///
/// Returns the file read/write refusals of [`CredentialsFile::read`] and
/// [`CredentialsFile::write`], [`SecretError::KeyringUnavailable`] when any
/// keyring write fails, or [`SecretError::Empty`] for an empty stored value.
pub fn migrate_to_keyring(
    file: &CredentialsFile,
    keyring: &dyn crate::replen_secrets::keyring::Keyring,
    service: &str,
) -> Result<Vec<String>, SecretError> {
    let credentials = file.read()?;
    let mut migrated = Vec::new();
    for provider in credentials.providers() {
        let Some(secret) = credentials.secret_for(provider) else {
            continue;
        };
        if secret.is_empty() {
            return Err(SecretError::Empty {
                provider: provider.to_owned(),
            });
        }
        match keyring.set(service, provider, secret) {
            crate::replen_secrets::keyring::KeyringWriteOutcome::Stored => {
                migrated.push(provider.to_owned());
            }
            crate::replen_secrets::keyring::KeyringWriteOutcome::Unavailable { reason } => {
                return Err(SecretError::KeyringUnavailable { reason });
            }
        }
    }
    if migrated.is_empty() {
        return Ok(migrated);
    }
    let mut remaining = Credentials::new();
    for provider in credentials.providers() {
        if migrated.iter().any(|name| name == provider) {
            continue;
        }
        if let Some(secret) = credentials.secret_for(provider) {
            remaining.insert(provider, Secret::new(secret.expose()));
        }
    }
    file.write(&remaining)?;
    Ok(migrated)
}

fn read_input<R: Read>(provider: &str, mut input: R) -> Result<Secret, SecretError> {
    let mut buffer = String::new();
    if let Err(error) = input.read_to_string(&mut buffer) {
        buffer.zeroize();
        return Err(SecretError::Input {
            message: error.to_string(),
        });
    }
    let trimmed = buffer.trim();
    if trimmed.is_empty() {
        buffer.zeroize();
        return Err(SecretError::Empty {
            provider: provider.to_owned(),
        });
    }
    let secret = Secret::new(trimmed);
    buffer.zeroize();
    Ok(secret)
}

/// Every provider the credentials file holds, in order.
///
/// A missing file is an empty list, not an error: a machine that has never run
/// `auth set` lists nothing.
///
/// # Errors
///
/// Returns the refusal [`CredentialsFile::read`] produces:
/// [`SecretError::Unreadable`] when the file exists but cannot be read,
/// [`SecretError::Malformed`] when a line is not `provider = "value"`,
/// [`SecretError::PermissionMode`] when its mode grants anything beyond
/// `0600`, and [`SecretError::Owner`] when another uid owns it.
pub fn list(file: &CredentialsFile) -> Result<Vec<CredentialSummary>, SecretError> {
    let credentials = file.read()?;
    let source = Source::File {
        path: file.path().to_path_buf(),
    };
    let mut summaries = Vec::with_capacity(credentials.len());
    for provider in credentials.providers() {
        if let Some(secret) = credentials.secret_for(provider) {
            summaries.push(CredentialSummary::new(provider, secret, source.clone()));
        }
    }
    Ok(summaries)
}

/// Remove one provider. Returns whether there was one to remove.
///
/// A file that does not exist has nothing to remove, so this answers `false`
/// rather than creating an empty file.
///
/// # Errors
///
/// Returns the refusal [`CredentialsFile::read`] produces -
/// [`SecretError::Unreadable`], [`SecretError::Malformed`],
/// [`SecretError::PermissionMode`] or [`SecretError::Owner`] - and
/// [`SecretError::Unwritable`] when the changed file cannot be written back.
pub fn remove(file: &CredentialsFile, provider: &str) -> Result<bool, SecretError> {
    if !file.exists() {
        return Ok(false);
    }
    let mut credentials = file.read()?;
    let removed = credentials.remove(provider).is_some();
    if removed {
        file.write(&credentials)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_secrets::ProviderEntry;
    use crate::replen_secrets::keyring::Keyring as _;
    use std::io::Cursor;
    use std::path::PathBuf;

    use crate::replen_testkit::TempDir;

    /// A credentials file in a directory of its own, removed when the test
    /// ends.
    ///
    /// The directory is returned with the file rather than dropped here,
    /// because the guard is what removes it: a `PathBuf` alone would leave the
    /// fixture behind, and the caller binds it as `_dir` to keep it alive.
    fn temp_file(name: &str) -> (TempDir, CredentialsFile) {
        let dir = match TempDir::new(name) {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        };
        let file = CredentialsFile::at(dir.join("credentials.toml"));
        (dir, file)
    }

    fn stored(file: &CredentialsFile, provider: &str, value: &str) {
        if let Err(error) = set(file, provider, Cursor::new(value)) {
            panic!("the value must be stored: {error}");
        }
    }

    #[test]
    fn set_then_list_shows_no_value() {
        let (_dir, file) = temp_file("list");
        stored(&file, "openai", "sk-live-0123456789abcdef");
        let summaries = match list(&file) {
            Ok(summaries) => summaries,
            Err(error) => panic!("the list must be readable: {error}"),
        };
        assert_eq!(summaries.len(), 1);
        let rendered = summaries[0].to_string();
        assert!(rendered.contains("openai"), "the summary lost the provider");
        assert!(rendered.contains("cdef"), "the summary lost the tail");
        assert!(
            !rendered.contains("sk-live-0123456789"),
            "the summary printed the value"
        );
        assert!(
            !format!("{summaries:?}").contains("sk-live"),
            "debug leaked"
        );
    }

    #[test]
    fn set_reads_from_the_reader_and_drops_the_newline() {
        let (_dir, file) = temp_file("newline");
        stored(&file, "openai", "sk-live-0123456789abcdef\n");
        let summaries = match list(&file) {
            Ok(summaries) => summaries,
            Err(error) => panic!("the list must be readable: {error}"),
        };
        assert_eq!(summaries.len(), 1);
        assert!(
            summaries[0].tail().expose() == Some("cdef"),
            "the summary shows the last four characters"
        );
    }

    #[test]
    fn set_trims_surrounding_whitespace() {
        let (_dir, file) = temp_file("trim-whitespace");
        stored(&file, "openai", "\r\n \tsk-live-0123456789abcdef \t\r\n");
        let resolved = match crate::replen_secrets::Broker::new()
            .with_file(file)
            .resolve(&ProviderEntry::new("openai"))
        {
            Ok(resolved) => resolved,
            Err(error) => panic!("the trimmed value must resolve: {error}"),
        };
        assert_eq!(resolved.expose(), "sk-live-0123456789abcdef");
    }

    #[test]
    fn keyring_set_trims_surrounding_whitespace() {
        let keyring = crate::replen_secrets::keyring::MemoryKeyring::new();
        if let Err(error) = set_keyring(
            &keyring,
            "replen",
            "groq",
            Cursor::new("\r\n \tsk-keyring-0123456789abcd \t\r\n"),
        ) {
            panic!("the trimmed keyring value must store: {error}");
        }
        let crate::replen_secrets::keyring::KeyringOutcome::Found(secret) =
            keyring.get("replen", "groq")
        else {
            panic!("the keyring entry must exist");
        };
        assert_eq!(secret.expose(), "sk-keyring-0123456789abcd");
    }

    #[test]
    fn an_empty_value_is_refused() {
        let (_dir, file) = temp_file("empty");
        match set(&file, "openai", Cursor::new("\n")) {
            Ok(_) => panic!("an empty value must be refused"),
            Err(error) => assert_eq!(error.code(), "secret.missing"),
        }
        assert!(!file.exists(), "nothing must be written");
    }

    #[test]
    fn set_refuses_a_provider_name_the_file_cannot_parse() {
        let (_dir, file) = temp_file("bad-provider");
        match set(&file, "bad name", Cursor::new("sk-live-0123456789abcdef")) {
            Ok(_) => panic!("a name the parser refuses must never be written"),
            Err(error) => assert_eq!(error.code(), "secret.missing"),
        }
        assert!(!file.exists(), "nothing must be written");
    }

    #[test]
    fn set_refuses_a_provider_name_with_a_newline() {
        // A name the grammar refuses must never reach the file. A newline in
        // particular would write a line the next `list` cannot parse.
        let (_dir, file) = temp_file("newline-provider");
        match set(&file, "groq\n", Cursor::new("sk-live-0123456789abcdef")) {
            Ok(_) => panic!("a name with a newline must never be written"),
            Err(error) => assert_eq!(error.code(), "secret.missing"),
        }
        assert!(!file.exists(), "nothing must be written");
    }

    #[test]
    fn set_replaces_rather_than_duplicates() {
        let (_dir, file) = temp_file("replace");
        stored(&file, "openai", "sk-live-0123456789aaaa");
        stored(&file, "openai", "sk-live-0123456789bbbb");
        let summaries = match list(&file) {
            Ok(summaries) => summaries,
            Err(error) => panic!("the list must be readable: {error}"),
        };
        assert_eq!(summaries.len(), 1);
        assert!(
            summaries[0].tail().expose() == Some("bbbb"),
            "the summary shows the replaced value's tail"
        );
    }

    #[test]
    fn remove_answers_whether_there_was_something() {
        let (_dir, file) = temp_file("remove");
        stored(&file, "openai", "sk-live-0123456789abcdef");
        match remove(&file, "openai") {
            Ok(true) => {}
            other => panic!("the entry must have been removed: {other:?}"),
        }
        match remove(&file, "openai") {
            Ok(false) => {}
            other => panic!("the second removal must answer false: {other:?}"),
        }
    }

    #[test]
    fn remove_on_a_missing_file_is_not_an_error() {
        let file = CredentialsFile::at(PathBuf::from("/nonexistent/replen/credentials.toml"));
        match remove(&file, "openai") {
            Ok(false) => {}
            other => panic!("a missing file has nothing to remove: {other:?}"),
        }
    }

    #[test]
    fn list_on_a_missing_file_is_empty() {
        let file = CredentialsFile::at(PathBuf::from("/nonexistent/replen/credentials.toml"));
        match list(&file) {
            Ok(summaries) => assert_eq!(summaries, []),
            Err(error) => panic!("a missing file must list nothing: {error}"),
        }
    }

    #[test]
    fn the_summary_masks_a_short_value_entirely() {
        let (_dir, file) = temp_file("short");
        stored(&file, "short", "abc");
        let summaries = match list(&file) {
            Ok(summaries) => summaries,
            Err(error) => panic!("the list must be readable: {error}"),
        };
        assert_eq!(summaries.len(), 1);
        assert!(
            summaries[0].tail().to_string() == "********",
            "a short value is masked entirely"
        );
        assert!(
            !summaries[0].to_string().contains("abc"),
            "the short value leaked"
        );
    }

    #[test]
    fn keyring_set_remove_and_migrate_never_print_the_value() {
        let (_dir, file) = temp_file("keyring-migrate");
        stored(&file, "openai", "sk-file-0123456789abcdef");
        stored(&file, "anthropic", "sk-file-fedcba9876543210");
        let keyring = crate::replen_secrets::keyring::MemoryKeyring::new();
        let summary = set_keyring(
            &keyring,
            "replen",
            "groq",
            Cursor::new("sk-keyring-0123456789abcd\n"),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "keyring set"));
        assert!(matches!(summary.source(), Source::Keyring));
        assert!(!summary.to_string().contains("sk-keyring"));
        let resolved = crate::replen_secrets::Broker::new()
            .with_keyring(Box::new(keyring.clone()))
            .with_file(CredentialsFile::at(PathBuf::from("/nonexistent/c")))
            .resolve(&ProviderEntry::new("groq"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "keyring resolves first"));
        assert_eq!(resolved.source(), &Source::Keyring);
        assert_eq!(resolved.expose(), "sk-keyring-0123456789abcd");

        let migrated = migrate_to_keyring(&file, &keyring, "replen")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "migrate"));
        assert_eq!(migrated, vec!["anthropic".to_owned(), "openai".to_owned()]);
        let remaining =
            list(&file).unwrap_or_else(|error| panic!("{}: {error:?}", "list after migrate"));
        assert!(remaining.is_empty(), "file entries moved: {remaining:?}");
        for provider in ["openai", "anthropic", "groq"] {
            match keyring.get("replen", provider) {
                crate::replen_secrets::keyring::KeyringOutcome::Found(_) => {}
                other => panic!("keyring lost {provider}: {other:?}"),
            }
        }
        assert!(
            remove_keyring(&keyring, "replen", "groq")
                .unwrap_or_else(|error| panic!("{}: {error:?}", "remove"))
        );
        assert!(
            !remove_keyring(&keyring, "replen", "groq")
                .unwrap_or_else(|error| panic!("{}: {error:?}", "remove absent"))
        );
    }

    #[test]
    fn unavailable_keyring_write_refuses_and_leaves_file_intact() {
        let (_dir, file) = temp_file("keyring-unavailable");
        stored(&file, "openai", "sk-file-0123456789abcdef");
        let error = set_keyring(
            &crate::replen_secrets::keyring::UnavailableKeyring,
            "replen",
            "groq",
            Cursor::new("sk-canary-0123456789abcdef"),
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "unavailable keyring write"));
        assert_eq!(error.code(), "secret.unreadable");
        assert!(!error.to_string().contains("sk-canary"));
        let error = migrate_to_keyring(
            &file,
            &crate::replen_secrets::keyring::UnavailableKeyring,
            "replen",
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "unavailable migrate"));
        assert!(!error.to_string().contains("sk-file"));
        let summaries =
            list(&file).unwrap_or_else(|error| panic!("{}: {error:?}", "file still intact"));
        assert_eq!(summaries.len(), 1);
        assert!(
            !remove_keyring(
                &crate::replen_secrets::keyring::UnavailableKeyring,
                "replen",
                "openai"
            )
            .err()
            .unwrap_or_else(|| panic!("{}", "unavailable remove"))
            .to_string()
            .contains("sk-file")
        );
    }
}
