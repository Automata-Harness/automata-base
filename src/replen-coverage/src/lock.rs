//! The coverage lockfile: the durable state ADR-0006 makes git-tracked.
//!
//! # Why a file and not a table
//!
//! The index is derived and disposable (ADR-0006 decisions 2 and 4). If the
//! reviewed hashes lived in the index, deleting the marker's `index/` would silently
//! mark every note as unreviewed, and rebuilding would manufacture a different
//! answer than the one a reviewer signed off. So the state that must survive a
//! rebuild lives in `vault/_meta/coverage.lock.json` under the marker, in git, where a
//! status change is a diff a human can read.
//!
//! # One row per claim, and only one writer
//!
//! A row is the claim's identity (its [`ClaimId`], its note, kind and target)
//! and, when a human reviewed it, the fingerprint at review time and the commit
//! that review was against. There are two writers:
//!
//! - [`Lockfile::apply`] refreshes the row's `status` from a compile. It never
//!   writes hashes or a commit; a status is derived, and a compile is not a
//!   review.
//! - [`Lockfile::mark_reviewed`] takes a [`Reviewed`], which only
//!   [`Compiler::review`](crate::replen_coverage::resolve::Compiler::review) can produce. A
//!   caller cannot fabricate one from a string, so "mark reviewed" cannot
//!   become "write the status you wanted".
//!
//! A claim with no reviewed fingerprint is `draft`. That is the whole answer to
//! "a note cannot be marked fresh by editing alone": editing the note is what
//! *creates* the claim, and a claim with no reviewed row is a draft however
//! correct its prose looks.
//!
//! # The format
//!
//! JSON, parsed and written by `serde_json`. The schema is closed and small,
//! the writer is canonical, and the reader refuses an unknown key, a missing
//! key, a duplicate key, claim id or symbol, a bad hash, and a status that does
//! not match the fingerprint beside it:
//!
//! ```json
//! {
//!   "claims": [
//!     {
//!       "hashes": {
//!         "aggregate": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
//!         "nodes": [
//!           {
//!             "api": null,
//!             "body": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
//!             "deps": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
//!             "signature": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
//!             "snippet": null,
//!             "symbol": "kernel:crates/replen-kernel/src/lib.rs#Kernel::spawn"
//!           }
//!         ]
//!       },
//!       "id": "e3b0c44298fc1c14e3b0c44298fc1c14e3b0c44298fc1c14e3b0c44298fc1c14",
//!       "kind": "symbol",
//!       "note": "public/kernel/spawn.md",
//!       "reviewed_commit": "8f1c2a4",
//!       "status": "fresh",
//!       "target": "kernel::Kernel::spawn"
//!     }
//!   ],
//!   "version": 2
//! }
//! ```
//!
//! `serde_json` writes object keys in sorted order, so the example is the
//! bytes this module writes. Rows are sorted by id and nodes by symbol, so a
//! rebuild with no change writes the same bytes. There is no timestamp
//! anywhere: the graph stores no clock, and a status that depended on one would
//! stop being reproducible.
//!
//! # What is not a lockfile
//!
//! A missing file is an empty lockfile: the first compile of a workspace has
//! nothing reviewed yet, and refusing to start would make adopting the feature
//! require a hand-written file. A *present* file that does not parse is an
//! error, never an empty one, because treating corruption as "nothing reviewed"
//! would mark every note a draft and look like a clean first run.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_graph::{ProjectKey, SymbolRef};
use crate::replen_vault::NotePath;
use serde_json::{Map, Value};

use crate::replen_coverage::hash::{ClaimFingerprint, Fingerprint, Hash};
use crate::replen_coverage::resolve::{CompileReport, Reviewed};

/// The repository-relative path of the lockfile (ADR-0006).
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn lock_path() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("vault/_meta/coverage.lock.json")
}

/// The schema version this build writes and reads.
pub const FORMAT_VERSION: u64 = 2;

/// A claim's stable identity in the lockfile.
///
/// The id is a digest of the note path and the claim's selector, not of its
/// line or its hashes: moving a claim down a note and editing the prose around
/// it must not orphan its review, while changing *what* it names must. A note
/// rename is a new id; the old row becomes `orphaned` and stays visible until a
/// human removes it. A snippet claim's ordinal among the note's snippets for
/// the same target is part of its id, because two fences are two claims;
/// deleting the first moves the second's ordinal and shows up as a changed
/// snippet, never as a silent pass.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClaimId(String);

impl ClaimId {
    /// The id of the claim whose identity text is `identity`.
    ///
    /// The caller composes the text (note, kind, target, origin); this function
    /// only makes the digest and refuses to spell it any other way.
    #[must_use]
    pub fn of(identity: &str) -> Self {
        Self(Hash::of(identity).as_str().to_owned())
    }

    /// A digest read back from the lockfile.
    ///
    /// # Errors
    ///
    /// Returns [`LockDefect::NotAnId`] unless the text is exactly what
    /// [`ClaimId::of`] writes.
    pub fn parse(text: &str) -> Result<Self, LockDefect> {
        Hash::parse(text)
            .map(|hash| Self(hash.as_str().to_owned()))
            .map_err(|_| LockDefect::NotAnId(text.to_owned()))
    }

    /// The id as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClaimId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for ClaimId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ClaimId({})", self.0)
    }
}

/// What a claim names, as the lockfile spells it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum ClaimKind {
    /// One symbol, by human key or SCIP identity.
    Symbol,
    /// One file, in whole or through a node selector.
    File,
    /// A path glob.
    Path,
    /// A free query, whose node set the retrieval layer supplies.
    Query,
}

impl ClaimKind {
    /// The spelling the lockfile writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::File => "file",
            Self::Path => "path",
            Self::Query => "query",
        }
    }

    /// Read the spelling the lockfile writes.
    ///
    /// # Errors
    ///
    /// Returns [`LockDefect::InvalidKind`] for any other word.
    pub fn parse(text: &str) -> Result<Self, LockDefect> {
        match text {
            "symbol" => Ok(Self::Symbol),
            "file" => Ok(Self::File),
            "path" => Ok(Self::Path),
            "query" => Ok(Self::Query),
            other => Err(LockDefect::InvalidKind(other.to_owned())),
        }
    }
}

impl fmt::Display for ClaimKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One claim, as the lockfile holds it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LockEntry {
    id: ClaimId,
    note: NotePath,
    kind: ClaimKind,
    target: String,
    status: String,
    reviewed_commit: Option<String>,
    hashes: Option<ClaimFingerprint>,
}

impl LockEntry {
    /// The claim's identity.
    #[must_use]
    pub const fn id(&self) -> &ClaimId {
        &self.id
    }

    /// The note that declares it.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// What it names.
    #[must_use]
    pub const fn kind(&self) -> ClaimKind {
        self.kind
    }

    /// The selector's target text.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The last status a compile wrote, spelled as the compiler spells it.
    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    /// The commit the review was against, when it was reviewed.
    #[must_use]
    pub fn reviewed_commit(&self) -> Option<&str> {
        self.reviewed_commit.as_deref()
    }

    /// The fingerprint recorded at review time, when it was reviewed.
    #[must_use]
    pub const fn hashes(&self) -> Option<&ClaimFingerprint> {
        self.hashes.as_ref()
    }

    /// The same row with the compile's status.
    fn set_status(&mut self, status: &str) {
        status.clone_into(&mut self.status);
    }

    /// A row for a claim that has never been reviewed.
    fn draft(id: ClaimId, note: NotePath, kind: ClaimKind, target: String, status: &str) -> Self {
        Self {
            id,
            note,
            kind,
            target,
            status: status.to_owned(),
            reviewed_commit: None,
            hashes: None,
        }
    }
}

/// Every row of the git-tracked coverage state.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Lockfile {
    entries: BTreeMap<ClaimId, LockEntry>,
}

impl Lockfile {
    /// An empty lockfile.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The rows, in id order.
    pub fn entries(&self) -> impl Iterator<Item = &LockEntry> {
        self.entries.values()
    }

    /// How many rows the lockfile holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the lockfile holds no row.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The row for `id`, when there is one.
    #[must_use]
    pub fn get(&self, id: &ClaimId) -> Option<&LockEntry> {
        self.entries.get(id)
    }

    /// Refresh every row's status from `report`, and orphan the rows whose
    /// claim the report no longer carries.
    ///
    /// The report is the whole compile: every note of the vault was read. A
    /// caller that compiled one note would orphan every other note's claims,
    /// so [`Compiler::compile`](crate::replen_coverage::resolve::Compiler::compile) takes the
    /// whole note set and this method's contract is the same one.
    ///
    /// Hashes and reviewed commits are never touched here. A status is derived;
    /// a review is not.
    pub fn apply(&mut self, report: &CompileReport) {
        let mut seen: BTreeSet<ClaimId> = BTreeSet::new();
        for claim in report.claims() {
            seen.insert(claim.id().clone());
            let status = claim.status().as_str();
            if let Some(entry) = self.entries.get_mut(claim.id()) {
                entry.set_status(status);
                if entry.note != *claim.note() {
                    entry.note = claim.note().clone();
                }
                if entry.kind != claim.kind() {
                    entry.kind = claim.kind();
                }
                if entry.target != claim.target() {
                    claim.target().clone_into(&mut entry.target);
                }
            } else {
                let entry = LockEntry::draft(
                    claim.id().clone(),
                    claim.note().clone(),
                    claim.kind(),
                    claim.target().to_owned(),
                    status,
                );
                self.entries.insert(claim.id().clone(), entry);
            }
        }
        for (id, entry) in &mut self.entries {
            if !seen.contains(id) {
                entry.set_status("orphaned");
            }
        }
    }

    /// Record a completed review.
    ///
    /// [`Reviewed`] has no public constructor, so the only way to call this is
    /// to have resolved the claim and hashed it a moment ago. The row's status
    /// becomes `fresh`: the review is the statement that the note matches the
    /// code *now*.
    pub fn mark_reviewed(&mut self, reviewed: &Reviewed) {
        let entry = self
            .entries
            .entry(reviewed.id().clone())
            .or_insert_with(|| {
                LockEntry::draft(
                    reviewed.id().clone(),
                    reviewed.note().clone(),
                    reviewed.kind(),
                    reviewed.target().to_owned(),
                    "fresh",
                )
            });
        entry.note = reviewed.note().clone();
        entry.kind = reviewed.kind();
        reviewed.target().clone_into(&mut entry.target);
        entry.status = String::from("fresh");
        entry.reviewed_commit = Some(reviewed.commit().to_owned());
        entry.hashes = Some(reviewed.hashes().clone());
    }

    /// Remove the orphaned rows, returning how many went.
    ///
    /// Deletion is a human act: a row whose note was renamed or whose claim was
    /// deleted stays `orphaned` until someone decides its history is no longer
    /// worth reading. This function is that decision, and it is never called by
    /// a compile.
    pub fn prune(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, entry| entry.status != "orphaned");
        before - self.entries.len()
    }

    /// The lockfile as the canonical JSON this module writes.
    ///
    /// Object keys are written in sorted order and rows are sorted by id, so
    /// a rebuild with no change writes the same bytes. The serializer can fail
    /// only if the in-memory value is not a JSON value, which the constructors
    /// prevent; the error is still reported rather than hidden.
    ///
    /// # Errors
    ///
    /// Returns [`LockDefect::Serde`] when the in-memory lockfile cannot be
    /// serialized.
    pub fn to_json(&self) -> Result<String, LockDefect> {
        let mut root = Map::new();
        root.insert("version".to_owned(), Value::from(FORMAT_VERSION));
        let claims = self.entries.values().map(entry_value).collect();
        root.insert("claims".to_owned(), Value::Array(claims));
        let mut text =
            serde_json::to_string_pretty(&Value::Object(root)).map_err(LockDefect::Serde)?;
        text.push('\n');
        Ok(text)
    }

    /// Read the canonical JSON this module writes.
    ///
    /// # Errors
    ///
    /// Returns [`LockDefect`] for a syntax error, an unknown key, a missing
    /// key, a duplicate key, claim id or symbol, or a value this schema does
    /// not allow.
    pub fn parse(text: &str) -> Result<Self, LockDefect> {
        let raw: RawLock = serde_json::from_str(text).map_err(|error| json_error(&error))?;
        parse_lockfile(raw)
    }

    /// Read the lockfile at `path`.
    ///
    /// A missing file is an empty lockfile; see the module documentation.
    ///
    /// # Errors
    ///
    /// Returns [`LockDefect::Io`] when the file exists and cannot be read, and
    /// the parse defects of [`Lockfile::parse`] when it does not parse.
    pub fn read(path: impl AsRef<Path>) -> Result<Self, LockDefect> {
        let path = path.as_ref();
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(source) => Err(LockDefect::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Write the lockfile at `path`, atomically and durably.
    ///
    /// The bytes go to a sibling temporary file, are synced, and are renamed
    /// into place; the parent directory is synced after the rename. A reader
    /// therefore never sees half a lockfile, and a crash leaves either the
    /// previous file or the new one. The temporary name carries the process
    /// id, because two compiles in one workspace would otherwise write the
    /// same file.
    ///
    /// # Errors
    ///
    /// Returns [`LockDefect::Io`] when a parent directory cannot be created,
    /// the temporary file cannot be written or synced, the rename fails, or
    /// the directory cannot be synced. A temporary file that cannot be
    /// removed after a failed rename is reported by the same error rather
    /// than ignored.
    pub fn write(&self, path: impl AsRef<Path>) -> Result<(), LockDefect> {
        let path = path.as_ref();
        let io = |source: std::io::Error| LockDefect::Io {
            path: path.to_path_buf(),
            source,
        };
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        if let Some(parent) = parent {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let text = self.to_json()?;
        let temporary = temporary_path(path);
        let mut file = std::fs::File::create(&temporary).map_err(io)?;
        std::io::Write::write_all(&mut file, text.as_bytes()).map_err(io)?;
        file.sync_all().map_err(io)?;
        drop(file);
        if let Err(source) = std::fs::rename(&temporary, path) {
            let removed = std::fs::remove_file(&temporary);
            if removed.is_err() {
                return Err(LockDefect::Io {
                    path: temporary,
                    source,
                });
            }
            return Err(io(source));
        }
        let directory =
            std::fs::File::open(parent.unwrap_or_else(|| Path::new("."))).map_err(io)?;
        directory.sync_all().map_err(io)?;
        Ok(())
    }
}

/// The temporary file a write goes through.
fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    PathBuf::from(name)
}

/// One claim as a JSON object.
fn entry_value(entry: &LockEntry) -> Value {
    let mut row = Map::new();
    row.insert("id".to_owned(), Value::String(entry.id.as_str().to_owned()));
    row.insert(
        "note".to_owned(),
        Value::String(entry.note.as_str().to_owned()),
    );
    row.insert(
        "kind".to_owned(),
        Value::String(entry.kind.as_str().to_owned()),
    );
    row.insert("target".to_owned(), Value::String(entry.target.clone()));
    row.insert("status".to_owned(), Value::String(entry.status.clone()));
    row.insert(
        "reviewed_commit".to_owned(),
        entry
            .reviewed_commit
            .as_ref()
            .map_or(Value::Null, |commit| Value::String(commit.clone())),
    );
    row.insert(
        "hashes".to_owned(),
        entry.hashes.as_ref().map_or(Value::Null, hashes_value),
    );
    Value::Object(row)
}

/// One claim's fingerprint as a JSON object.
fn hashes_value(hashes: &ClaimFingerprint) -> Value {
    let mut fingerprint = Map::new();
    fingerprint.insert(
        "aggregate".to_owned(),
        Value::String(hashes.hash().as_str().to_owned()),
    );
    let nodes = hashes
        .nodes()
        .iter()
        .map(|(symbol, node)| node_value(symbol, node))
        .collect();
    fingerprint.insert("nodes".to_owned(), Value::Array(nodes));
    Value::Object(fingerprint)
}

/// One node's fingerprint as a JSON object.
fn node_value(symbol: &SymbolRef, fingerprint: &Fingerprint) -> Value {
    let mut node = Map::new();
    node.insert(
        "symbol".to_owned(),
        Value::String(format!("{}:{}", symbol.project(), symbol.key())),
    );
    node.insert(
        "signature".to_owned(),
        Value::String(fingerprint.signature().as_str().to_owned()),
    );
    node.insert(
        "body".to_owned(),
        Value::String(fingerprint.body().as_str().to_owned()),
    );
    node.insert(
        "deps".to_owned(),
        Value::String(fingerprint.deps().as_str().to_owned()),
    );
    node.insert(
        "api".to_owned(),
        fingerprint
            .api()
            .map_or(Value::Null, |hash| Value::String(hash.as_str().to_owned())),
    );
    node.insert(
        "snippet".to_owned(),
        fingerprint
            .snippet()
            .map_or(Value::Null, |hash| Value::String(hash.as_str().to_owned())),
    );
    Value::Object(node)
}

/// Why a lockfile or a claim id could not be read.
#[derive(Debug)]
pub enum LockDefect {
    /// The file could not be read or written.
    Io {
        /// The path the operation named.
        path: PathBuf,
        /// What the filesystem said.
        source: std::io::Error,
    },
    /// The bytes are not the JSON this module writes.
    Syntax {
        /// The character column where the reader stopped.
        at: usize,
        /// What it expected there.
        what: String,
    },
    /// The JSON could not be serialized.
    Serde(serde_json::Error),
    /// The schema version is not one this build reads.
    Version(u64),
    /// An object carries a key this schema does not define.
    UnknownKey(String),
    /// The same object key, claim id or symbol is declared twice.
    DuplicateKey(String),
    /// A required key is absent.
    MissingKey(&'static str),
    /// A claim id is not what [`ClaimId::of`] writes.
    NotAnId(String),
    /// A node's symbol is not `project:key`.
    InvalidSymbol(String),
    /// A path is not a vault note path.
    InvalidPath(String),
    /// A kind is not `symbol`, `file`, `path` or `query`.
    InvalidKind(String),
    /// A status is not a claim status this compiler writes.
    InvalidStatus(String),
    /// A reviewed commit is not a commit.
    InvalidCommit(String),
    /// A reviewed fingerprint carries no node.
    EmptyNodes,
    /// A row has a commit without a fingerprint, or a fingerprint without a
    /// commit; a reviewed status without a fingerprint; or a draft with one.
    Inconsistent(String),
}

impl fmt::Display for LockDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Syntax { at, what } => write!(formatter, "column {at}: {what}"),
            Self::Serde(error) => write!(formatter, "the lockfile is not serializable: {error}"),
            Self::Version(version) => write!(
                formatter,
                "lockfile version {version}; this build reads version {FORMAT_VERSION}"
            ),
            Self::UnknownKey(key) => write!(formatter, "unknown key `{key}`"),
            Self::DuplicateKey(key) => write!(formatter, "`{key}` is declared twice"),
            Self::MissingKey(key) => write!(formatter, "missing key `{key}`"),
            Self::NotAnId(text) => write!(formatter, "`{text}` is not a claim id"),
            Self::InvalidSymbol(text) => write!(formatter, "`{text}` is not a symbol identity"),
            Self::InvalidPath(text) => write!(formatter, "`{text}` is not a note path"),
            Self::InvalidKind(text) => write!(formatter, "`{text}` is not a claim kind"),
            Self::InvalidStatus(text) => write!(formatter, "`{text}` is not a claim status"),
            Self::InvalidCommit(text) => write!(formatter, "`{text}` is not a reviewed commit"),
            Self::EmptyNodes => formatter.write_str("a reviewed fingerprint carries no node"),
            Self::Inconsistent(id) => write!(
                formatter,
                "claim `{id}` has a reviewed status without a fingerprint, a fingerprint with a draft status, or a commit without its pair"
            ),
        }
    }
}

impl std::error::Error for LockDefect {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Serde(error) => Some(error),
            _ => None,
        }
    }
}

/// The top-level lockfile object, bound by a struct so a duplicate field is a
/// serde error rather than a silent last-wins.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLock {
    version: u64,
    claims: Vec<RawEntry>,
}

/// One claim object.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    id: String,
    note: String,
    kind: String,
    target: String,
    status: String,
    reviewed_commit: Option<String>,
    hashes: Option<RawHashes>,
}

/// One claim's fingerprint object.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHashes {
    aggregate: String,
    nodes: Vec<RawNode>,
}

/// One node's fingerprint object.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNode {
    symbol: String,
    signature: String,
    body: String,
    deps: String,
    api: Option<String>,
    snippet: Option<String>,
}

/// Map a serde error to the typed lockfile defect, preserving the key a
/// duplicate or unknown field names.
fn json_error(error: &serde_json::Error) -> LockDefect {
    let message = error.to_string();
    if let Some(key) = quoted_key(&message, "duplicate field `") {
        return LockDefect::DuplicateKey(key);
    }
    if let Some(key) = quoted_key(&message, "unknown field `") {
        return LockDefect::UnknownKey(key);
    }
    if let Some(key) = quoted_key(&message, "missing field `")
        && let Some(field) = static_field(&key)
    {
        return LockDefect::MissingKey(field);
    }
    LockDefect::Syntax {
        at: error.column(),
        what: message,
    }
}

/// The key inside `prefix` and the first closing backtick.
fn quoted_key(message: &str, prefix: &str) -> Option<String> {
    let rest = message.strip_prefix(prefix)?;
    let key = rest.split('`').next()?;
    if key.is_empty() {
        None
    } else {
        Some(key.to_owned())
    }
}

/// The static `MissingKey` spelling of a lockfile field.
fn static_field(key: &str) -> Option<&'static str> {
    Some(match key {
        "version" => "version",
        "claims" => "claims",
        "id" => "id",
        "note" => "note",
        "kind" => "kind",
        "target" => "target",
        "status" => "status",
        "reviewed_commit" => "reviewed_commit",
        "hashes" => "hashes",
        "aggregate" => "aggregate",
        "nodes" => "nodes",
        "symbol" => "symbol",
        "signature" => "signature",
        "body" => "body",
        "deps" => "deps",
        "api" => "api",
        "snippet" => "snippet",
        _ => return None,
    })
}

/// Read a bound lockfile and check the schema rules the raw structs cannot.
fn parse_lockfile(raw: RawLock) -> Result<Lockfile, LockDefect> {
    if raw.version != FORMAT_VERSION {
        return Err(LockDefect::Version(raw.version));
    }
    let mut entries = BTreeMap::new();
    for item in raw.claims {
        let row = bind_entry(item)?;
        let id = row.id.clone();
        if entries.insert(id.clone(), row).is_some() {
            return Err(LockDefect::DuplicateKey(format!("claim id {id}")));
        }
    }
    Ok(Lockfile { entries })
}

/// Bind one claim object.
fn bind_entry(raw: RawEntry) -> Result<LockEntry, LockDefect> {
    let id = ClaimId::parse(&raw.id)?;
    let note = NotePath::parse(&raw.note).map_err(|_| LockDefect::InvalidPath(raw.note.clone()))?;
    let kind = ClaimKind::parse(&raw.kind)?;
    if raw.target.is_empty() {
        return Err(LockDefect::InvalidKind(String::from("an empty target")));
    }
    let status = raw.status;
    if !crate::replen_coverage::resolve::Status::is_spelling(&status) || status == "uncovered" {
        return Err(LockDefect::InvalidStatus(status));
    }
    let reviewed_commit = match raw.reviewed_commit {
        Some(commit) => {
            if !is_commit(&commit) {
                return Err(LockDefect::InvalidCommit(commit));
            }
            Some(commit)
        }
        None => None,
    };
    let hashes = raw.hashes.map(bind_hashes).transpose()?;
    if reviewed_commit.is_some() != hashes.is_some() {
        return Err(LockDefect::Inconsistent(id.to_string()));
    }
    let reviewed = status == "fresh" || status.starts_with("stale:");
    if reviewed && hashes.is_none() {
        return Err(LockDefect::Inconsistent(id.to_string()));
    }
    if status == "draft" && hashes.is_some() {
        return Err(LockDefect::Inconsistent(id.to_string()));
    }
    Ok(LockEntry {
        id,
        note,
        kind,
        target: raw.target,
        status,
        reviewed_commit,
        hashes,
    })
}

/// Whether `text` is a commit id this lockfile accepts.
pub(crate) fn is_commit(text: &str) -> bool {
    (7..=64).contains(&text.len())
        && text
            .chars()
            .all(|character| character.is_ascii_hexdigit() && !character.is_uppercase())
}

/// Bind one claim's reviewed fingerprint.
fn bind_hashes(raw: RawHashes) -> Result<ClaimFingerprint, LockDefect> {
    let aggregate =
        Hash::parse(&raw.aggregate).map_err(|_| LockDefect::NotAnId(raw.aggregate.clone()))?;
    let mut map = BTreeMap::new();
    for node in raw.nodes {
        let (symbol, fingerprint) = bind_node(node)?;
        if map.insert(symbol.clone(), fingerprint).is_some() {
            return Err(LockDefect::DuplicateKey(format!("symbol {symbol}")));
        }
    }
    if map.is_empty() {
        return Err(LockDefect::EmptyNodes);
    }
    Ok(ClaimFingerprint::from_parts(aggregate, map))
}

/// Bind one node's fingerprint.
fn bind_node(raw: RawNode) -> Result<(SymbolRef, Fingerprint), LockDefect> {
    let symbol = parse_symbol(&raw.symbol)?;
    let signature =
        Hash::parse(&raw.signature).map_err(|_| LockDefect::NotAnId(raw.signature.clone()))?;
    let body = Hash::parse(&raw.body).map_err(|_| LockDefect::NotAnId(raw.body.clone()))?;
    let deps = Hash::parse(&raw.deps).map_err(|_| LockDefect::NotAnId(raw.deps.clone()))?;
    let api = match raw.api {
        Some(text) => Some(Hash::parse(&text).map_err(|_| LockDefect::NotAnId(text.clone()))?),
        None => None,
    };
    let snippet = match raw.snippet {
        Some(text) => Some(Hash::parse(&text).map_err(|_| LockDefect::NotAnId(text.clone()))?),
        None => None,
    };
    Ok((
        symbol,
        Fingerprint::from_parts(signature, body, deps, api, snippet),
    ))
}

/// Read a symbol identity as `project:key`.
fn parse_symbol(text: &str) -> Result<SymbolRef, LockDefect> {
    let Some((project, key)) = text.split_once(':') else {
        return Err(LockDefect::InvalidSymbol(text.to_owned()));
    };
    let project =
        ProjectKey::parse(project).map_err(|_| LockDefect::InvalidSymbol(text.to_owned()))?;
    SymbolRef::new(&project, key).map_err(|_| LockDefect::InvalidSymbol(text.to_owned()))
}

#[cfg(test)]
mod lock_tests {
    use std::error::Error;

    use crate::replen_coverage::resolve::support;
    use crate::replen_coverage::resolve::{CompileReport, Compiler, NoteDocument, Status};

    use super::*;

    type Test = Result<(), Box<dyn Error>>;

    /// One reviewed 64-hex hash, so a hand-written row is valid JSON *and* a
    /// valid fingerprint.
    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// A draft row, as the writer would spell it.
    fn draft_row(id: &str, status: &str, commit: Option<&str>, hashes: &str) -> String {
        let commit = commit.map_or_else(|| String::from("null"), |commit| format!("\"{commit}\""));
        format!(
            "{{ \"id\": \"{id}\", \"note\": \"internal/coverage/open.md\", \
             \"kind\": \"symbol\", \"target\": \"kernel::open\", \"status\": \"{status}\", \
             \"reviewed_commit\": {commit}, \"hashes\": {hashes} }}"
        )
    }

    /// A reviewed fingerprint object over one node.
    fn reviewed_hashes(hash: &str) -> String {
        format!(
            "{{ \"aggregate\": \"{hash}\", \"nodes\": [ {{ \
             \"symbol\": \"kernel:sources/rust/lib.rs#open\", \
             \"signature\": \"{hash}\", \"body\": \"{hash}\", \"deps\": \"{hash}\", \
             \"api\": null, \"snippet\": null }} ] }}"
        )
    }

    /// A lockfile around some rows.
    fn lockfile(rows: &[String]) -> String {
        format!("{{\"version\": 2, \"claims\": [{}]}}", rows.join(","))
    }

    /// A reviewed lockfile over the fixture world's reviewed claim set.
    fn reviewed() -> Result<
        (
            Compiler,
            Vec<crate::replen_coverage::resolve::NoteDocument>,
            Lockfile,
        ),
        Box<dyn Error>,
    > {
        let notes = vec![
            support::note("open.md")?,
            support::note("caller.md")?,
            support::note("snippet.md")?,
            support::note("file.md")?,
            support::note("path.md")?,
        ];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;
        Ok((world, notes, lock))
    }

    /// The statuses of a report, in a form two compiles can be compared by.
    fn statuses(report: &CompileReport) -> Vec<(String, String, String)> {
        report
            .claims()
            .iter()
            .map(|claim| {
                (
                    claim.note().to_string(),
                    claim.target().to_owned(),
                    claim.status().as_str().to_owned(),
                )
            })
            .collect()
    }

    /// The statuses of a report in claim order.
    fn status_vector(report: &CompileReport) -> Vec<Status> {
        report
            .claims()
            .iter()
            .map(super::super::resolve::CompiledClaim::status)
            .collect()
    }

    /// The reviewed notes with the snippet fence edited so it no longer occurs
    /// in the source.
    fn edited_snippet(notes: &[NoteDocument]) -> Result<Vec<NoteDocument>, Box<dyn Error>> {
        let mut edited = notes.to_vec();
        let at = edited
            .iter()
            .position(|note| note.path().as_str().ends_with("snippet.md"))
            .ok_or("the snippet note is missing")?;
        let source = edited[at]
            .source()
            .replace("attempts += 1;", "attempts += 2;");
        edited[at] = NoteDocument::new(edited[at].path().clone(), source);
        Ok(edited)
    }

    type RebuildCase = (
        &'static str,
        Compiler,
        Compiler,
        Vec<crate::replen_coverage::resolve::NoteDocument>,
        Lockfile,
        Vec<Status>,
    );

    /// Every rebuild scenario: the two worlds, the notes, the starting lock
    /// and the status vector the compile must produce.
    fn rebuild_cases(
        reviewed_notes: &[crate::replen_coverage::resolve::NoteDocument],
        snippet_notes: Vec<crate::replen_coverage::resolve::NoteDocument>,
        lock: &Lockfile,
    ) -> Result<Vec<RebuildCase>, Box<dyn Error>> {
        Ok(vec![
            (
                "fresh",
                support::world("lib.rs", "mod.py", "load.cc")?,
                support::world("lib.rs", "mod.py", "load.cc")?,
                reviewed_notes.to_vec(),
                lock.clone(),
                vec![Status::Fresh; 5],
            ),
            (
                "stale:signature",
                support::world("signature.rs", "mod.py", "load.cc")?,
                support::world("signature.rs", "mod.py", "load.cc")?,
                reviewed_notes.to_vec(),
                lock.clone(),
                vec![
                    Status::Fresh,
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Signature),
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Signature),
                    Status::Fresh,
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Signature),
                ],
            ),
            (
                "stale:body",
                support::world("body.rs", "mod.py", "load.cc")?,
                support::world("body.rs", "mod.py", "load.cc")?,
                reviewed_notes.to_vec(),
                lock.clone(),
                vec![
                    Status::Fresh,
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Body),
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Body),
                    Status::Fresh,
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Body),
                ],
            ),
            (
                "stale:snippet",
                support::world("lib.rs", "mod.py", "load.cc")?,
                support::world("lib.rs", "mod.py", "load.cc")?,
                snippet_notes,
                lock.clone(),
                vec![
                    Status::Fresh,
                    Status::Fresh,
                    Status::Fresh,
                    Status::Fresh,
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Snippet),
                ],
            ),
            (
                "stale:dependency",
                support::world("dep.rs", "mod.py", "load.cc")?,
                support::world("dep.rs", "mod.py", "load.cc")?,
                reviewed_notes.to_vec(),
                lock.clone(),
                vec![
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Dependency),
                    Status::Stale(crate::replen_coverage::resolve::StaleReason::Signature),
                    Status::Fresh,
                    Status::Fresh,
                    Status::Fresh,
                ],
            ),
            (
                "draft",
                support::world("lib.rs", "mod.py", "load.cc")?,
                support::world("lib.rs", "mod.py", "load.cc")?,
                reviewed_notes.to_vec(),
                Lockfile::new(),
                vec![Status::Draft; 5],
            ),
        ])
    }

    #[test]
    fn lockfile_survives_rebuild() -> Test {
        // Every claim status a rebuild can meet: the file writes the statuses a
        // compile derived, a fresh compiler parses the file, the full status
        // vector comes back, and no byte moves.
        let reviewed_notes = vec![
            support::note("open.md")?,
            support::note("caller.md")?,
            support::note("snippet.md")?,
            support::note("file.md")?,
            support::note("path.md")?,
        ];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &reviewed_notes, "8f1c2a4")?;
        let snippet_notes = edited_snippet(&reviewed_notes)?;

        // The report order is caller, file, open, path, snippet.
        for (name, first_world, second_world, notes, base, expected) in
            rebuild_cases(&reviewed_notes, snippet_notes, &lock)?
        {
            let mut working = base;
            let first = first_world.compile(&notes, &working);
            assert!(first.is_clean(), "{name}: refusals {:?}", first.refusals());
            assert_eq!(
                status_vector(&first),
                expected,
                "{name}: the compile did not carry the full status vector"
            );
            working.apply(&first);
            let json = working.to_json()?;

            let mut rebuilt = Lockfile::parse(&json)?;
            let second = second_world.compile(&notes, &rebuilt);
            assert_eq!(
                status_vector(&second),
                status_vector(&first),
                "{name}: statuses moved"
            );
            rebuilt.apply(&second);
            assert_eq!(rebuilt.to_json()?, json, "{name}: bytes moved");
        }

        statuses_outside_the_table(&world)?;
        Ok(())
    }

    /// The `unknown` and `orphaned` statuses survive a rebuild too.
    fn statuses_outside_the_table(world: &Compiler) -> Test {
        // `unknown`: a generated file is a status a rebuild must also keep.
        let generated = vec![support::note("generated.md")?];
        let generated_world = support::world("lib.rs", "mod.py", "load.cc")?;
        let mut working = Lockfile::new();
        let first = generated_world.compile(&generated, &working);
        assert_eq!(
            status_vector(&first),
            vec![Status::Unknown(
                crate::replen_coverage::resolve::UnknownReason::Generated
            )]
        );
        working.apply(&first);
        let json = working.to_json()?;
        let rebuilt = Lockfile::parse(&json)?;
        let second = generated_world.compile(&generated, &rebuilt);
        assert_eq!(status_vector(&second), status_vector(&first));
        let mut rebuilt = rebuilt;
        rebuilt.apply(&second);
        assert_eq!(rebuilt.to_json()?, json);

        // `orphaned`: reviewed while it resolved, then the symbol is gone.
        let orphan = vec![support::note("orphan.md")?];
        let mut working = support::review_all(world, &orphan, "8f1c2a4")?;
        let without = support::world_dropping("lib.rs", "mod.py", "load.cc", Some("helper"))?;
        let first = without.compile(&orphan, &working);
        assert_eq!(first.claims()[0].status(), Status::Orphaned);
        working.apply(&first);
        let json = working.to_json()?;
        let rebuilt_without =
            support::world_dropping("lib.rs", "mod.py", "load.cc", Some("helper"))?;
        let second = rebuilt_without.compile(&orphan, &Lockfile::parse(&json)?);
        assert_eq!(statuses(&second), statuses(&first));
        let mut rebuilt = Lockfile::parse(&json)?;
        rebuilt.apply(&second);
        assert_eq!(rebuilt.to_json()?, json);
        Ok(())
    }

    #[test]
    fn lockfile_lives_at_the_vault_path() {
        assert_eq!(
            lock_path(),
            Path::new(&format!(
                "{WORKSPACE_MARKER}/vault/_meta/coverage.lock.json"
            ))
        );
        assert_eq!(FORMAT_VERSION, 2);
    }

    #[test]
    fn lockfile_a_missing_file_is_empty() -> Test {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"))
            .join("../../target/replen-coverage-absent.lock.json");
        let _ = std::fs::remove_file(&path);
        let lock = Lockfile::read(&path)?;
        assert!(lock.is_empty());
        Ok(())
    }

    #[test]
    fn lockfile_writes_and_reads_a_file() -> Test {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"))
            .join("../../target/replen-coverage-tests/coverage.lock.json");
        let (_, _, lock) = reviewed()?;
        lock.write(&path)?;
        let read = Lockfile::read(&path)?;
        assert_eq!(read, lock);
        std::fs::remove_file(&path)?;
        std::fs::remove_dir(path.parent().unwrap_or_else(|| Path::new(".")))?;
        Ok(())
    }

    #[test]
    fn lockfile_refuses_an_unknown_key() -> Test {
        let (_, _, lock) = reviewed()?;
        let json = lock.to_json()?.replacen("\"version\"", "\"verzion\"", 1);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::UnknownKey(key)) if key == "verzion"
        ));
        let extra = lock
            .to_json()?
            .replacen("\"claims\"", "\"extra\": 1,\n  \"claims\"", 1);
        assert!(matches!(
            Lockfile::parse(&extra),
            Err(LockDefect::UnknownKey(key)) if key == "extra"
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_the_same_id_twice() -> Test {
        let row = draft_row(HASH, "draft", None, "null");
        let json = lockfile(&[row.clone(), row]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::DuplicateKey(_))
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_duplicate_top_level_key() -> Test {
        let json = "{\"version\": 2, \"version\": 2, \"claims\": []}";
        assert!(matches!(
            Lockfile::parse(json),
            Err(LockDefect::DuplicateKey(key)) if key == "version"
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_duplicate_row_key() -> Test {
        let row = draft_row(HASH, "draft", None, "null").replacen(
            "\"status\": \"draft\"",
            "\"status\": \"draft\", \"status\": \"draft\"",
            1,
        );
        let json = lockfile(&[row]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::DuplicateKey(key)) if key == "status"
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_duplicate_hash_key() -> Test {
        let hashes = reviewed_hashes(HASH).replacen(
            "\"aggregate\": \"",
            &format!("\"aggregate\": \"{HASH}\", \"aggregate\": \""),
            1,
        );
        let json = lockfile(&[draft_row(HASH, "fresh", Some("8f1c2a4"), &hashes)]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::DuplicateKey(key)) if key == "aggregate"
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_duplicate_node_key() -> Test {
        let hashes = reviewed_hashes(HASH).replacen(
            "\"symbol\": \"",
            "\"symbol\": \"kernel:sources/rust/lib.rs#open\", \"symbol\": \"",
            1,
        );
        let json = lockfile(&[draft_row(HASH, "fresh", Some("8f1c2a4"), &hashes)]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::DuplicateKey(key)) if key == "symbol"
        ));
        Ok(())
    }

    #[test]
    fn lockfile_parses_a_canonical_control() -> Test {
        let json = lockfile(&[draft_row(HASH, "draft", None, "null")]);
        assert!(Lockfile::parse(&json).is_ok());
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_commit_without_a_fingerprint() -> Test {
        let json = lockfile(&[draft_row(HASH, "fresh", Some("8f1c2a4"), "null")]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::Inconsistent(_))
        ));
        let json = lockfile(&[draft_row(HASH, "draft", None, &reviewed_hashes(HASH))]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::Inconsistent(_))
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_reviewed_status_without_a_fingerprint() -> Test {
        for status in ["fresh", "stale:body"] {
            let json = lockfile(&[draft_row(HASH, status, None, "null")]);
            assert!(
                matches!(Lockfile::parse(&json), Err(LockDefect::Inconsistent(_))),
                "`{status}` without a fingerprint should be inconsistent"
            );
        }
        Ok(())
    }

    #[test]
    fn lockfile_refuses_uncovered_on_a_claim_row() -> Test {
        let json = lockfile(&[draft_row(HASH, "uncovered", None, "null")]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::InvalidStatus(status)) if status == "uncovered"
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_draft_with_a_fingerprint() -> Test {
        let json = lockfile(&[draft_row(
            HASH,
            "draft",
            Some("8f1c2a4"),
            &reviewed_hashes(HASH),
        )]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::Inconsistent(_))
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_empty_nodes() -> Test {
        let hashes = format!("{{ \"aggregate\": \"{HASH}\", \"nodes\": [] }}");
        let json = lockfile(&[draft_row(HASH, "fresh", Some("8f1c2a4"), &hashes)]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::EmptyNodes)
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_status_it_did_not_write() -> Test {
        let json = lockfile(&[draft_row(HASH, "nearly", None, "null")]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::InvalidStatus(status)) if status == "nearly"
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_hand_edited_hash() -> Test {
        let json = lockfile(&[draft_row(
            HASH,
            "fresh",
            Some("8f1c2a4"),
            &reviewed_hashes("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"),
        )]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::NotAnId(_))
        ));
        Ok(())
    }

    #[test]
    fn lockfile_refuses_a_bad_id() -> Test {
        let json = lockfile(&[draft_row("not-an-id", "draft", None, "null")]);
        assert!(matches!(
            Lockfile::parse(&json),
            Err(LockDefect::NotAnId(_))
        ));
        Ok(())
    }

    #[test]
    fn lockfile_escapes_what_it_writes() -> Test {
        let json = "{\"version\":2,\"claims\":[{\"id\":\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\
            \"note\":\"internal/caf\\u00e9.md\",\"kind\":\"symbol\",\
            \"target\":\"a\\tb\",\"status\":\"draft\",\
            \"reviewed_commit\":null,\"hashes\":null}]}";
        let lock = Lockfile::parse(json)?;
        let row = lock.entries().next().ok_or("one row")?;
        assert_eq!(row.note().as_str(), "internal/caf\u{e9}.md");
        assert_eq!(row.target(), "a\tb");
        let written = lock.to_json()?;
        assert!(written.contains("caf\u{e9}.md"));
        assert!(written.contains("a\\tb"));
        assert_eq!(Lockfile::parse(&written)?, lock);
        Ok(())
    }

    #[test]
    fn lockfile_prune_removes_orphans() -> Test {
        let (world, notes, mut lock) = reviewed()?;
        let only_open = &notes[..1];
        let report = world.compile(only_open, &lock);
        lock.apply(&report);
        assert!(lock.entries().any(|entry| entry.status() == "orphaned"));
        let removed = lock.prune();
        assert!(removed > 0);
        assert!(lock.entries().all(|entry| entry.status() != "orphaned"));
        Ok(())
    }

    #[test]
    fn lockfile_a_review_records_the_commit_and_the_fingerprint() -> Test {
        let notes = vec![support::note("open.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;
        let entry = lock.entries().next().ok_or("one row")?;
        assert_eq!(entry.status(), "fresh");
        assert_eq!(entry.reviewed_commit(), Some("8f1c2a4"));
        assert!(entry.hashes().is_some());
        assert_eq!(entry.kind(), ClaimKind::Symbol);
        assert_eq!(entry.target(), "kernel::open");
        Ok(())
    }
}
