//! Writing one key in one layer, without touching a byte the editor does not
//! have to touch.
//!
//! `<marker>/workspace.toml` is not a generated file. Its comment blocks are the
//! documentation for every key, and the module documentation of this crate
//! leans on them. A writer that parsed a layer file into a [`toml::Table`] and
//! serialized it back would destroy every comment in it, silently, on the first
//! write. So the writer is a **surgical text edit**:
//!
//! - a key that already exists is replaced in place; the line, its
//!   indentation, its neighbours and every comment byte stay as they were;
//! - a key that does not exist is inserted into the section that owns it, or in
//!   a new section at the end, again leaving every existing byte alone;
//! - everything the editor cannot do safely is a typed refusal and **nothing is
//!   written**.
//!
//! Four properties are the reason this module exists, and the tests are about
//! them:
//!
//! - **A comment cannot be destroyed.** After one write, the file differs on
//!   the line that carries the value and nowhere else; a test compares every
//!   line of a real comment block byte for byte.
//! - **A lost update is refused.** The caller sends the content hash it read
//!   with `explain`; a file that has changed since (or a key that has appeared)
//!   is a [`WriteError::Conflict`], not an overwrite.
//! - **A secret is not a setting.** A key path whose name points at the
//!   credentials store is refused by name, before the layer is even read, and
//!   the wire type has no field that could name a different destination.
//! - **A failure leaves nothing half-written.** The new bytes go to a temporary
//!   file in the same directory, are flushed, and are renamed over the target;
//!   a failure before the rename removes the temporary file and leaves the
//!   target exactly as it was.
//!
//! # What the editor refuses
//!
//! The shape is a text edit, not a parser round trip, so there are file shapes
//! it does not understand and will not guess at: a value that spans more than
//! one line, a table array (`[[...]]`), an inline table, a key spelled with a
//! quoted component that itself contains a dot, a key defined more than once in
//! the layer, and any file that is not valid TOML to begin with. Each is a
//! typed refusal naming the file; none of them is a silent default.
//!
//! # Where a write lands
//!
//! A [`Writer`] is built for one layer directory. A workspace writer is built
//! from the workspace root and only ever reads and writes `<root>/<marker>/*.toml`:
//! the project layer (`<root>/<marker>/projects/<name>`) is a different directory, so
//! it is not reachable from this type. The files [`FOREIGN`] names belong to
//! other crates, and the global layer's [`GLOBAL_FOREIGN`] names the user's
//! credentials store: neither list is read or written here, and the layer
//! decides which list applies. `replen-secrets` is the credentials file's only
//! reader (ADR-0012), so a global write must not even parse it.
//!
//! The global layer is the CLI's, not a client's (ADR-0012 decision 4): a
//! [`Layer::Global`] writer exists because a person at a shell may write it, and
//! the protocol's layer enum has no such variant.
//!
//! # The hash is an optimistic conflict check
//!
//! [`content_hash`] is FNV-1a 64 rendered as sixteen hex characters. It detects
//! a concurrent edit; it is not a security boundary, and it must not be treated
//! as one. A caller that can write the file can also collide the hash, and a
//! caller that can write the file does not need the daemon to do it. What the
//! hash buys is the ordinary case the settings surface creates: two clients read
//! `explain`, both edit, the first saves, and the second is told the file moved
//! instead of clobbering the first edit.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use toml::Value;

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_permissions::{Decision, PermissionError, Rule, Scope};

use crate::replen_config::document::{Document, known_paths};
use crate::replen_config::error::{ConfigError, Line, Origin, Suggestions};
use crate::replen_config::resolve::{
    Explanation, FOREIGN, GLOBAL_FOREIGN, defaults_table, global_config_dir,
};

/// Which layer a write lands in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// `$XDG_CONFIG_HOME/replen` or `~/.config/replen`. The CLI may write it; a
    /// client may not.
    Global,
    /// `<workspace>/<marker>`. The only layer a client may write.
    Workspace,
}

impl Layer {
    /// The word a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Workspace => "workspace",
        }
    }
}

impl fmt::Display for Layer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A key path that names the credentials store.
///
/// A credential is not a setting (ADR-0012 decision 4), so the writer refuses a
/// key whose path points at the user's store **by name**, before it reads a
/// layer. The list is deliberately a list of names and not a path: `replen-config`
/// must never learn where the credentials file is, and a refusal that named the
/// path would be the beginning of that knowledge.
///
/// The match is one path component, case-insensitively. `providers.catalog.x.api_key`
/// and `credentials.openai` are both refused, and so is `auth.token`. The two
/// typed reference fields (`providers.catalog.<name>.credential` and
/// `mcp.servers.<name>.credential`) are the explicit exception: they hold a
/// broker key or environment variable name, never a value, and resolution
/// validates the reference shape.
const CREDENTIAL_WORDS: &[&str] = &[
    "api_key",
    "apikey",
    "auth",
    "credential",
    "credentials",
    "key",
    "secret",
    "secrets",
    "token",
];

/// The rendered value of a key no layer sets and a write would create.
///
/// It is a rendering for a person, like every other value `explain` prints and
/// never re-reads: [`crate::replen_config::Resolved::explain`] answers a set key with its
/// effective value, and this is the answer for a key that has none yet.
pub const UNSET: &str = "unset";

/// Every key that is read when a daemon starts and cannot be changed under a
/// live one.
///
/// A client that accepted one of these and did nothing would be the setting
/// that lies, so the daemon refuses them by name and points at the CLI and a
/// restart. The list is here because it belongs with the writer's vocabulary,
/// not because the writer refuses them: the CLI is allowed to write them.
pub const STARTUP_ONLY: &[&str] = &[
    "workspace.name",
    "workspace.state_dir",
    "workspace.cache_dir",
];

/// A key path that the settings surface will not write.
///
/// Every variant names the key, and the file when a file is what failed, so a
/// refusal can be printed without a second sentence explaining it.
#[derive(Debug)]
pub enum WriteError {
    /// The key path names the credentials store.
    Credential {
        /// The key that was asked for.
        key: String,
    },
    /// The key is not part of the configuration schema.
    UnknownKey {
        /// The key that was asked for.
        key: String,
        /// The nearest known keys.
        suggestions: Suggestions,
    },
    /// The key names a table, not a value a layer may carry.
    NotALeaf {
        /// The key that was asked for.
        key: String,
    },
    /// The key is defined more than once in this layer, so a write cannot say
    /// which definition it is replacing.
    Duplicate {
        /// The key that was asked for.
        key: String,
        /// Every file that defines it.
        files: Vec<PathBuf>,
    },
    /// The layer contains a shape this editor does not understand.
    Unsupported {
        /// The file whose shape was not understood.
        path: PathBuf,
        /// The key that was being written, when the refusal is about it.
        key: String,
        /// What the editor could not do, in one sentence.
        detail: String,
    },
    /// The file changed since the caller read it, or the key appeared.
    Conflict {
        /// The key that was being written.
        key: String,
        /// The file the caller's hash was about.
        path: PathBuf,
        /// The hash the caller sent, absent when it read no file.
        expected: Option<String>,
        /// The hash the file has now, absent when it does not exist.
        found: Option<String>,
    },
    /// The edited document would not parse, or would not validate against the
    /// schema. Nothing was written.
    Invalid {
        /// The file that would have been written.
        path: PathBuf,
        /// The key that was being written.
        key: String,
        /// The validation refusal, which names the line and the key.
        ///
        /// Boxed because `WriteError` is returned by `?` on every write path,
        /// and a refusal carrying a 128-byte error inline in every `Result`
        /// makes the happy path pay for the failure.
        source: Box<ConfigError>,
    },
    /// A `[permissions]` entry is not a rule the broker could read.
    ///
    /// The grammar belongs to `replen-permissions`; this check is the same
    /// `Rule::from_setting` the broker consumes, so a write and the next
    /// explain cannot disagree. Nothing was written.
    Permission {
        /// The key that was being written.
        key: String,
        /// The entry as it was written.
        entry: String,
        /// Why the broker refused it.
        source: Box<PermissionError>,
    },
    /// The target file belongs to another crate.
    Foreign {
        /// The file that would have been written.
        path: PathBuf,
    },
    /// The layer directory could not be read or the file could not be written.
    Io {
        /// The path that failed.
        path: PathBuf,
        /// What the filesystem said.
        source: std::io::Error,
    },
}

impl fmt::Display for WriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Credential { key } => write!(
                formatter,
                "`{key}` names the credentials store: a secret is not a setting, and a client \
                 writes the workspace layer only; use `replen auth set` for a credential"
            ),
            Self::UnknownKey { key, suggestions } => {
                write!(formatter, "`{key}` is not a configuration key{suggestions}")
            }
            Self::NotALeaf { key } => write!(
                formatter,
                "`{key}` names a table, not a value: set one of its keys instead"
            ),
            Self::Duplicate { key, files } => {
                let files: Vec<String> = files
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect();
                write!(
                    formatter,
                    "`{key}` is defined more than once in this layer ({}): remove one before \
                     editing it, because the editor cannot say which one it would replace",
                    files.join(", ")
                )
            }
            Self::Unsupported { path, key, detail } => {
                if key.is_empty() {
                    write!(formatter, "{}: {detail}", path.display())
                } else {
                    write!(
                        formatter,
                        "{}: cannot edit `{key}`: {detail}",
                        path.display()
                    )
                }
            }
            Self::Conflict {
                key,
                path,
                expected,
                found,
            } => write!(
                formatter,
                "`{key}` was not written: {} changed since it was read (expected {}, found {}); \
                 explain it again and retry",
                path.display(),
                expected.as_deref().unwrap_or("no file"),
                found.as_deref().unwrap_or("no file"),
            ),
            Self::Invalid { path, key, source } => write!(
                formatter,
                "`{key}` was not written: the edit of {} would not validate: {source}",
                path.display()
            ),
            Self::Permission { key, source, .. } => {
                write!(formatter, "`{key}` was not written: {source}")
            }
            Self::Foreign { path } => write!(
                formatter,
                "{} belongs to another crate and is not a settings file",
                path.display()
            ),
            Self::Io { path, source } => {
                write!(formatter, "{}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid { source, .. } => Some(source.as_ref()),
            Self::Permission { source, .. } => Some(source.as_ref()),
            Self::Io { source, .. } => Some(source),
            Self::Credential { .. }
            | Self::UnknownKey { .. }
            | Self::NotALeaf { .. }
            | Self::Duplicate { .. }
            | Self::Unsupported { .. }
            | Self::Conflict { .. }
            | Self::Foreign { .. } => None,
        }
    }
}

impl WriteError {
    /// The key the refusal is about, when it is about one.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Credential { key }
            | Self::UnknownKey { key, .. }
            | Self::NotALeaf { key }
            | Self::Duplicate { key, .. }
            | Self::Conflict { key, .. }
            | Self::Permission { key, .. }
            | Self::Invalid { key, .. } => Some(key),
            Self::Unsupported { key, .. } if !key.is_empty() => Some(key),
            Self::Unsupported { .. } | Self::Foreign { .. } | Self::Io { .. } => None,
        }
    }

    /// The file the refusal is about, when it is about one.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Unsupported { path, .. }
            | Self::Conflict { path, .. }
            | Self::Invalid { path, .. }
            | Self::Foreign { path }
            | Self::Io { path, .. } => Some(path),
            Self::Credential { .. }
            | Self::UnknownKey { .. }
            | Self::NotALeaf { .. }
            | Self::Duplicate { .. }
            | Self::Permission { .. } => None,
        }
    }
}

/// A layer a write may target.
#[derive(Debug, Clone)]
pub struct Writer {
    directory: PathBuf,
    layer: Layer,
    canonical: bool,
}

impl Writer {
    /// A writer for a workspace's `<marker>` directory.
    ///
    /// The path is `<root>/<marker>` and nothing below it: the project layer is
    /// `<root>/<marker>/projects/<name>`, which this type never joins, so a write
    /// through it cannot land in a project layer.
    #[must_use]
    pub fn workspace(root: &Path) -> Self {
        Self {
            directory: root.join(WORKSPACE_MARKER),
            layer: Layer::Workspace,
            canonical: false,
        }
    }

    /// A writer for the user's global layer, when the environment names one.
    #[must_use]
    pub fn global() -> Option<Self> {
        global_config_dir().map(|directory| Self {
            directory,
            layer: Layer::Global,
            canonical: false,
        })
    }

    /// A writer for one directory, with the layer's name for a report.
    ///
    /// Used by the CLI's `--root` handling and by tests; the two constructors
    /// above are the ones a caller should reach for.
    #[must_use]
    pub fn in_directory(directory: impl Into<PathBuf>, layer: Layer) -> Self {
        Self {
            directory: directory.into(),
            layer,
            canonical: false,
        }
    }

    /// Write only the canonical two-file layer (`config.toml` and
    /// `permissions.toml`), refusing to create or edit legacy split files.
    ///
    /// The CLI uses this mode; legacy tests and migration tooling keep the
    /// compatibility default.
    #[must_use]
    pub const fn canonical(mut self) -> Self {
        self.canonical = true;
        self
    }

    /// Whether this writer targets only the canonical two-file layer.
    #[must_use]
    pub const fn is_canonical(&self) -> bool {
        self.canonical
    }

    /// The directory a write lands in.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Which layer this writer writes.
    #[must_use]
    pub const fn layer(&self) -> Layer {
        self.layer
    }

    /// File names in this layer that another crate owns.
    ///
    /// The workspace layer's are [`FOREIGN`]; the global layer's are
    /// [`GLOBAL_FOREIGN`], `credentials.toml` (whose only reader is
    /// `replen-secrets`) and `trust.toml` (whose only reader is the trust
    /// record). The list is names, never a path:
    /// this crate does not learn where the credentials file is, only what it is
    /// called in a directory the resolver may read.
    const fn foreign(&self) -> &'static [&'static str] {
        match self.layer {
            Layer::Global => GLOBAL_FOREIGN,
            Layer::Workspace => FOREIGN,
        }
    }

    /// The content hash a `config.set` must send to write `key`.
    ///
    /// It is the hash of the file that holds the key, or of the file the write
    /// would target when the key is absent from the layer, or `None` when that
    /// file does not exist yet. A caller reads it from `explain`, sends it back
    /// with the value, and a file that moved in between is a conflict.
    ///
    /// # Errors
    ///
    /// [`WriteError::Credential`] when the key names a credential,
    /// [`WriteError::UnknownKey`] when it is not a schema key,
    /// [`WriteError::NotALeaf`] when it names a table, [`WriteError::Io`] when
    /// a layer file cannot be read, and [`WriteError::Unsupported`] when the
    /// layer's text is a shape this editor cannot scan. [`WriteError::Invalid`]
    /// when the compiled-in defaults cannot be read, which is a defect in this
    /// build.
    pub fn hash_for(&self, key: &str) -> Result<Option<String>, WriteError> {
        let known = self.known()?;
        Self::check_key(key, &known)?;
        let located = self.locate(key)?;
        match located.definitions.first() {
            Some(definition) => {
                let bytes = fs::read(&definition.path).map_err(|source| WriteError::Io {
                    path: definition.path.clone(),
                    source,
                })?;
                Ok(Some(content_hash(&bytes)))
            }
            None => match fs::read(&located.target) {
                Ok(bytes) => Ok(Some(content_hash(&bytes))),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(source) => Err(WriteError::Io {
                    path: located.target,
                    source,
                }),
            },
        }
    }

    /// Explain a key no layer sets, when a write would create it.
    ///
    /// A child of an open map has no value in any layer until someone writes
    /// one. [`crate::replen_config::Resolved::explain`] has nothing to answer for it, and the
    /// settings surface cannot begin to edit a key the daemon will not explain:
    /// it had to refuse `providers.catalog.groq.kind` as "not a configuration
    /// key" while `config set` accepted the same key. So the writer answers the
    /// question the add-a-key row asks - what would a write create, and against
    /// what precondition?
    ///
    /// The answer is exactly that: the value is [`UNSET`], the layer is the file
    /// [`Writer::set`] would target, and the hash is that file's current hash
    /// (`None` when the file does not exist yet). It is the same target and the
    /// same hash `hash_for` returns, so a caller can explain, then write.
    ///
    /// `None` for every key that is not under an open map: an unknown key is
    /// still refused, with the suggestions [`crate::replen_config::Resolved::explain`]
    /// produces, rather than shown as an editable row.
    ///
    /// # Errors
    ///
    /// [`WriteError::Credential`] when the key names a credential - the
    /// explanation path must not become a way to name the store -
    /// [`WriteError::Io`] when a layer file cannot be read,
    /// [`WriteError::Unsupported`] when the layer's text is a shape this editor
    /// cannot scan, and [`WriteError::Invalid`] when the compiled-in defaults
    /// cannot be read, which is a defect in this build.
    pub fn explain_unset(&self, key: &str) -> Result<Option<Explanation>, WriteError> {
        if crate::replen_config::document::open_map_prefix(key).is_none() {
            return Ok(None);
        }
        let known = self.known()?;
        Self::check_key(key, &known)?;
        let located = self.locate(key)?;
        Ok(Some(Explanation {
            key: key.to_owned(),
            value: UNSET.to_owned(),
            layer: Origin::file(located.target),
            alternatives: Vec::new(),
        }))
    }

    /// Set one key in this layer.
    ///
    /// `value` is a TOML value, so a string arrives quoted by the caller's
    /// serializer and a boolean arrives as a boolean. `expected` is the hash
    /// [`Writer::hash_for`] answered when the caller read the key: a file that
    /// changed since is a [`WriteError::Conflict`], and so is a key that
    /// appeared in a file the caller was told was absent.
    ///
    /// # Errors
    ///
    /// [`WriteError`] for every shape this editor will not edit:
    /// [`WriteError::Credential`] for a credential name,
    /// [`WriteError::UnknownKey`] for an unknown key,
    /// [`WriteError::NotALeaf`] for a table, [`WriteError::Permission`] for a
    /// `[permissions]` entry the broker cannot read, [`WriteError::Foreign`]
    /// for a file another crate owns, [`WriteError::Duplicate`] for a key
    /// defined more than once, [`WriteError::Unsupported`] for a document shape
    /// this editor cannot scan, a multi-line value, an array table or an edit
    /// that would leave the key defined more than once,
    /// [`WriteError::Conflict`] for a stale hash, [`WriteError::Invalid`] for a
    /// file that is not UTF-8, an edit that would not validate, or
    /// compiled-in defaults that cannot be read, which is a defect in this
    /// build, and [`WriteError::Io`] for a layer file that cannot be read or
    /// written. Nothing is written for any of them.
    pub fn set(
        &self,
        key: &str,
        value: &Value,
        expected: Option<&str>,
    ) -> Result<WriteOutcome, WriteError> {
        let known = self.known()?;
        Self::check_key(key, &known)?;
        self.check_permission_rules(key, value)?;
        let located = self.locate(key)?;
        let rendered = value.to_string();

        match located.definitions.as_slice() {
            [definition, ..] => Self::set_existing(
                key,
                &rendered,
                expected,
                definition,
                &located.definitions,
                &known,
            ),
            [] => self.set_new(key, &rendered, expected, located.target, &known),
        }
    }

    /// Append one `<action>:<pattern>` entry to this layer's
    /// `permissions.allow` list.
    ///
    /// The entry is validated by the same `Rule::from_setting` the broker
    /// consumes. Existing entries are kept, an entry already present is a
    /// no-op, and a multi-line list is rewritten to a one-line list rather
    /// than refused so a permission accepted from the UI has somewhere to
    /// live even after a hand-formatted list.
    ///
    /// # Errors
    ///
    /// The same typed refusals as [`Writer::set`], plus a malformed list in
    /// the existing file.
    pub fn append_permission_allow(&self, entry: &str) -> Result<WriteOutcome, WriteError> {
        const KEY: &str = "permissions.allow";
        let known = self.known()?;
        Self::check_key(KEY, &known)?;
        let single = Value::Array(vec![Value::String(entry.to_owned())]);
        self.check_permission_rules(KEY, &single)?;
        let located = self.locate(KEY)?;
        if located.definitions.len() > 1 {
            return Err(Self::duplicate(KEY, &located.definitions));
        }
        let Some(definition) = located.definitions.first() else {
            let rendered = Value::Array(vec![Value::String(entry.to_owned())]).to_string();
            let expected = match fs::read(&located.target) {
                Ok(bytes) => Some(content_hash(&bytes)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(source) => {
                    return Err(WriteError::Io {
                        path: located.target,
                        source,
                    });
                }
            };
            return self.set_new(KEY, &rendered, expected.as_deref(), located.target, &known);
        };
        if definition.in_array_table {
            return Err(WriteError::Unsupported {
                path: definition.path.clone(),
                key: KEY.to_owned(),
                detail: "the key sits in an array of tables, which is not a layer shape \
                         this editor targets"
                    .to_owned(),
            });
        }
        let (hash_before, text, mut entries) = Self::permission_allow_list(&definition.path)?;
        if entries.iter().any(|item| item == entry) {
            return Ok(WriteOutcome {
                path: definition.path.clone(),
                created: false,
                hash_before: Some(hash_before.clone()),
                hash_after: hash_before,
            });
        }
        entries.push(entry.to_owned());
        let rendered = Value::Array(entries.into_iter().map(Value::String).collect()).to_string();
        if definition.multiline {
            let mut edited = text;
            edited.replace_range(definition.value.start..definition.value.end, &rendered);
            Self::validate_and_write(KEY, &definition.path, &edited, &known)?;
            Ok(WriteOutcome {
                path: definition.path.clone(),
                created: false,
                hash_before: Some(hash_before),
                hash_after: content_hash(edited.as_bytes()),
            })
        } else {
            Self::set_existing(
                KEY,
                &rendered,
                Some(&hash_before),
                definition,
                &located.definitions,
                &known,
            )
        }
    }

    /// Read the existing `permissions.allow` entries and the file's bytes.
    fn permission_allow_list(path: &Path) -> Result<(String, String, Vec<String>), WriteError> {
        const KEY: &str = "permissions.allow";
        let bytes = fs::read(path).map_err(|source| WriteError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let hash_before = content_hash(&bytes);
        let text = String::from_utf8(bytes).map_err(|error| WriteError::Invalid {
            path: path.to_path_buf(),
            key: KEY.to_owned(),
            source: Box::new(ConfigError::Invalid {
                origin: Origin::file(path),
                line: Line::unknown(),
                message: format!("the file is not UTF-8: {error}"),
            }),
        })?;
        let table: toml::Table = toml::from_str(&text).map_err(|error| WriteError::Invalid {
            path: path.to_path_buf(),
            key: KEY.to_owned(),
            source: Box::new(ConfigError::Invalid {
                origin: Origin::file(path),
                line: Line::unknown(),
                message: format!("the existing file is not valid TOML: {error}"),
            }),
        })?;
        let existing = table
            .get("permissions")
            .and_then(|permissions| permissions.get("allow"))
            .and_then(Value::as_array)
            .ok_or_else(|| WriteError::Invalid {
                path: path.to_path_buf(),
                key: KEY.to_owned(),
                source: Box::new(ConfigError::Invalid {
                    origin: Origin::file(path),
                    line: Line::unknown(),
                    message: String::from("permissions.allow is not an array"),
                }),
            })?;
        let mut entries = Vec::with_capacity(existing.len() + 1);
        for item in existing {
            let Some(item) = item.as_str() else {
                return Err(WriteError::Invalid {
                    path: path.to_path_buf(),
                    key: KEY.to_owned(),
                    source: Box::new(ConfigError::Invalid {
                        origin: Origin::file(path),
                        line: Line::unknown(),
                        message: String::from("permissions.allow contains a non-string entry"),
                    }),
                });
            };
            entries.push(item.to_owned());
        }
        Ok((hash_before, text, entries))
    }

    /// Replace the value of a definition the layer already carries.
    fn set_existing(
        key: &str,
        rendered: &str,
        expected: Option<&str>,
        definition: &Definition,
        definitions: &[Definition],
        known: &BTreeSet<String>,
    ) -> Result<WriteOutcome, WriteError> {
        if definitions.len() > 1 {
            return Err(Self::duplicate(key, definitions));
        }
        if definition.multiline {
            return Err(WriteError::Unsupported {
                path: definition.path.clone(),
                key: key.to_owned(),
                detail: "the value spans more than one line, which a surgical edit does \
                         not rewrite; put it on one line or edit it by hand"
                    .to_owned(),
            });
        }
        if definition.in_array_table {
            return Err(WriteError::Unsupported {
                path: definition.path.clone(),
                key: key.to_owned(),
                detail: "the key sits in an array of tables, which is not a layer shape \
                         this editor targets"
                    .to_owned(),
            });
        }
        let bytes = fs::read(&definition.path).map_err(|source| WriteError::Io {
            path: definition.path.clone(),
            source,
        })?;
        let found = content_hash(&bytes);
        if expected != Some(found.as_str()) {
            return Err(WriteError::Conflict {
                key: key.to_owned(),
                path: definition.path.clone(),
                expected: expected.map(str::to_owned),
                found: Some(found),
            });
        }
        let text = String::from_utf8(bytes).map_err(|error| WriteError::Invalid {
            path: definition.path.clone(),
            key: key.to_owned(),
            source: Box::new(ConfigError::Invalid {
                origin: Origin::file(&definition.path),
                line: Line::unknown(),
                message: format!("the file is not UTF-8: {error}"),
            }),
        })?;
        let hash_before = content_hash(text.as_bytes());
        let mut edited = text;
        edited.replace_range(definition.value.start..definition.value.end, rendered);
        Self::validate_and_write(key, &definition.path, &edited, known)?;
        Ok(WriteOutcome {
            path: definition.path.clone(),
            created: false,
            hash_before: Some(hash_before),
            hash_after: content_hash(edited.as_bytes()),
        })
    }

    /// Insert a key the layer does not define yet.
    fn set_new(
        &self,
        key: &str,
        rendered: &str,
        expected: Option<&str>,
        path: PathBuf,
        known: &BTreeSet<String>,
    ) -> Result<WriteOutcome, WriteError> {
        if is_foreign(&path, self.foreign()) {
            return Err(WriteError::Foreign { path });
        }
        let existing = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => return Err(WriteError::Io { path, source }),
        };
        let found = existing.as_deref().map(content_hash);
        if expected != found.as_deref() {
            return Err(WriteError::Conflict {
                key: key.to_owned(),
                path,
                expected: expected.map(str::to_owned),
                found,
            });
        }
        let created = existing.is_none();
        let text = match existing {
            Some(bytes) => String::from_utf8(bytes).map_err(|error| WriteError::Invalid {
                path: path.clone(),
                key: key.to_owned(),
                source: Box::new(ConfigError::Invalid {
                    origin: Origin::file(&path),
                    line: Line::unknown(),
                    message: format!("the file is not UTF-8: {error}"),
                }),
            })?,
            None => String::new(),
        };
        let edited = insert(&text, key, rendered).map_err(|detail| WriteError::Unsupported {
            path: path.clone(),
            key: key.to_owned(),
            detail,
        })?;
        Self::validate_and_write(key, &path, &edited, known)?;
        Ok(WriteOutcome {
            path,
            created,
            hash_before: found,
            hash_after: content_hash(edited.as_bytes()),
        })
    }

    /// The schema's known paths.
    fn known(&self) -> Result<BTreeSet<String>, WriteError> {
        let table = defaults_table().map_err(|source| WriteError::Invalid {
            path: self.directory.clone(),
            key: String::new(),
            source: Box::new(source),
        })?;
        Ok(known_paths(&table))
    }

    /// Refuse a key the settings surface must not write.
    fn check_key(key: &str, known: &BTreeSet<String>) -> Result<(), WriteError> {
        let parts: Vec<&str> = key.split('.').collect();
        let credential_reference = parts.len() == 4
            && !parts[2].is_empty()
            && matches!(
                (parts[0], parts[1], parts[3]),
                ("providers", "catalog", "credential") | ("mcp", "servers", "credential")
            );
        if !credential_reference
            && parts
                .iter()
                .any(|part| CREDENTIAL_WORDS.contains(&part.to_ascii_lowercase().as_str()))
        {
            return Err(WriteError::Credential {
                key: key.to_owned(),
            });
        }
        if crate::replen_config::document::OPEN_MAPS.contains(&key) {
            return Err(WriteError::NotALeaf {
                key: key.to_owned(),
            });
        }
        if known.contains(key) {
            return Ok(());
        }
        let below = format!("{key}.");
        if known
            .range(below.clone()..)
            .next()
            .is_some_and(|next| next.starts_with(&below))
        {
            return Err(WriteError::NotALeaf {
                key: key.to_owned(),
            });
        }
        // A value that sits under an open map is data the schema does not name;
        // the map's prefix is in `known`, so a child of it is a leaf by
        // construction. `known_paths` stops at the map, which is why the check
        // above does not cover it.
        if crate::replen_config::document::open_map_prefix(key).is_some() {
            return Ok(());
        }
        Err(WriteError::UnknownKey {
            key: key.to_owned(),
            suggestions: Suggestions::new(nearest(known, key)),
        })
    }

    /// Refuse a `[permissions]` write whose entries the broker could not read.
    ///
    /// The grammar belongs to `replen-permissions`, and this is the same
    /// [`Rule::from_setting`] the broker consumes, so a write and the next
    /// explain cannot disagree. A dead entry is refused before any file is
    /// read, so nothing is written for it. A non-string item is left to the
    /// schema's list-of-strings refusal after the edit: there is no rule
    /// grammar to check on a value that is not a string.
    fn check_permission_rules(&self, key: &str, value: &Value) -> Result<(), WriteError> {
        let (decision, scope) = match key {
            "permissions.allow" => (Decision::Allow, self.scope()),
            "permissions.deny" => (Decision::Deny, self.scope()),
            _ => return Ok(()),
        };
        let Value::Array(items) = value else {
            return Ok(());
        };
        for item in items {
            let Some(entry) = item.as_str() else {
                continue;
            };
            Rule::from_setting(entry, decision, scope).map_err(|source| {
                WriteError::Permission {
                    key: key.to_owned(),
                    entry: entry.to_owned(),
                    source: Box::new(source),
                }
            })?;
        }
        Ok(())
    }

    /// The broker scope a write's layer corresponds to, for a rule's data.
    ///
    /// A rule is only validated here, but the scope is still the layer's: a
    /// `Rule` built for the wrong scope is a rule the policy builder would
    /// refuse later, and the write should not manufacture one.
    const fn scope(&self) -> Scope {
        match self.layer {
            Layer::Global => Scope::Global,
            Layer::Workspace => Scope::Workspace,
        }
    }

    /// Read the layer and find every definition of `key`.
    ///
    /// The write target when the key is absent is the file that already owns
    /// the nearest table the key sits in: a new `git.commit_subject_limit`
    /// belongs beside `[git]`, whichever file carries it, not in a second
    /// `git.toml` the layer would merge with the first. When no file owns a
    /// prefix of the key, `workspace.toml` is preferred if it exists - the
    /// conventional home of the layer's own settings - and otherwise
    /// `<first segment>.toml` is created.
    fn locate(&self, key: &str) -> Result<Located, WriteError> {
        let mut definitions = Vec::new();
        let mut files: Vec<(PathBuf, Scan)> = Vec::new();
        for path in self.settings_files()? {
            let text = fs::read_to_string(&path).map_err(|source| WriteError::Io {
                path: path.clone(),
                source,
            })?;
            let scan = scan(&text).map_err(|detail| WriteError::Unsupported {
                path: path.clone(),
                key: key.to_owned(),
                detail,
            })?;
            for assignment in &scan.assignments {
                if assignment.path == key {
                    definitions.push(Definition {
                        path: path.clone(),
                        value: assignment.value.clone(),
                        multiline: assignment.multiline,
                        in_array_table: assignment.in_array_table,
                    });
                }
            }
            files.push((path, scan));
        }
        let parts: Vec<&str> = key.split('.').collect();
        if self.canonical {
            let target = if parts.first().copied() == Some("permissions") {
                self.directory
                    .join(crate::replen_config::bootstrap::PERMISSIONS_FILE)
            } else {
                self.directory
                    .join(crate::replen_config::bootstrap::CONFIG_FILE)
            };
            for definition in &definitions {
                if definition.path != target {
                    return Err(WriteError::Unsupported {
                        path: definition.path.clone(),
                        key: key.to_owned(),
                        detail: format!(
                            "legacy split config file {} is not canonical; migrate it into config.toml and permissions.toml first",
                            definition.path.display()
                        ),
                    });
                }
            }
            return Ok(Located {
                definitions,
                target,
            });
        }
        let mut owner: Option<(&PathBuf, usize)> = None;
        for (path, scan) in &files {
            for section in &scan.headers {
                if section.array || section.parts.len() >= parts.len() {
                    continue;
                }
                let prefix: Vec<&str> = section.parts.iter().map(String::as_str).collect();
                if parts.starts_with(&prefix)
                    && owner.is_none_or(|(_, length)| section.parts.len() > length)
                {
                    owner = Some((path, section.parts.len()));
                }
            }
        }
        let target = owner.map_or_else(
            || {
                let workspace = self.directory.join("workspace.toml");
                if workspace.is_file() {
                    workspace
                } else {
                    self.directory.join(format!(
                        "{}.toml",
                        parts.first().copied().unwrap_or("workspace")
                    ))
                }
            },
            |(path, _)| path.clone(),
        );
        Ok(Located {
            definitions,
            target,
        })
    }

    /// Every `.toml` in the layer that this crate owns, in file-name order.
    fn settings_files(&self) -> Result<Vec<PathBuf>, WriteError> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(WriteError::Io {
                    path: self.directory.clone(),
                    source,
                });
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| WriteError::Io {
                path: self.directory.clone(),
                source,
            })?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "toml")
                && path.is_file()
                && !is_foreign(&path, self.foreign())
            {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }

    /// A duplicate refusal from the definitions that were found.
    fn duplicate(key: &str, definitions: &[Definition]) -> WriteError {
        let mut files: Vec<PathBuf> = Vec::new();
        for definition in definitions {
            if !files.contains(&definition.path) {
                files.push(definition.path.clone());
            }
        }
        if definitions.len() == 2 && files.len() == 1 {
            // One file, two assignments: the file is the useful thing to name,
            // and the message already says it is defined twice.
            files.pop();
        }
        WriteError::Duplicate {
            key: key.to_owned(),
            files,
        }
    }

    /// Parse and validate the edited text, then write it atomically.
    fn validate_and_write(
        key: &str,
        path: &Path,
        edited: &str,
        known: &BTreeSet<String>,
    ) -> Result<(), WriteError> {
        // The whole document must still be valid after the edit. A value of the
        // wrong type, or one that would redefine a table, is refused here and
        // nothing reaches the disk.
        Document::parse(Origin::file(path), edited, known).map_err(|source| {
            WriteError::Invalid {
                path: path.to_path_buf(),
                key: key.to_owned(),
                source: Box::new(source),
            }
        })?;
        // Belt and braces on the locator: after the edit the key must be
        // defined exactly once, or the next write would see a duplicate the
        // first one created.
        let scan = scan(edited).map_err(|detail| WriteError::Unsupported {
            path: path.to_path_buf(),
            key: key.to_owned(),
            detail,
        })?;
        let count = scan
            .assignments
            .iter()
            .filter(|assignment| assignment.path == key)
            .count();
        if count != 1 {
            return Err(WriteError::Unsupported {
                path: path.to_path_buf(),
                key: key.to_owned(),
                detail: format!(
                    "the edit would leave `{key}` defined {count} times; the file shape is not \
                     one this editor can write safely"
                ),
            });
        }
        write_atomic(path, edited)
    }
}

/// What one write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOutcome {
    /// The one file that changed.
    pub path: PathBuf,
    /// Whether the file did not exist before the write.
    pub created: bool,
    /// The hash the caller was writing against, when there was a file.
    pub hash_before: Option<String>,
    /// The hash of the file after the write.
    pub hash_after: String,
}

/// A definition of the key that was found in the layer.
#[derive(Debug, Clone)]
struct Definition {
    path: PathBuf,
    value: std::ops::Range<usize>,
    multiline: bool,
    in_array_table: bool,
}

/// Where a key is, or would go.
#[derive(Debug, Clone)]
struct Located {
    definitions: Vec<Definition>,
    target: PathBuf,
}

/// Whether a path is a file another crate owns.
fn is_foreign(path: &Path, foreign: &[&str]) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| foreign.contains(&name))
}

/// Parse a CLI value the way a person types it.
///
/// A TOML scalar or array is taken as one (`false`, `90`, `["a"]`), and a bare
/// word TOML would not accept is a string, which is what `git.history=squash`
/// means. This is the same rule the `--set` flag uses, and it is public so the
/// CLI has one implementation of it rather than two.
#[must_use]
pub fn parse_value(raw: &str) -> Value {
    let wrapped = format!("value = {raw}");
    if let Ok(table) = wrapped.parse::<toml::Table>()
        && let Some(value) = table.get("value")
    {
        return value.clone();
    }
    Value::String(raw.to_owned())
}

/// The content hash of a file, as sixteen lowercase hex characters.
///
/// FNV-1a 64: fixed, documented and dependency-free, because a file's hash
/// is written into a committed test. It detects a concurrent edit and is not a
/// security primitive; the module documentation says what that means.
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

// --------------------------------------------------------------- the scanner

/// A parsed view of a layer document: its section headers and assignments.
struct Scan {
    headers: Vec<Section>,
    assignments: Vec<Assignment>,
}

/// One `[table]` header and where its contents begin.
struct Section {
    parts: Vec<String>,
    line_start: usize,
    content_start: usize,
    array: bool,
}

/// One `key = value` assignment and the byte range of its value.
struct Assignment {
    path: String,
    value: std::ops::Range<usize>,
    multiline: bool,
    in_array_table: bool,
}

/// Scan a TOML document without rewriting it.
///
/// The scan skips a value as a whole, so a line that looks like a header inside
/// a multi-line string or array is never read as one. A shape the scanner does
/// not understand is an `Err`: a write to a layer whose text it cannot follow
/// would be a guess, and the editor does not guess.
fn scan(text: &str) -> Result<Scan, String> {
    let bytes = text.as_bytes();
    let mut headers = Vec::new();
    let mut assignments = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut in_array = false;
    let mut pos = 0;
    while pos < bytes.len() {
        let line_start = pos;
        let line_end = bytes[pos..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |offset| pos + offset);
        let line = &text[line_start..line_end];
        let trimmed = line.trim_start();
        let leading = line.len() - trimmed.len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            pos = line_end.saturating_add(1);
            continue;
        }
        if trimmed.starts_with('[') {
            let header = without_comment(trimmed).trim_end();
            let array = header.starts_with("[[");
            let inner = if array {
                header
                    .strip_prefix("[[")
                    .and_then(|rest| rest.strip_suffix("]]"))
            } else {
                header
                    .strip_prefix('[')
                    .and_then(|rest| rest.strip_suffix(']'))
            }
            .ok_or_else(|| {
                format!(
                    "line {} has a table header that does not close",
                    line_number(text, line_start)
                )
            })?;
            current = split_key(inner.trim()).ok_or_else(|| {
                format!(
                    "line {} has a quoted table name this editor does not follow",
                    line_number(text, line_start)
                )
            })?;
            in_array = array;
            headers.push(Section {
                parts: current.clone(),
                line_start,
                content_start: line_end.saturating_add(1),
                array,
            });
            pos = line_end.saturating_add(1);
            continue;
        }
        let Some(equals) = find_assignment(trimmed) else {
            return Err(format!(
                "line {} is neither a header nor an assignment",
                line_number(text, line_start)
            ));
        };
        let key_text = trimmed[..equals].trim_end();
        let mut parts = split_key(key_text).ok_or_else(|| {
            format!(
                "line {} has a quoted key this editor does not follow",
                line_number(text, line_start)
            )
        })?;
        let value_start = line_start + leading + equals + 1;
        let value_start = skip_spaces(bytes, value_start);
        let value_end = value_end(bytes, value_start).ok_or_else(|| {
            format!(
                "line {} has a value this editor does not follow",
                line_number(text, line_start)
            )
        })?;
        let multiline = text[value_start..value_end].contains('\n');
        let mut path = current.clone();
        path.append(&mut parts);
        assignments.push(Assignment {
            path: path.join("."),
            value: value_start..value_end,
            multiline,
            in_array_table: in_array,
        });
        // Skip the whole value, so its continuation lines are not read as
        // headers or assignments.
        let after = text[value_end..]
            .find('\n')
            .map_or(value_end, |offset| value_end + offset);
        pos = after.saturating_add(1);
    }
    Ok(Scan {
        headers,
        assignments,
    })
}

/// The 1-based line a byte offset sits on.
fn line_number(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1
}

/// Skip spaces and tabs.
const fn skip_spaces(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
        pos += 1;
    }
    pos
}

/// The first `=` outside a quoted string.
fn find_assignment(line: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quote == Some('"') => escaped = true,
            '"' | '\'' => {
                if quote == Some(character) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(character);
                }
            }
            '=' if quote.is_none() => return Some(index),
            _ => {}
        }
    }
    None
}

/// Remove a trailing `#` comment, leaving a `#` inside a quoted string alone.
fn without_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quote == Some('"') => escaped = true,
            '"' | '\'' => {
                if quote == Some(character) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(character);
                }
            }
            '#' if quote.is_none() => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Split a dotted key into its parts.
///
/// A quoted part is accepted only when it is a single plain name. A quoted part
/// that itself carries a dot is refused: the file's text and the dotted path
/// would disagree about where one segment ends, and an editor that guessed
/// could replace the wrong line.
fn split_key(text: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut quoted = false;
    let mut quoted_dot = false;
    for character in text.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        match character {
            '\\' if quote == Some('"') => {
                escaped = true;
                current.push(character);
            }
            '"' | '\'' => {
                if quote == Some(character) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(character);
                    quoted = true;
                } else {
                    current.push(character);
                }
            }
            '.' if quote.is_none() => {
                let part = current.trim();
                if part.is_empty() {
                    return None;
                }
                parts.push(part.to_owned());
                current.clear();
                quoted = false;
                quoted_dot = false;
            }
            '.' => {
                quoted_dot = true;
                current.push(character);
            }
            _ => current.push(character),
        }
    }
    if quote.is_some() || (quoted && quoted_dot) {
        return None;
    }
    let part = current.trim();
    if part.is_empty() {
        return None;
    }
    parts.push(part.to_owned());
    // A part that still carries a quote character is one the scanner could not
    // normalize, which is the same refusal as a quoted dot.
    if parts.iter().any(|part| part.contains(['"', '\''])) {
        return None;
    }
    Some(parts)
}

/// The end of a TOML value starting at `start`.
///
/// Returns the offset just past the value, or `None` when the value is not one
/// the scanner can follow. Strings, arrays, inline tables and scalars are
/// handled; a scalar ends at whitespace, a comment or the end of the file.
fn value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let pos = start;
    if pos >= bytes.len() {
        return None;
    }
    match bytes[pos] {
        b'"' => {
            if bytes[pos..].starts_with(b"\"\"\"") {
                return delimited(bytes, pos + 3, b"\"\"\"", EscapeStyle::Escaped);
            }
            string_end(bytes, pos + 1, b'"')
        }
        b'\'' => {
            if bytes[pos..].starts_with(b"'''") {
                return delimited(bytes, pos + 3, b"'''", EscapeStyle::Literal);
            }
            string_end(bytes, pos + 1, b'\'')
        }
        b'[' | b'{' => balanced(bytes, pos),
        _ => {
            let mut end = pos;
            while end < bytes.len() {
                match bytes[end] {
                    b'\n' | b'#' | b' ' | b'\t' | b'\r' => break,
                    _ => end += 1,
                }
            }
            if end == pos { None } else { Some(end) }
        }
    }
}

/// The end of a single-line string whose body starts at `start`.
const fn string_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] == b'\\' && quote == b'"' {
            pos += 2;
            continue;
        }
        if bytes[pos] == quote {
            return Some(pos + 1);
        }
        if bytes[pos] == b'\n' {
            return None;
        }
        pos += 1;
    }
    None
}

/// How escape sequences are treated inside a multi-line string.
#[derive(Clone, Copy)]
enum EscapeStyle {
    Literal,
    Escaped,
}

/// The end of a multi-line string whose body starts at `start`.
fn delimited(bytes: &[u8], start: usize, delimiter: &[u8], escapes: EscapeStyle) -> Option<usize> {
    let mut pos = start;
    while pos + delimiter.len() <= bytes.len() {
        if matches!(escapes, EscapeStyle::Escaped) && bytes[pos] == b'\\' {
            pos += 2;
            continue;
        }
        if bytes[pos..].starts_with(delimiter) {
            return Some(pos + delimiter.len());
        }
        pos += 1;
    }
    None
}

/// The end of a balanced `[...]` or `{...}` value, strings included.
fn balanced(bytes: &[u8], start: usize) -> Option<usize> {
    let mut stack: Vec<u8> = Vec::new();
    let mut pos = start;
    while pos < bytes.len() {
        match bytes[pos] {
            b'"' => {
                pos = if bytes[pos..].starts_with(b"\"\"\"") {
                    delimited(bytes, pos + 3, b"\"\"\"", EscapeStyle::Escaped)?
                } else {
                    string_end(bytes, pos + 1, b'"')?
                };
                continue;
            }
            b'\'' => {
                pos = if bytes[pos..].starts_with(b"'''") {
                    delimited(bytes, pos + 3, b"'''", EscapeStyle::Literal)?
                } else {
                    string_end(bytes, pos + 1, b'\'')?
                };
                continue;
            }
            b'#' => {
                pos = bytes[pos..]
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(bytes.len(), |offset| pos + offset);
                continue;
            }
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b']' | b'}' => {
                let wanted = stack.pop()?;
                if wanted != bytes[pos] {
                    return None;
                }
                if stack.is_empty() {
                    return Some(pos + 1);
                }
            }
            _ => {}
        }
        pos += 1;
    }
    None
}

/// Insert a new definition of `key` into `text`, preserving every existing
/// byte.
///
/// The longest existing section header that prefixes the key is where the
/// remainder goes; when no header fits, a new section is appended. A root-level
/// key goes above the first header, because appending it after a header would
/// put it inside that table.
fn insert(text: &str, key: &str, rendered: &str) -> Result<String, String> {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.is_empty() || parts.iter().any(|part| part.is_empty()) {
        return Err(format!("`{key}` is not a dotted key path"));
    }
    let scan = scan(text)?;
    let mut best: Option<&Section> = None;
    for section in &scan.headers {
        if section.array {
            continue;
        }
        if section.parts.len() < parts.len()
            && parts.starts_with(&section.parts.iter().map(String::as_str).collect::<Vec<_>>())
            && best.is_none_or(|best| section.parts.len() > best.parts.len())
        {
            best = Some(section);
        }
    }
    if let Some(section) = best {
        let remaining: Vec<&str> = parts[section.parts.len()..].to_vec();
        let end = section_end(text, &scan, section);
        let mut out = String::with_capacity(text.len() + key.len() + rendered.len() + 8);
        out.push_str(&text[..end]);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        writeln_literal(&mut out, &remaining.join("."), " = ", rendered);
        out.push_str(&text[end..]);
        return Ok(out);
    }
    if parts.len() == 1 {
        // A root key: before the first header, so it is not inside a table.
        let at = scan
            .headers
            .first()
            .map_or(text.len(), |section| section.line_start);
        let mut out = String::with_capacity(text.len() + key.len() + rendered.len() + 8);
        out.push_str(&text[..at]);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        writeln_literal(&mut out, parts[0], " = ", rendered);
        if at < text.len() {
            out.push('\n');
        }
        out.push_str(&text[at..]);
        return Ok(out);
    }
    let parent = &parts[..parts.len() - 1];
    let leaf = parts[parts.len() - 1];
    let mut out = String::with_capacity(text.len() + key.len() + rendered.len() + 16);
    out.push_str(text);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push('[');
    out.push_str(&parent.join("."));
    out.push_str("]\n");
    out.push_str(leaf);
    out.push_str(" = ");
    out.push_str(rendered);
    out.push('\n');
    Ok(out)
}

/// Append one `key = value` line without a formatting macro.
///
/// The `format_push_string` lint refuses `push_str(&format!(..))`, and a
/// `write!` to a `String` would need an error path that cannot happen. Three
/// `push_str`s say the same bytes with no branch to excuse.
fn writeln_literal(out: &mut String, key: &str, separator: &str, value: &str) {
    out.push_str(key);
    out.push_str(separator);
    out.push_str(value);
    out.push('\n');
}

/// Where a section's contents end: just past the last non-blank line before
/// the next header, or at the next header's line, or at the end of the file.
fn section_end(text: &str, scan: &Scan, section: &Section) -> usize {
    let next = scan
        .headers
        .iter()
        .find(|other| other.line_start > section.line_start)
        .map_or(text.len(), |other| other.line_start);
    let body = &text[section.content_start.min(text.len())..next];
    if body.trim().is_empty() {
        return section.content_start.min(text.len());
    }
    let trimmed = body.trim_end();
    let mut end = section.content_start.min(text.len()) + trimmed.len();
    // Include the newline of the last line, so the caller does not have to add
    // one and the blank line before the next header stays a blank line.
    if text[end..].starts_with('\n') {
        end += 1;
    }
    end
}

/// Bump the counter in a temporary file name.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `text` to `path` through a temporary file and a rename.
fn write_atomic(path: &Path, text: &str) -> Result<(), WriteError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|source| WriteError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(WriteError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the path has no file name",
            ),
        });
    };
    let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_file_name(format!(".{name}.tmp.{}.{serial}", std::process::id()));
    let outcome = (|| -> Result<(), WriteError> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mode = fs::metadata(path).map_or(0o644, |metadata| {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o777
            });
            options.mode(mode);
        }
        let mut file = options.open(&temporary).map_err(|source| WriteError::Io {
            path: temporary.clone(),
            source,
        })?;
        file.write_all(text.as_bytes())
            .map_err(|source| WriteError::Io {
                path: temporary.clone(),
                source,
            })?;
        file.sync_all().map_err(|source| WriteError::Io {
            path: temporary.clone(),
            source,
        })?;
        drop(file);
        fs::rename(&temporary, path).map_err(|source| WriteError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    outcome
}

/// The nearest known keys to a key that does not exist.
fn nearest(known: &BTreeSet<String>, key: &str) -> Vec<String> {
    let mut scored: Vec<(usize, String)> = known
        .iter()
        .map(|candidate| {
            (
                crate::replen_config::resolve::edit_distance(key, candidate),
                candidate.clone(),
            )
        })
        .filter(|(distance, _)| *distance <= 4)
        .collect();
    scored.sort();
    scored.into_iter().take(3).map(|(_, key)| key).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A fresh workspace root with a `<marker>` directory.
    fn workspace(name: &str) -> Result<TempDir, Box<dyn std::error::Error>> {
        let root = TempDir::new(name)?;
        std::fs::create_dir_all(root.join(WORKSPACE_MARKER))?;
        Ok(root)
    }

    /// Write one file under `<marker>`.
    fn file_in(root: &TempDir, name: &str, text: &str) -> TestResult {
        std::fs::write(root.join(WORKSPACE_MARKER).join(name), text)?;
        Ok(())
    }

    fn read(root: &TempDir, name: &str) -> Result<String, std::io::Error> {
        std::fs::read_to_string(root.join(WORKSPACE_MARKER).join(name))
    }

    fn string(value: &str) -> Value {
        Value::String(value.to_owned())
    }

    #[test]
    fn one_write_changes_only_the_value_line_and_keeps_every_comment() -> TestResult {
        let root = workspace("write-comments")?;
        let before = "\
# The git table.
#
# This comment block is documentation, not decoration: a writer that serialised
# the table would destroy every line of it.

[git]
# How a lane integrates with its base.
history = \"merge\"
# The subject limit the commit check enforces.
commit_subject_limit = 72
";
        file_in(&root, "git.toml", before)?;
        let writer = Writer::workspace(root.path());
        let expected = writer.hash_for("git.history")?.ok_or("no hash")?;
        let outcome = writer.set("git.history", &string("rebase"), Some(&expected))?;
        assert!(!outcome.created);
        assert_eq!(outcome.path, root.join(WORKSPACE_MARKER).join("git.toml"));
        assert_eq!(outcome.hash_before.as_deref(), Some(expected.as_str()));
        assert_eq!(
            outcome.hash_after,
            content_hash(read(&root, "git.toml")?.as_bytes())
        );

        let after = read(&root, "git.toml")?;
        let before_lines: Vec<&str> = before.lines().collect();
        let after_lines: Vec<&str> = after.lines().collect();
        assert_eq!(
            before_lines.len(),
            after_lines.len(),
            "a replacement must not add or remove a line"
        );
        let changed: Vec<usize> = before_lines
            .iter()
            .zip(&after_lines)
            .enumerate()
            .filter(|(_, (old, new))| old != new)
            .map(|(index, _)| index)
            .collect();
        assert_eq!(changed, vec![7], "exactly one line changed: {changed:?}");
        let comments = |lines: &[&str]| -> Vec<String> {
            lines
                .iter()
                .filter(|line| line.trim_start().starts_with('#'))
                .map(|line| (*line).to_owned())
                .collect()
        };
        assert_eq!(
            comments(&before_lines),
            comments(&after_lines),
            "the comment block must be byte-identical"
        );

        let resolved = crate::replen_config::resolve(
            &crate::replen_config::Layers::new().with_workspace(root.join(WORKSPACE_MARKER)),
        )?;
        assert_eq!(
            resolved.config().git.history,
            crate::replen_config::schema::History::Rebase
        );
        Ok(())
    }

    #[test]
    fn a_stale_hash_is_refused_and_the_file_is_unchanged() -> TestResult {
        let root = workspace("write-stale")?;
        file_in(&root, "git.toml", "[git]\nhistory = \"merge\"\n")?;
        let writer = Writer::workspace(root.path());
        let stale = writer.hash_for("git.history")?.ok_or("no hash")?;
        writer.set("git.history", &string("rebase"), Some(&stale))?;
        let after_first = read(&root, "git.toml")?;

        let error = writer
            .set("git.history", &string("squash"), Some(&stale))
            .err()
            .ok_or("the stale hash was accepted")?;
        assert!(
            matches!(&error, WriteError::Conflict { found: Some(found), .. } if found != &stale),
            "unexpected: {error}"
        );
        assert_eq!(
            read(&root, "git.toml")?,
            after_first,
            "a refused write changes nothing"
        );
        Ok(())
    }

    #[test]
    fn an_absent_key_is_inserted_into_its_section_and_keeps_the_comments() -> TestResult {
        let root = workspace("write-insert")?;
        let before = "\
# Every git setting lives here.

[git]
# How a lane integrates with its base.
history = \"merge\"

[coverage]
enabled = true
";
        file_in(&root, "workspace.toml", before)?;
        let writer = Writer::workspace(root.path());
        let expected = writer
            .hash_for("git.commit_subject_limit")?
            .ok_or("no hash")?;
        let outcome = writer.set(
            "git.commit_subject_limit",
            &Value::Integer(100),
            Some(&expected),
        )?;
        assert!(!outcome.created);
        let after = read(&root, "workspace.toml")?;
        assert!(after.contains("commit_subject_limit = 100"), "{after}");
        assert_eq!(
            after.matches("commit_subject_limit").count(),
            1,
            "the key is defined once"
        );
        let mut comment_lines = before.lines().filter(|line| line.starts_with('#'));
        for line in after.lines().filter(|line| line.starts_with('#')) {
            assert_eq!(Some(line), comment_lines.next(), "a comment changed");
        }
        assert!(comment_lines.next().is_none(), "a comment disappeared");
        let resolved = crate::replen_config::resolve(
            &crate::replen_config::Layers::new().with_workspace(root.join(WORKSPACE_MARKER)),
        )?;
        assert_eq!(resolved.config().git.commit_subject_limit, 100);
        Ok(())
    }

    #[test]
    fn the_first_key_of_a_table_creates_a_file_in_the_layer() -> TestResult {
        let root = workspace("write-create")?;
        let writer = Writer::workspace(root.path());
        assert_eq!(writer.hash_for("tools.default_timeout_ms")?, None);
        let outcome = writer.set("tools.default_timeout_ms", &Value::Integer(1000), None)?;
        assert!(outcome.created);
        assert_eq!(outcome.path, root.join(WORKSPACE_MARKER).join("tools.toml"));
        let text = read(&root, "tools.toml")?;
        assert_eq!(text, "[tools]\ndefault_timeout_ms = 1000\n");
        let resolved = crate::replen_config::resolve(
            &crate::replen_config::Layers::new().with_workspace(root.join(WORKSPACE_MARKER)),
        )?;
        assert_eq!(resolved.config().tools.default_timeout_ms, 1000);
        Ok(())
    }

    #[test]
    fn an_absent_open_map_child_explains_as_unset_with_its_write_target() -> TestResult {
        // The add-a-key row's precondition. Nothing sets the key, and the daemon
        // still has to answer with what a write would do: an unset value, the
        // file it would create, and that file's hash for the conflict check.
        let root = workspace("write-explain-unset")?;
        let writer = Writer::workspace(root.path());
        let explanation = writer
            .explain_unset("providers.catalog.groq.kind")?
            .ok_or("an open-map child must explain")?;
        assert_eq!(explanation.key, "providers.catalog.groq.kind");
        assert_eq!(explanation.value, UNSET);
        assert_eq!(
            explanation.layer.path(),
            Some(root.join(WORKSPACE_MARKER).join("providers.toml").as_path()),
            "the first segment names the file a fresh layer creates"
        );
        assert_eq!(
            writer.hash_for("providers.catalog.groq.kind")?,
            None,
            "no file exists, so the precondition is no file"
        );

        // With a workspace file present the target is that file, and the hash is
        // its own bytes: explain and set agree on both.
        file_in(
            &root,
            "workspace.toml",
            "# keep me\n[git]\nhistory = \"merge\"\n",
        )?;
        let explanation = writer
            .explain_unset("providers.catalog.groq.kind")?
            .ok_or("an open-map child must explain")?;
        assert_eq!(
            explanation.layer.path(),
            Some(root.join(WORKSPACE_MARKER).join("workspace.toml").as_path())
        );
        let hash = writer
            .hash_for("providers.catalog.groq.kind")?
            .ok_or("the existing file has a hash")?;
        let outcome = writer.set(
            "providers.catalog.groq.kind",
            &string("openai"),
            Some(&hash),
        )?;
        assert_eq!(
            outcome.path,
            root.join(WORKSPACE_MARKER).join("workspace.toml")
        );
        let text = read(&root, "workspace.toml")?;
        assert!(text.contains("kind = \"openai\""), "{text}");
        assert!(
            text.starts_with("# keep me\n"),
            "the comment survived: {text}"
        );

        // A typo is not an open-map child: it stays unknown, with suggestions.
        assert!(
            writer.explain_unset("git.histroy")?.is_none(),
            "an unknown key must not become an editable row"
        );
        // The explanation path cannot be used to name the credentials store.
        let error = writer
            .explain_unset("providers.catalog.groq.api_key")
            .err()
            .ok_or("a credential-shaped child was explained")?;
        assert!(
            matches!(&error, WriteError::Credential { .. }),
            "unexpected: {error}"
        );
        Ok(())
    }

    #[test]
    fn the_write_is_in_the_workspace_layer_and_never_the_project_layer() -> TestResult {
        let root = workspace("write-layer")?;
        let project = root.join(WORKSPACE_MARKER).join("projects").join("demo");
        std::fs::create_dir_all(&project)?;
        let project_file = project.join("git.toml");
        std::fs::write(&project_file, "[git]\nhistory = \"squash\"\n")?;
        let before = std::fs::read(&project_file)?;

        let writer = Writer::workspace(root.path());
        let outcome = writer.set("git.history", &string("rebase"), None)?;
        assert_eq!(
            outcome.path.parent(),
            Some(root.join(WORKSPACE_MARKER).as_path())
        );
        assert_ne!(outcome.path.parent(), Some(project.as_path()));
        assert_eq!(
            std::fs::read(&project_file)?,
            before,
            "the project layer is not a client write target"
        );
        Ok(())
    }

    #[test]
    fn a_credential_key_is_refused_by_name_before_any_file_is_read() -> TestResult {
        let root = workspace("write-credential")?;
        // No layer file exists. A refusal that reads first would be an I/O
        // error; the credential check must come before the layer is touched.
        let writer = Writer::workspace(root.path());
        for key in [
            "credentials.openai",
            "providers.catalog.openai.api_key",
            "auth.token",
            "secrets.github",
        ] {
            let error = writer
                .set(key, &string("sk-not-a-setting"), None)
                .err()
                .ok_or_else(|| format!("`{key}` was accepted"))?;
            assert!(
                matches!(&error, WriteError::Credential { .. }),
                "`{key}`: unexpected: {error}"
            );
            assert!(error.to_string().contains(key), "{error}");
        }
        assert!(
            std::fs::read_dir(root.join(WORKSPACE_MARKER))?
                .next()
                .is_none(),
            "nothing was written"
        );
        Ok(())
    }

    #[test]
    fn a_typed_credential_reference_field_is_writable_but_not_a_value() -> TestResult {
        let root = workspace("write-credential-reference")?;
        let writer = Writer::workspace(root.path());
        let outcome = writer.set(
            "providers.catalog.groq.credential",
            &string("GROQ_API_KEY"),
            None,
        )?;
        let text = std::fs::read_to_string(&outcome.path)?;
        assert!(text.contains("credential = \"GROQ_API_KEY\""), "{text}");
        let outcome = writer.set("mcp.servers.docs.credential", &string("mcp.docs"), None)?;
        let text = std::fs::read_to_string(&outcome.path)?;
        assert!(text.contains("credential = \"mcp.docs\""), "{text}");
        let token = format!("sk-{}", "c".repeat(24));
        let error = writer
            .set("providers.catalog.groq.credential", &string(&token), None)
            .err()
            .ok_or("a token value must be refused by validation")?;
        let rendered = error.to_string();
        assert!(!rendered.contains(&token), "the refusal must withhold it");
        assert!(
            rendered.contains("secret") || rendered.contains("reference"),
            "{rendered}"
        );
        Ok(())
    }

    #[test]
    fn a_duplicate_key_in_the_layer_is_refused() -> TestResult {
        let root = workspace("write-duplicate")?;
        file_in(&root, "git.toml", "[git]\nhistory = \"merge\"\n")?;
        file_in(&root, "more.toml", "[git]\nhistory = \"squash\"\n")?;
        let writer = Writer::workspace(root.path());
        let error = writer
            .set("git.history", &string("rebase"), None)
            .err()
            .ok_or("the duplicate was accepted")?;
        assert!(
            matches!(&error, WriteError::Duplicate { files, .. } if files.len() == 2),
            "unexpected: {error}"
        );
        assert_eq!(read(&root, "git.toml")?, "[git]\nhistory = \"merge\"\n");
        assert_eq!(read(&root, "more.toml")?, "[git]\nhistory = \"squash\"\n");
        Ok(())
    }

    #[test]
    fn a_key_defined_twice_in_one_file_is_refused() -> TestResult {
        let root = workspace("write-duplicate-one")?;
        file_in(
            &root,
            "git.toml",
            "[git]\nhistory = \"merge\"\nhistory = \"squash\"\n",
        )?;
        let writer = Writer::workspace(root.path());
        let error = writer
            .set("git.history", &string("rebase"), None)
            .err()
            .ok_or("the duplicate was accepted")?;
        assert!(
            matches!(&error, WriteError::Duplicate { .. }),
            "unexpected: {error}"
        );
        Ok(())
    }

    #[test]
    fn a_multiline_value_is_refused_rather_than_guessed_around() -> TestResult {
        let root = workspace("write-multiline")?;
        let before = "[permissions]\nallow = [\n  \"fs.read:src/**\",\n]\n";
        file_in(&root, "permissions.toml", before)?;
        let writer = Writer::workspace(root.path());
        let expected = writer.hash_for("permissions.allow")?.ok_or("no hash")?;
        let error = writer
            .set(
                "permissions.allow",
                &Value::Array(vec![string("fs.write:src/**")]),
                Some(&expected),
            )
            .err()
            .ok_or("a multi-line value was accepted")?;
        assert!(
            matches!(&error, WriteError::Unsupported { .. }),
            "unexpected: {error}"
        );
        assert_eq!(read(&root, "permissions.toml")?, before);
        Ok(())
    }

    #[test]
    fn a_permissions_rule_that_can_never_match_is_refused_at_write_time() -> TestResult {
        // The write path uses the same `Rule::from_setting` the broker consumes,
        // so a write and the next explain cannot disagree. Nothing is read or
        // written for a dead entry.
        let root = workspace("write-dead-rule")?;
        let writer = Writer::workspace(root.path());
        let error = writer
            .set(
                "permissions.allow",
                &Value::Array(vec![string("fs.write:../escape")]),
                None,
            )
            .err()
            .ok_or("a dead rule was written")?;
        match &error {
            WriteError::Permission { key, entry, source } => {
                assert_eq!(key, "permissions.allow");
                assert_eq!(entry, "fs.write:../escape");
                assert!(
                    source.to_string().contains("`..` component"),
                    "the refusal says why: {source}"
                );
            }
            other => return Err(format!("unexpected: {other}").into()),
        }
        assert!(
            !root
                .path()
                .join(WORKSPACE_MARKER)
                .join("permissions.toml")
                .exists(),
            "a refused rule creates no file"
        );

        // The same writer accepts a live rule, so the refusal is about the
        // entry and not about the key.
        writer.set(
            "permissions.allow",
            &Value::Array(vec![string("fs.write:.git/**")]),
            None,
        )?;
        let written = read(&root, "permissions.toml")?;
        assert!(written.contains("fs.write:.git/**"), "{written}");
        Ok(())
    }

    #[test]
    fn appending_permission_allow_keeps_existing_glob_rules_and_skips_duplicates() -> TestResult {
        let root = workspace("write-append-allow")?;
        let writer = Writer::workspace(root.path());
        writer.append_permission_allow("fs.write:docs/design/**")?;
        let first = read(&root, "permissions.toml")?;
        assert!(first.contains("fs.write:docs/design/**"), "{first}");

        writer.append_permission_allow("proc.exec:/usr/bin/cat **")?;
        let second = read(&root, "permissions.toml")?;
        assert!(second.contains("fs.write:docs/design/**"), "{second}");
        assert!(second.contains("proc.exec:/usr/bin/cat **"), "{second}");

        writer.append_permission_allow("fs.write:docs/design/**")?;
        assert_eq!(read(&root, "permissions.toml")?, second);

        let multiline = "[permissions]\nallow = [\n  \"fs.write:a/**\",\n]\n";
        file_in(&root, "permissions.toml", multiline)?;
        writer.append_permission_allow("fs.read:b/**")?;
        let rewritten = read(&root, "permissions.toml")?;
        assert!(rewritten.contains("fs.write:a/**"), "{rewritten}");
        assert!(rewritten.contains("fs.read:b/**"), "{rewritten}");

        let error = writer
            .append_permission_allow("fs.write:../escape")
            .err()
            .ok_or("a dead rule was appended")?;
        assert!(matches!(error, WriteError::Permission { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn an_invalid_value_is_refused_and_nothing_is_written() -> TestResult {
        let root = workspace("write-invalid")?;
        let before = "[git]\nhistory = \"merge\"\n";
        file_in(&root, "git.toml", before)?;
        let writer = Writer::workspace(root.path());
        let expected = writer.hash_for("git.history")?.ok_or("no hash")?;
        let error = writer
            .set("git.history", &string("yes"), Some(&expected))
            .err()
            .ok_or("a wrong type was accepted")?;
        assert!(
            matches!(&error, WriteError::Invalid { .. }),
            "unexpected: {error}"
        );
        assert_eq!(read(&root, "git.toml")?, before);
        Ok(())
    }

    #[test]
    fn a_typo_is_refused_with_the_nearest_key() {
        let root = match workspace("write-typo") {
            Ok(root) => root,
            Err(error) => panic!("the fixture must be creatable: {error}"),
        };
        let writer = Writer::workspace(root.path());
        let Some(error) = writer.set("git.histroy", &string("merge"), None).err() else {
            panic!("a typo must be refused");
        };
        let WriteError::UnknownKey { suggestions, .. } = &error else {
            panic!("unexpected: {error}");
        };
        assert!(
            suggestions
                .as_slice()
                .iter()
                .any(|key| key == "git.history"),
            "no suggestion: {error}"
        );
    }

    #[test]
    fn a_root_key_is_inserted_above_the_first_header() -> TestResult {
        let root = workspace("write-root")?;
        file_in(&root, "workspace.toml", "[git]\nhistory = \"merge\"\n")?;
        let writer = Writer::workspace(root.path());
        let expected = writer.hash_for("version")?.ok_or("no hash")?;
        writer.set("version", &string("1.0"), Some(&expected))?;
        let text = read(&root, "workspace.toml")?;
        assert!(
            text.starts_with("version = \"1.0\"\n"),
            "a root key must not land inside a table: {text}"
        );
        assert!(text.contains("[git]"), "{text}");
        Ok(())
    }

    #[test]
    fn a_foreign_file_is_never_read_or_written() -> TestResult {
        let root = workspace("write-foreign")?;
        let addons = "# the addon registry, owned by replen-addons\n[[addon]]\nid = \"x\"\n";
        file_in(&root, "addons.toml", addons)?;
        let writer = Writer::workspace(root.path());
        writer.set("git.history", &string("rebase"), None)?;
        assert_eq!(read(&root, "addons.toml")?, addons);
        // `coverage.toml` belongs to `replen-coverage` (V4.8a) and is a policy,
        // not a settings file. A `coverage.*` key is therefore refused rather
        // than creating or rewriting that file.
        let error = writer
            .set("coverage.enabled", &Value::Boolean(false), None)
            .err()
            .ok_or("the coverage policy file was treated as a settings file")?;
        assert!(matches!(&error, WriteError::Foreign { .. }), "{error}");
        assert!(
            !root
                .path()
                .join(WORKSPACE_MARKER)
                .join("coverage.toml")
                .exists(),
            "a refused write creates no policy file"
        );
        Ok(())
    }

    #[test]
    fn a_global_write_leaves_the_credentials_store_alone() -> TestResult {
        // ADR-0012: the credentials file keeps exactly one reader, and
        // `replen-secrets` owns it. The global writer must not parse it, must not
        // treat a `[git]` table inside it as a settings definition, and must
        // have no way to target it.
        use std::os::unix::fs::PermissionsExt;
        let root = TempDir::new("write-global-credentials")?;
        let global = root.join("replen");
        std::fs::create_dir_all(&global)?;
        let credential = global.join("credentials.toml");
        // The reviewer's clobber: a value under `[git]` in the credentials file
        // used to be found by `locate` and rewritten in place.
        std::fs::write(
            &credential,
            "[groq]\nkey = \"sk-not-a-setting\"\n[git]\nhistory = \"merge\"\n",
        )?;
        std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600))?;
        let bytes_before = std::fs::read(&credential)?;
        let mode_before = std::fs::metadata(&credential)?.permissions().mode() & 0o777;
        let mtime_before = std::fs::metadata(&credential)?.modified()?;

        let writer = Writer::in_directory(&global, Layer::Global);
        assert_eq!(
            writer.hash_for("git.history")?,
            None,
            "the credentials file is not the settings file the write targets"
        );
        assert_eq!(
            writer
                .explain_unset("providers.catalog.groq.kind")?
                .ok_or("an open-map child must explain")?
                .layer
                .path(),
            Some(global.join("providers.toml").as_path()),
            "the add row's file is a settings file, never the credentials store"
        );
        let outcome = writer.set("git.history", &string("rebase"), None)?;
        assert_eq!(outcome.path, global.join("git.toml"));
        assert_ne!(
            outcome.path, credential,
            "the credentials file is no target"
        );
        assert_eq!(
            std::fs::read_to_string(&outcome.path)?,
            "[git]\nhistory = \"rebase\"\n"
        );

        assert_eq!(
            std::fs::read(&credential)?,
            bytes_before,
            "the credentials file's bytes are untouched"
        );
        assert_eq!(
            std::fs::metadata(&credential)?.permissions().mode() & 0o777,
            mode_before,
            "the credentials file's mode is untouched"
        );
        assert_eq!(
            std::fs::metadata(&credential)?.modified()?,
            mtime_before,
            "the credentials file was neither read into a write nor rewritten"
        );
        Ok(())
    }

    #[test]
    fn a_malformed_credentials_store_does_not_affect_a_global_settings_write() -> TestResult {
        // The reviewer's second measurement: an unclosed value in the
        // credentials file used to fail a settings write with the settings
        // editor's words. The store is not a settings file, so its shape cannot
        // decide whether a setting is writable.
        use std::os::unix::fs::PermissionsExt;
        let root = TempDir::new("write-global-malformed")?;
        let global = root.join("replen");
        std::fs::create_dir_all(&global)?;
        let credential = global.join("credentials.toml");
        std::fs::write(&credential, "[groq]\nkey = \"sk-unclosed\n")?;
        std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600))?;
        let bytes_before = std::fs::read(&credential)?;
        let mtime_before = std::fs::metadata(&credential)?.modified()?;

        let writer = Writer::in_directory(&global, Layer::Global);
        assert_eq!(
            writer.hash_for("git.history")?,
            None,
            "a malformed store cannot fail the settings precondition"
        );
        let outcome = writer.set("git.history", &string("rebase"), None)?;
        assert_eq!(outcome.path, global.join("git.toml"));
        assert_eq!(
            std::fs::read(&credential)?,
            bytes_before,
            "the credentials file's bytes are untouched"
        );
        assert_eq!(
            std::fs::metadata(&credential)?.modified()?,
            mtime_before,
            "the credentials file was not rewritten"
        );
        Ok(())
    }

    #[test]
    fn a_write_leaves_no_temporary_file_behind() -> TestResult {
        let root = workspace("write-temp-clean")?;
        file_in(&root, "git.toml", "[git]\nhistory = \"merge\"\n")?;
        let writer = Writer::workspace(root.path());
        let expected = writer.hash_for("git.history")?.ok_or("no hash")?;
        writer.set("git.history", &string("rebase"), Some(&expected))?;
        let leftovers: Vec<String> = std::fs::read_dir(root.join(WORKSPACE_MARKER))?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "the temporary file was not renamed away: {leftovers:?}"
        );
        Ok(())
    }

    #[test]
    fn a_write_keeps_the_mode_of_the_file_it_replaces() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let root = workspace("write-mode")?;
        file_in(&root, "git.toml", "[git]\nhistory = \"merge\"\n")?;
        std::fs::set_permissions(
            root.join(WORKSPACE_MARKER).join("git.toml"),
            std::fs::Permissions::from_mode(0o640),
        )?;
        let writer = Writer::workspace(root.path());
        let expected = writer.hash_for("git.history")?.ok_or("no hash")?;
        writer.set("git.history", &string("rebase"), Some(&expected))?;
        let mode = std::fs::metadata(root.join(WORKSPACE_MARKER).join("git.toml"))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640, "a rename must not silently re-mode the file");
        Ok(())
    }

    #[test]
    fn the_hash_is_the_documented_fnv_value() {
        // A fixed value, so a change to the hash function is a visible diff and
        // not a silent redefinition of every conflict in the tree.
        assert_eq!(content_hash(b"abc"), "e71fa2190541574b");
        assert_eq!(content_hash(b""), "cbf29ce484222325");
        assert_ne!(content_hash(b"abc"), content_hash(b"abd"));
    }

    #[test]
    fn a_cli_value_is_typed_like_a_session_flag() {
        assert_eq!(parse_value("false"), Value::Boolean(false));
        assert_eq!(parse_value("90"), Value::Integer(90));
        assert_eq!(
            parse_value("[\"a\", \"b\"]"),
            Value::Array(vec![string("a"), string("b")])
        );
        assert_eq!(parse_value("squash"), string("squash"));
        assert_eq!(parse_value("\"quoted\""), string("quoted"));
    }
    #[test]
    fn a_canonical_write_creates_config_and_permissions_files() -> TestResult {
        let root = workspace("write-canonical-new")?;
        let writer = Writer::workspace(root.path()).canonical();
        assert!(writer.is_canonical());
        let outcome = writer.set("git.history", &string("rebase"), None)?;
        assert_eq!(
            outcome.path,
            root.join(WORKSPACE_MARKER).join("config.toml")
        );
        assert!(outcome.created);
        let permissions = writer.set(
            "permissions.allow",
            &Value::Array(vec![string("fs.read:src/**")]),
            None,
        )?;
        assert_eq!(
            permissions.path,
            root.join(WORKSPACE_MARKER).join("permissions.toml")
        );
        let config = read(&root, "config.toml")?;
        assert!(config.contains("[git]"));
        assert!(config.contains("history = \"rebase\""));
        let policy = read(&root, "permissions.toml")?;
        assert!(policy.contains("[permissions]"));
        assert!(policy.contains("fs.read:src/**"));
        Ok(())
    }

    #[test]
    fn a_canonical_write_refuses_a_legacy_split_file() -> TestResult {
        let root = workspace("write-canonical-legacy")?;
        file_in(&root, "git.toml", "# legacy\n[git]\nhistory = \"merge\"\n")?;
        let writer = Writer::workspace(root.path()).canonical();
        let error = writer
            .hash_for("git.history")
            .err()
            .ok_or("legacy file accepted")?;
        assert!(matches!(error, WriteError::Unsupported { .. }), "{error}");
        assert!(error.to_string().contains("legacy split config file"));
        assert_eq!(
            read(&root, "git.toml")?,
            "# legacy\n[git]\nhistory = \"merge\"\n"
        );
        Ok(())
    }
}
