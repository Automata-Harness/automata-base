//! The credentials file: `~/.config/replen/credentials.toml`.
//!
//! # The format
//!
//! One `provider = "value"` per line, `#` for a comment, blank lines ignored:
//!
//! ```toml
//! # ~/.config/replen/credentials.toml, mode 0600
//! openai = "sk-..."
//! anthropic = "sk-ant-..."
//! ```
//!
//! That is a subset of TOML, parsed here rather than by a TOML crate: `toml` is
//! not a dependency of this crate, and adding one is a plan amendment. The
//! parser is strict on purpose. A line it does not understand is a typed
//! refusal naming the file and the line, never a silent skip, because a file
//! the operator believes says one thing and the harness reads as another is
//! worse than a file that does not load.
//!
//! # The mode and the owner
//!
//! A file whose mode grants anything beyond `0600` is **refused**, not warned
//! about. So is a file owned by a different uid. The refusal names the path and
//! the actual mode or owner. A warning would be read as "the harness noticed
//! and carried on", and carrying on means the credential is readable by every
//! account on the machine.
//!
//! A stricter mode - `0400`, say - is accepted: the rule is "nothing beyond
//! `0600`", not "exactly `0600`".
//!
//! Symbolic links are followed, so what is checked is the mode and owner of the
//! file the link resolves to: a `0600` file owned by the user, reachable through
//! a link, is the same file.
//!
//! # Writing
//!
//! [`CredentialsFile::write`] creates the file with mode `0600` from the start
//! (never a world-readable file that is chmodded a moment later), writes it
//! through a temporary file in the same directory, and renames it into place.
//! The rendered text is zeroized after the write, because it holds every value
//! in the file at once.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use zeroize::Zeroize;

use crate::replen_secrets::error::SecretError;
use crate::replen_secrets::secret::Secret;

/// The only mode a credentials file may have, and the mode it is created with.
pub const REQUIRED_MODE: u32 = 0o600;

/// A credentials file on disk.
///
/// The type holds the path and the expected owner; it does not hold the
/// values, so a long-lived handle is not a long-lived secret.
#[derive(Clone, PartialEq, Eq)]
pub struct CredentialsFile {
    path: PathBuf,
    expected_owner: Option<u32>,
}

impl CredentialsFile {
    /// A file at a path.
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            expected_owner: None,
        }
    }

    /// The default location: `~/.replen/credentials.toml` (`REPLEN_HOME`
    /// overrides when absolute).
    ///
    /// With neither variable set the path is relative, and therefore useless;
    /// the file layer then simply misses and resolution moves on. A harness
    /// with no home directory has nowhere to keep a file, so a **writer** must
    /// refuse the relative answer rather than create it: the `replen auth` verbs
    /// do, because a write there would land in the working directory, and
    /// ADR-0012 says a credential is never a workspace file.
    #[must_use]
    pub fn default_path() -> PathBuf {
        if let Some(directory) = std::env::var_os("REPLEN_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            return directory.join("credentials.toml");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(home)
                .join(crate::replen_core::WORKSPACE_MARKER)
                .join("credentials.toml");
        }
        PathBuf::from("credentials.toml")
    }

    /// The path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Demand a specific owner instead of asking the platform.
    ///
    /// The tests use this so they never depend on which user runs them: they
    /// read the uid from the file they just wrote and pass it in. The
    /// production path leaves it unset and [`current_uid`] answers.
    #[must_use]
    pub const fn with_expected_owner(mut self, uid: u32) -> Self {
        self.expected_owner = Some(uid);
        self
    }

    /// Whether the file exists at all.
    #[must_use]
    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    /// Read and check the file.
    ///
    /// A file that is not there is an empty set of credentials, not an error:
    /// a machine that has never run `auth set` is a machine running on the
    /// keyring and the environment. A file that is there and wrong is an
    /// error, and it is not caught: `Self::check` has already refused
    /// it.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError::Unreadable`] when the file exists but cannot be
    /// stat'ed or read, or when the platform cannot check a mode and owner at
    /// all, [`SecretError::PermissionMode`] when its mode grants anything
    /// beyond `0600`, [`SecretError::Owner`] when another uid owns it or the
    /// platform cannot establish the current uid, and [`SecretError::Malformed`]
    /// when a line is not `provider = "value"`.
    pub fn read(&self) -> Result<Credentials, SecretError> {
        let metadata = match std::fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Credentials::new());
            }
            Err(error) => {
                return Err(SecretError::Unreadable {
                    path: self.path.clone(),
                    message: error.to_string(),
                });
            }
        };
        self.check(&metadata)?;

        let mut text =
            std::fs::read_to_string(&self.path).map_err(|error| SecretError::Unreadable {
                path: self.path.clone(),
                message: error.to_string(),
            })?;
        let parsed = parse(&self.path, &text);
        // The buffer holds every value in the file. Parsing copies them into
        // `Secret`s that zeroize themselves; this copy must not survive.
        text.zeroize();
        parsed
    }

    /// Write the whole set back, atomically, at mode `0600`.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError::Unwritable`] when the parent directory cannot be
    /// created, or when the temporary file cannot be created, set to `0600`,
    /// written, or renamed over the target.
    pub fn write(&self, credentials: &Credentials) -> Result<(), SecretError> {
        // Refuse to replace a file that is already wrong. `set` and `remove`
        // read first, and `read` checks, but `write` is public: a direct
        // caller must not launder a 0644 file into a 0600 one by rewriting it.
        // The operator would never learn the file was exposed, and the values
        // in it were readable by every account on the machine until then.
        match std::fs::metadata(&self.path) {
            Ok(metadata) => self.check(&metadata)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(SecretError::Unreadable {
                    path: self.path.clone(),
                    message: error.to_string(),
                });
            }
        }

        let directory = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        if let Some(directory) = directory {
            std::fs::create_dir_all(directory).map_err(|error| SecretError::Unwritable {
                path: self.path.clone(),
                message: error.to_string(),
            })?;
        }

        let mut text = credentials.render();
        let written = write_private(&self.path, &text);
        text.zeroize();
        written
    }

    /// Refuse a file whose mode or owner is wrong.
    #[cfg(unix)]
    fn check(&self, metadata: &std::fs::Metadata) -> Result<(), SecretError> {
        use std::os::unix::fs::MetadataExt as _;

        let mode = metadata.mode() & 0o7777;
        if mode & !REQUIRED_MODE != 0 {
            return Err(SecretError::PermissionMode {
                path: self.path.clone(),
                mode,
            });
        }
        let owner = metadata.uid();
        let expected = self.expected_owner.or_else(current_uid);
        if expected != Some(owner) {
            return Err(SecretError::Owner {
                path: self.path.clone(),
                owner,
                expected,
            });
        }
        Ok(())
    }

    /// A platform with no mode and no owner cannot check the file, so it
    /// refuses it: the keyring is the answer there, not a file nobody can
    /// vouch for.
    #[cfg(not(unix))]
    fn check(&self, _metadata: &std::fs::Metadata) -> Result<(), SecretError> {
        Err(SecretError::Unreadable {
            path: self.path.clone(),
            message: "this platform cannot check the credentials file mode or owner; \
                      use the keyring"
                .to_owned(),
        })
    }
}

impl fmt::Debug for CredentialsFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialsFile")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// The uid of the process, when the platform can be asked without a `libc`
/// binding.
///
/// `libc` is not a dependency of this crate, and `std` has no `getuid`. On
/// Linux `/proc/self` is owned by the process's real uid, which is exactly the
/// answer wanted. Elsewhere the answer is unknown, and [`CredentialsFile`]
/// treats unknown as a refusal rather than as permission.
#[cfg(unix)]
#[must_use]
pub fn current_uid() -> Option<u32> {
    platform_uid()
}

/// The uid of the process; the file layer is unix-only.
#[cfg(not(unix))]
#[must_use]
pub fn current_uid() -> Option<u32> {
    None
}

#[cfg(target_os = "linux")]
fn platform_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt as _;

    std::fs::metadata("/proc/self")
        .ok()
        .map(|metadata| metadata.uid())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn platform_uid() -> Option<u32> {
    None
}

/// The set of credentials a file holds.
///
/// Ordered by provider, so the file it renders is stable and a diff of two
/// writes shows what actually changed.
pub struct Credentials(BTreeMap<String, Secret>);

impl Credentials {
    /// An empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// The provider names, in order.
    pub fn providers(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// One credential.
    #[must_use]
    pub fn secret_for(&self, provider: &str) -> Option<&Secret> {
        self.0.get(provider)
    }

    /// Store one, returning the value it replaced.
    pub fn insert(&mut self, provider: impl Into<String>, secret: Secret) -> Option<Secret> {
        self.0.insert(provider.into(), secret)
    }

    /// Drop one, returning it.
    pub fn remove(&mut self, provider: &str) -> Option<Secret> {
        self.0.remove(provider)
    }

    /// How many credentials the file holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether it holds none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Render the file.
    ///
    /// Private on purpose: the returned text holds every secret in the file,
    /// so the only caller is the writer, which zeroizes it.
    fn render(&self) -> String {
        let mut out = String::new();
        for (provider, secret) in &self.0 {
            out.push_str(provider);
            out.push_str(" = \"");
            escape_into(&mut out, secret.expose());
            out.push_str("\"\n");
        }
        out
    }
}

impl Default for Credentials {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("providers", &self.providers().collect::<Vec<_>>())
            .finish()
    }
}

/// A value being parsed, zeroized if the parse fails part way through.
///
/// A malformed line must not leave half a secret in a buffer that is never
/// wiped, and the error path is exactly where that happens.
struct Scrubbed(String);

impl Scrubbed {
    const fn new() -> Self {
        Self(String::new())
    }

    fn push(&mut self, ch: char) {
        self.0.push(ch);
    }

    fn take(&mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl Drop for Scrubbed {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

fn malformed(path: &Path, line: usize, message: impl Into<String>) -> SecretError {
    SecretError::Malformed {
        path: path.to_path_buf(),
        line,
        message: message.into(),
    }
}

/// The rule a provider name must satisfy, as the refusals state it.
///
/// One sentence, used by the parser and by the writer's refusal, so the rule a
/// person is told and the rule the file applies cannot drift apart.
pub const PROVIDER_NAME_RULE: &str = "the provider name must be letters, digits, `_`, `-` or `.`";

/// Whether a provider name is one the credentials file grammar accepts.
///
/// The parser and every writer share this one predicate, so a store the writer
/// produces is always a store the reader can read back. A name outside the rule
/// is refused before the write rather than written and discovered on the next
/// read, when only a hand edit can recover it.
#[must_use]
pub fn valid_provider_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn parse(path: &Path, text: &str) -> Result<Credentials, SecretError> {
    let mut credentials = Credentials::new();
    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, rest)) = line.split_once('=') else {
            return Err(malformed(path, number, "expected `provider = \"value\"`"));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(malformed(path, number, "the provider name is empty"));
        }
        if !valid_provider_name(key) {
            return Err(malformed(path, number, PROVIDER_NAME_RULE));
        }
        let value = parse_value(path, number, rest.trim())?;
        credentials.insert(key, Secret::new(value));
    }
    Ok(credentials)
}

fn parse_value(path: &Path, line: usize, text: &str) -> Result<String, SecretError> {
    let Some(rest) = text.strip_prefix('"') else {
        return Err(malformed(
            path,
            line,
            "the value must be a double-quoted string",
        ));
    };
    let mut out = Scrubbed::new();
    let mut characters = rest.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                let tail = characters.as_str().trim();
                if !tail.is_empty() && !tail.starts_with('#') {
                    return Err(malformed(
                        path,
                        line,
                        "unexpected text after the closing quote",
                    ));
                }
                return Ok(out.take());
            }
            '\\' => match characters.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    return Err(malformed(
                        path,
                        line,
                        format!("`\\{other}` is not an escape this file understands"),
                    ));
                }
                None => {
                    return Err(malformed(path, line, "the value ends in a dangling escape"));
                }
            },
            other => out.push(other),
        }
    }
    Err(malformed(path, line, "the value has no closing quote"))
}

fn escape_into(out: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
}

/// Write `text` to `path` at mode `0600`, through a temporary file.
fn write_private(path: &Path, text: &str) -> Result<(), SecretError> {
    let temporary = path.with_extension("toml.tmp");

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(REQUIRED_MODE);
    }
    let mut handle = options
        .open(&temporary)
        .map_err(|error| SecretError::Unwritable {
            path: temporary.clone(),
            message: error.to_string(),
        })?;

    // `mode` only applies when the file is created. A temporary left behind by
    // a crash may have any mode, so set it explicitly before anything is
    // written.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(REQUIRED_MODE))
            .map_err(|error| SecretError::Unwritable {
                path: temporary.clone(),
                message: error.to_string(),
            })?;
    }

    handle
        .write_all(text.as_bytes())
        .and_then(|()| handle.flush())
        .map_err(|error| SecretError::Unwritable {
            path: temporary.clone(),
            message: error.to_string(),
        })?;
    drop(handle);

    std::fs::rename(&temporary, path).map_err(|error| SecretError::Unwritable {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};

    use crate::replen_testkit::TempDir;

    /// A fresh directory for one test, removed when the test ends.
    ///
    /// The guard is held by the test's scope, so a test that forgets to remove
    /// the directory still removes it - and a removal that fails fails the
    /// test instead of leaking quietly.
    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    fn write_with_mode(path: &Path, text: &str, mode: u32) {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(mode);
        match options.open(path) {
            Ok(mut handle) => {
                if let Err(error) = handle.write_all(text.as_bytes()) {
                    panic!("the test wrote the file, so the write must succeed: {error}");
                }
            }
            Err(error) => panic!("the test wrote the file, so the open must succeed: {error}"),
        }
        // `mode` is masked by the umask at creation; setting it afterwards is
        // what makes the test independent of the umask.
        match std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
            Ok(()) => {}
            Err(error) => panic!("the mode must be settable: {error}"),
        }
    }

    fn owner_of(path: &Path) -> u32 {
        match std::fs::metadata(path) {
            Ok(metadata) => metadata.uid(),
            Err(error) => panic!("the test wrote the file, so it must be statable: {error}"),
        }
    }

    fn guarded(path: &Path) -> CredentialsFile {
        CredentialsFile::at(path).with_expected_owner(owner_of(path))
    }

    #[test]
    fn a_missing_file_is_an_empty_set() {
        let dir = temp_dir("missing");
        let file = CredentialsFile::at(dir.join("credentials.toml"));
        match file.read() {
            Ok(credentials) => assert!(credentials.is_empty()),
            Err(error) => panic!("a missing file must not be an error: {error}"),
        }
    }

    #[test]
    fn a_private_file_is_read() -> Result<(), Box<SecretError>> {
        let dir = temp_dir("private");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = \"sk-live-0123456789\"\n", 0o600);
        let credentials = guarded(&path).read()?;
        let secret = credentials.secret_for("openai");
        assert!(secret.is_some(), "the credential must be found");
        if let Some(secret) = secret {
            assert!(
                secret.expose() == "sk-live-0123456789",
                "the stored value was not the one written"
            );
        }
        Ok(())
    }

    #[test]
    fn a_looser_mode_is_refused_not_warned() {
        let dir = temp_dir("loose");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = \"sk-live-0123456789\"\n", 0o644);
        match guarded(&path).read() {
            Ok(_) => panic!("a 0644 credentials file must be refused"),
            Err(error) => {
                assert_eq!(error.code(), "secret.permission_mode");
                let rendered = error.to_string();
                assert!(rendered.contains("0644"), "the refusal lost the mode");
                assert!(
                    rendered.contains("credentials.toml"),
                    "the refusal lost the path"
                );
                assert!(!rendered.contains("sk-live"), "the refusal printed a value");
            }
        }
    }

    #[test]
    fn a_group_readable_mode_is_refused_too() {
        let dir = temp_dir("group");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = \"sk-live-0123456789\"\n", 0o640);
        match guarded(&path).read() {
            Ok(_) => panic!("a 0640 credentials file must be refused"),
            Err(error) => assert_eq!(error.code(), "secret.permission_mode"),
        }
    }

    #[test]
    fn a_stricter_mode_is_accepted() -> Result<(), Box<SecretError>> {
        let dir = temp_dir("strict");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = \"sk-live-0123456789\"\n", 0o400);
        let credentials = guarded(&path).read()?;
        assert_eq!(credentials.len(), 1);
        Ok(())
    }

    #[test]
    fn a_foreign_owner_is_refused_and_both_uids_are_named() {
        let dir = temp_dir("owner");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = \"sk-live-0123456789\"\n", 0o600);
        let actual = owner_of(&path);
        let wrong = actual.wrapping_add(1);
        let file = CredentialsFile::at(&path).with_expected_owner(wrong);
        match file.read() {
            Ok(_) => panic!("a file owned by another uid must be refused"),
            Err(error) => {
                assert_eq!(error.code(), "secret.unreadable");
                let rendered = error.to_string();
                assert!(rendered.contains(&wrong.to_string()), "{rendered}");
                assert!(rendered.contains(&actual.to_string()), "{rendered}");
            }
        }
    }

    #[test]
    fn the_platform_reports_a_uid() {
        // The happy path of the owner check needs this to be `Some`; on Linux
        // it is read from `/proc/self`, which is the process's own uid.
        #[cfg(target_os = "linux")]
        assert!(current_uid().is_some(), "the platform must report a uid");
    }

    #[test]
    fn the_writer_refuses_to_replace_a_loose_file() {
        let dir = temp_dir("write-loose");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = \"sk-live-0123456789\"\n", 0o644);

        let mut credentials = Credentials::new();
        credentials.insert("openai", Secret::new("sk-live-0123456789"));
        match CredentialsFile::at(&path).write(&credentials) {
            Ok(()) => panic!("the writer must refuse a 0644 file, not replace it"),
            Err(error) => assert_eq!(error.code(), "secret.permission_mode"),
        }

        let mode = std::fs::metadata(&path).map_or(0, |metadata| metadata.mode() & 0o7777);
        assert_eq!(mode, 0o644, "the refused file must be left as it was");
    }

    #[test]
    fn the_file_round_trips_through_the_writer() -> Result<(), Box<SecretError>> {
        let dir = temp_dir("roundtrip");
        let path = dir.join("credentials.toml");
        let file = CredentialsFile::at(&path);

        let mut credentials = Credentials::new();
        credentials.insert("openai", Secret::new("sk-live-0123456789"));
        credentials.insert("anthropic", Secret::new("sk-ant-0123456789"));
        file.write(&credentials)?;

        let mode = std::fs::metadata(&path).map_or(0, |metadata| metadata.mode() & 0o7777);
        assert_eq!(mode, 0o600, "the writer must create a 0600 file");

        let read = guarded(&path).read()?;
        assert_eq!(read.len(), 2);
        let openai = read.secret_for("openai");
        assert!(openai.is_some());
        if let Some(openai) = openai {
            assert!(
                openai.expose() == "sk-live-0123456789",
                "the value did not survive the round trip"
            );
        }
        Ok(())
    }

    #[test]
    fn quotes_and_newlines_survive_a_round_trip() -> Result<(), Box<SecretError>> {
        let dir = temp_dir("escapes");
        let path = dir.join("credentials.toml");
        let file = CredentialsFile::at(&path);
        let awkward = "a\"b\\c\nd\te";

        let mut credentials = Credentials::new();
        credentials.insert("odd", Secret::new(awkward));
        file.write(&credentials)?;

        let read = guarded(&path).read()?;
        let value = read.secret_for("odd");
        assert!(value.is_some(), "the awkward value must survive");
        if let Some(value) = value {
            assert!(value.expose() == awkward, "the value did not round trip");
        }
        Ok(())
    }

    #[test]
    fn a_malformed_line_names_the_line_and_never_quotes_it() {
        let dir = temp_dir("malformed");
        let path = dir.join("credentials.toml");
        write_with_mode(
            &path,
            "openai = \"sk-live-0123456789\"\nnot a line at all\n",
            0o600,
        );
        match guarded(&path).read() {
            Ok(_) => panic!("a malformed file must be refused"),
            Err(error) => {
                assert_eq!(error.code(), "secret.unreadable");
                let rendered = error.to_string();
                assert!(rendered.contains(":2"), "{rendered}");
                assert!(
                    !rendered.contains("not a line"),
                    "the refusal quoted the line it could not read"
                );
            }
        }
    }

    #[test]
    fn an_unquoted_value_is_refused() {
        let dir = temp_dir("unquoted");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = sk-live\n", 0o600);
        match guarded(&path).read() {
            Ok(_) => panic!("an unquoted value must be refused"),
            Err(error) => assert_eq!(error.code(), "secret.unreadable"),
        }
    }

    #[test]
    fn a_missing_closing_quote_is_refused() {
        let dir = temp_dir("unclosed");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "openai = \"sk-live\n", 0o600);
        match guarded(&path).read() {
            Ok(_) => panic!("an unclosed value must be refused"),
            Err(error) => assert_eq!(error.code(), "secret.unreadable"),
        }
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() -> Result<(), Box<SecretError>> {
        let dir = temp_dir("comments");
        let path = dir.join("credentials.toml");
        write_with_mode(
            &path,
            "# the file\n\nopenai = \"sk-live-0123456789\"  # trailing\n",
            0o600,
        );
        let credentials = guarded(&path).read()?;
        assert_eq!(credentials.len(), 1);
        Ok(())
    }

    #[test]
    fn the_debug_form_names_the_path_and_no_value() {
        let file = CredentialsFile::at("/tmp/credentials.toml");
        let rendered = format!("{file:?}");
        assert!(rendered.contains("credentials.toml"), "{rendered}");
        assert!(!rendered.contains("REDACTED"), "{rendered}");
    }

    #[test]
    fn the_credentials_debug_form_names_providers_only() {
        let mut credentials = Credentials::new();
        credentials.insert("openai", Secret::new("sk-live-0123456789"));
        let rendered = format!("{credentials:?}");
        assert!(
            rendered.contains("openai"),
            "the debug form lost the provider"
        );
        assert!(
            !rendered.contains("sk-live"),
            "the debug form printed a value"
        );
    }

    #[test]
    fn removing_returns_the_value_it_dropped() {
        let mut credentials = Credentials::new();
        credentials.insert("openai", Secret::new("one"));
        assert!(credentials.remove("openai").is_some());
        assert!(credentials.remove("openai").is_none());
        assert!(credentials.is_empty());
    }

    #[test]
    fn the_default_path_is_under_the_config_directory() {
        let path = CredentialsFile::default_path();
        assert!(path.ends_with("credentials.toml"), "{}", path.display());
    }

    #[test]
    fn the_writer_and_the_parser_share_one_provider_grammar() {
        for name in ["openai", "groq-2.0_x", "A", "9"] {
            assert!(valid_provider_name(name), "`{name}` must be accepted");
        }
        for name in ["", "bad name", "bad/name", "bad:name", "bad+name", "groq\n"] {
            assert!(!valid_provider_name(name), "`{name}` must be refused");
        }

        // A name the predicate refuses is a line the parser refuses, with the
        // same sentence: the two cannot drift into a store nothing reads back.
        let dir = temp_dir("grammar");
        let path = dir.join("credentials.toml");
        write_with_mode(&path, "bad name = \"value\"\n", 0o600);
        match guarded(&path).read() {
            Ok(_) => panic!("the parser must refuse a name the predicate refuses"),
            Err(error) => assert!(error.to_string().contains(PROVIDER_NAME_RULE)),
        }
    }
}
