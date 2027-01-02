//! Per-skill Python overlays: install, fingerprint, bind, snapshot, restore.
//!
//! A skill ships Python, and it is installed into an overlay of its own:
//! `<session>/skills/<name>` (S5.2). The main virtual environment is
//! read-execute and is never an install target. [`Overlays::start`] is the only
//! entry point that runs `uv`, and it is called once at kernel start; nothing on
//! [`Overlays`] installs a skill after that. A skill added or changed on disk is
//! therefore picked up by the *next* start, which says so in [`Notice`].
//!
//! # The command
//!
//! For a skill with pinned requirements, the install is:
//!
//! ```text
//! uv pip install --python <venv>/bin/python --target <session>/skills/<name> \
//!     <distribution==version>...
//! ```
//!
//! The venv appears only after `--python`, where it is read. It never appears
//! after `--target`, so it is not written. A test creates a real venv, hashes
//! every file in it around a real install, and asserts the tree is unchanged.
//!
//! # Fingerprints
//!
//! [`Fingerprint`] is a blake3 digest of the skill directory's files, their
//! relative paths and their link targets. It is written to
//! `<session>/skills/<name>/.replen-fingerprint` after a successful install. A
//! start whose digest matches the marker and whose target exists runs no `uv`
//! process at all: an unchanged skill costs a directory walk. A changed
//! fingerprint removes the old target, installs again, and reports
//! [`NoticeKind::Updated`]. `__pycache__` and `.pyc`/`.pyo` files are excluded:
//! importing a skill writes bytecode beside its module, and a fingerprint that
//! included it would reinstall a skill because it had been used.
//!
//! # Trust
//!
//! A skill from `global` is the operator's and is installed. A skill from
//! `workspace` or `project` is code from a checkout: it is refused with
//! [`NoticeKind::Untrusted`] until the trust lifecycle (S5.6) accepts it. This
//! module does not implement that lifecycle and does not guess: its
//! [`Trust::for_layer`] is the two-state rule, and no checkout skill is installed
//! by default. A refusal happens before `uv` runs and before any module is put on
//! `sys.path`, so the checkout's code never executes.
//!
//! # Names and state
//!
//! A bound skill's tools are named by [`crate::replen_skills::python::ToolName`], and a skill
//! whose name collides with the runtime's or a native namespace is refused by
//! [`crate::replen_skills::python::ReservedNamespaces`] before installation. [`Overlays::state`]
//! lists the bound skill names; [`Overlays::snapshot`] writes them and
//! [`Overlays::restore`] reads them back. A restore replaces the bound set
//! rather than merging into it, and names every snapshot skill this start did
//! not install in [`Restore::missing`] - a skill that disappeared is a fact the
//! caller reads, not a silent gap.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use blake3::Hasher;

use crate::replen_skills::catalog::Catalog;
use crate::replen_skills::mcp::{Degradation, Degradations, Refusal};
use crate::replen_skills::python::{ReservedNamespaces, ToolName};
use crate::replen_skills::schema::{Entry, Layer, Skill, SkillName};
use crate::replen_skills::worker::PermissionSet;

/// The directory under the session root that holds the per-skill overlays.
const OVERLAY_DIR: &str = "skills";

/// The marker a completed install leaves in its target.
const FINGERPRINT_FILE: &str = ".replen-fingerprint";

/// The format of the marker's text, and the prefix of the fingerprint itself.
const FINGERPRINT_FORMAT: &str = "replen-skills-overlay 1";

/// The first line of a trusted overlay record.
const RECORD_FORMAT: &str = "replen-skill-overlay-record 1";

/// The first line of a state snapshot.
const SNAPSHOT_FORMAT: &str = "replen-skills-overlay-state 1";

/// The most `uv` output one notice keeps.
const UV_OUTPUT_MAX_CHARS: usize = 4000;

/// Whether a skill's Python may be installed.
///
/// It has exactly two states. A global skill is the operator's and is trusted; a
/// workspace or project skill is a checkout's and is not. The trust lifecycle
/// (S5.6) decides when a checkout skill becomes trusted, and this module does not
/// pre-empt it: until then, [`Trust::for_layer`] refuses every checkout layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// The global layer, owned by the operator.
    Trusted,
    /// A checkout layer, refused until the trust lifecycle accepts it.
    Untrusted {
        /// The layer that declared the skill.
        layer: Layer,
    },
}

impl Trust {
    /// The trust a layer has before any acceptance record is consulted.
    ///
    /// `Global` is the operator's own directory and is trusted. `Project` and
    /// `Workspace` are a clone and are not.
    #[must_use]
    pub const fn for_layer(layer: Layer) -> Self {
        match layer {
            Layer::Global => Self::Trusted,
            Layer::Project | Layer::Workspace => Self::Untrusted { layer },
        }
    }

    /// Whether the skill may be installed.
    #[must_use]
    pub const fn is_trusted(self) -> bool {
        matches!(self, Self::Trusted)
    }
}

/// Why an overlay operation failed outside a skill's own installation.
///
/// A `uv` failure is *not* here: it is a [`Notice`], because one skill that
/// cannot install must not stop the kernel from starting.
#[derive(Debug)]
pub enum OverlayError {
    /// A path could not be read, written or removed.
    Io {
        /// What was being attempted.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// A state snapshot is not in the format this crate writes.
    Snapshot {
        /// The file that was read.
        path: PathBuf,
        /// What is wrong with it.
        detail: String,
    },
    /// The private root the overlays are copied into is not usable.
    ///
    /// It is the destination of a copy, so it must be a path this crate may
    /// create and later remove - never `/`, and never a symlink a caller did
    /// not mean to hand over.
    PinRoot {
        /// The destination that was refused.
        path: PathBuf,
        /// Why it is not a usable pin root.
        detail: String,
    },
}

impl OverlayError {
    fn io(what: &'static str, path: &Path, source: io::Error) -> Self {
        Self::Io {
            what,
            path: path.to_path_buf(),
            source,
        }
    }
}

impl fmt::Display for OverlayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { what, path, source } => {
                write!(f, "cannot {what} {}: {source}", path.display())
            }
            Self::Snapshot { path, detail } => {
                write!(
                    f,
                    "{} is not an overlay state snapshot: {detail}",
                    path.display()
                )
            }
            Self::PinRoot { path, detail } => {
                write!(
                    f,
                    "{} is not a usable overlay pin root: {detail}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for OverlayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Snapshot { .. } | Self::PinRoot { .. } => None,
        }
    }
}

/// A content fingerprint of a skill directory.
///
/// The digest covers every regular file's relative path, length and bytes, and
/// every symlink's relative path and target. Directories are hashed as their
/// path so an empty directory is still a fact. `__pycache__` and `.pyc`/`.pyo`
/// files are skipped; see the module documentation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint(String);

impl Fingerprint {
    /// Fingerprint a skill's directory.
    ///
    /// # Errors
    ///
    /// Returns [`OverlayError::Io`] when a file or directory cannot be read. A
    /// skill whose files cannot be read is not installed, and the caller turns
    /// the error into a notice.
    pub fn of(skill: &Skill) -> Result<Self, OverlayError> {
        Self::of_directory(skill.directory())
    }

    /// Fingerprint any directory.
    ///
    /// The walk does not follow a symlink: it hashes the link's target string
    /// instead, so a skill cannot fingerprint a file outside its directory by
    /// linking to it.
    ///
    /// # Errors
    ///
    /// Returns [`OverlayError::Io`] when a file, directory or link cannot be
    /// read.
    pub fn of_directory(directory: &Path) -> Result<Self, OverlayError> {
        let mut hasher = Hasher::new();
        hasher.update(FINGERPRINT_FORMAT.as_bytes());
        hasher.update(b"\0");
        walk(directory, Path::new(""), &mut hasher)?;
        Ok(Self(hasher.finalize().to_hex().to_string()))
    }

    /// The digest as lowercase hex.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One hash step over a directory, relative to the skill root.
fn walk(root: &Path, relative: &Path, hasher: &mut Hasher) -> Result<(), OverlayError> {
    let directory = root.join(relative);
    let entries = fs::read_dir(&directory)
        .map_err(|source| OverlayError::io("read a skill directory", &directory, source))?;
    let mut entries: Vec<fs::DirEntry> = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| OverlayError::io("read a skill directory", &directory, source))?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        let child = relative.join(&name);
        let file_type = entry
            .file_type()
            .map_err(|source| OverlayError::io("read a skill entry", &entry.path(), source))?;
        if file_type.is_dir() {
            if name == OsStr::new("__pycache__") {
                continue;
            }
            hasher.update(b"d");
            hash_path(hasher, &child);
            walk(root, &child, hasher)?;
        } else if file_type.is_symlink() {
            let target = fs::read_link(entry.path())
                .map_err(|source| OverlayError::io("read a skill link", &entry.path(), source))?;
            hasher.update(b"l");
            hash_path(hasher, &child);
            hash_path(hasher, &target);
        } else if file_type.is_file() {
            if matches!(
                child.extension(),
                Some(extension) if extension == OsStr::new("pyc") || extension == OsStr::new("pyo")
            ) {
                continue;
            }
            let bytes = fs::read(entry.path())
                .map_err(|source| OverlayError::io("read a skill file", &entry.path(), source))?;
            hasher.update(b"f");
            hash_path(hasher, &child);
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
        // A fifo, socket or device is not something a skill ships as source.
    }
    Ok(())
}

/// Hash one relative path, with a separator so `a` + `b` is not `ab`.
fn hash_path(hasher: &mut Hasher, path: &Path) {
    hasher.update(path.as_os_str().as_encoded_bytes());
    hasher.update(b"\0");
}

/// One fact about a start that the caller should report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    skill: SkillName,
    kind: NoticeKind,
    detail: String,
    /// The typed refusal this notice reports, for a start that refused a
    /// declaration. It is `None` for every other kind, so a reader that wants
    /// the subject and the capability asks instead of parsing [`Notice::detail`].
    refusal: Option<Refusal>,
}

impl Notice {
    /// A notice for a server that did not start, against the skill that declared
    /// it.
    ///
    /// The record is [`Degradations`], whose entry already carries the skill, the
    /// server and the launch's reason, so this is a rendering rather than a
    /// second opinion: the sentence a session prints and the line `doctor` prints
    /// carry the same reason string.
    #[must_use]
    pub fn degraded(degradation: &Degradation) -> Self {
        Self {
            skill: degradation.skill_name().clone(),
            kind: NoticeKind::Degraded,
            detail: format!(
                "server `{}` did not start: {}",
                degradation.server(),
                degradation.reason()
            ),
            refusal: None,
        }
    }

    /// A notice for a skill whose `[[mcp]]` declaration the session cannot meet.
    ///
    /// [`Skill::effective_mcp`](crate::replen_skills::Skill::effective_mcp) answers with a
    /// [`Refusal`] naming the `skill.server` and, for a capability refusal, the
    /// capability it needs. This renders that answer and keeps it: the skill is
    /// not installed, the rest of the start continues, and an operator can read
    /// the subject and the capability without parsing the sentence.
    #[must_use]
    pub fn refused(skill: &SkillName, refusal: &Refusal) -> Self {
        let detail = refusal.capability_needed().map_or_else(
            || format!("tool `{}`: {}", refusal.subject(), refusal.reason()),
            |capability| {
                format!(
                    "server `{}` needs `{capability}`: {}",
                    refusal.subject(),
                    refusal.reason()
                )
            },
        );
        Self {
            skill: skill.clone(),
            kind: NoticeKind::Refused,
            detail,
            refusal: Some(refusal.clone()),
        }
    }

    /// The skill the notice is about.
    #[must_use]
    pub const fn skill(&self) -> &SkillName {
        &self.skill
    }

    /// What happened.
    #[must_use]
    pub const fn kind(&self) -> NoticeKind {
        self.kind
    }

    /// The sentence that names the path, the layer or the `uv` output.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// The typed refusal behind a [`NoticeKind::Refused`] notice.
    ///
    /// `None` for every other kind: a degradation is not a refusal, and a
    /// caller that needs the subject or the capability of a refusal gets the
    /// [`Refusal`] rather than a second reading of [`Notice::detail`].
    #[must_use]
    pub const fn refusal(&self) -> Option<&Refusal> {
        self.refusal.as_ref()
    }
}

impl fmt::Display for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            NoticeKind::Installed => {
                write!(f, "skill `{}`: installed into {}", self.skill, self.detail)
            }
            NoticeKind::Updated => write!(
                f,
                "skill `{}`: changed since the last start and installed again into {}",
                self.skill, self.detail
            ),
            NoticeKind::Untrusted | NoticeKind::Collision => {
                write!(f, "skill `{}`: {}", self.skill, self.detail)
            }
            NoticeKind::InstallFailed | NoticeKind::Refused => {
                write!(
                    f,
                    "skill `{}` was not installed: {}",
                    self.skill, self.detail
                )
            }
            NoticeKind::Degraded => {
                write!(f, "skill `{}` is degraded: {}", self.skill, self.detail)
            }
        }
    }
}

/// What a start did with one skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// The skill was installed for the first time.
    Installed,
    /// The skill's files changed and it was installed again.
    Updated,
    /// A checkout skill was refused until the trust lifecycle accepts it.
    Untrusted,
    /// The skill's name is a runtime or native namespace.
    Collision,
    /// `uv` failed, or the overlay could not be prepared.
    InstallFailed,
    /// A server the skill declared did not start, so its tools are missing.
    ///
    /// It is not [`NoticeKind::InstallFailed`]: the skill installed and its
    /// Python tools are bound, and what is missing is one declared server. The
    /// two are different facts and the operator's next step is different -
    /// reinstall the skill, or install the program the server names.
    Degraded,
    /// The skill asked for a capability the session does not hold, so it was not
    /// installed.
    ///
    /// This is the load-time refusal `SPEC.md` 5, layer 3, names ("skill is not
    /// installed, typed notice"): the declaration is read against the session's
    /// [`PermissionSet`] before anything is installed, and a `[[mcp]]` server the
    /// session cannot run takes the whole skill with it. It is not
    /// [`NoticeKind::Degraded`] - nothing was attempted and failed - and it is
    /// not [`NoticeKind::InstallFailed`] - `uv` did not fail.
    Refused,
}

impl NoticeKind {
    /// The stable lowercase name, for a log line or a test.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Updated => "updated",
            Self::Untrusted => "untrusted",
            Self::Collision => "collision",
            Self::InstallFailed => "install failed",
            Self::Degraded => "degraded",
            Self::Refused => "refused",
        }
    }
}

impl fmt::Display for NoticeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One callable a bound skill declares.
///
/// It is a declaration, not a second dispatcher: the name is what the proxy
/// (R2.11) resolves, and the entry is the module and attribute the proxy imports
/// from the skill directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundTool {
    name: ToolName,
    entry: Entry,
}

impl BoundTool {
    /// The `skillname.tool` name.
    #[must_use]
    pub const fn name(&self) -> &ToolName {
        &self.name
    }

    /// The `module:attribute` the manifest declared.
    #[must_use]
    pub const fn entry(&self) -> &Entry {
        &self.entry
    }
}

/// One skill that was installed and bound at this start.
#[derive(Debug, Clone)]
pub struct BoundSkill {
    name: SkillName,
    fingerprint: Fingerprint,
    directory: PathBuf,
    overlay: PathBuf,
    tools: Vec<BoundTool>,
}

impl BoundSkill {
    /// The skill's name.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The fingerprint that decided this install was current.
    #[must_use]
    pub const fn fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }

    /// The skill directory, which is the import root for its module.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The per-skill install target, `<session>/skills/<name>`.
    #[must_use]
    pub fn overlay(&self) -> &Path {
        &self.overlay
    }

    /// The tools the skill declares.
    #[must_use]
    pub fn tools(&self) -> &[BoundTool] {
        &self.tools
    }

    /// The two `sys.path` entries this skill needs, in order.
    #[must_use]
    pub fn sys_path(&self) -> [PathBuf; 2] {
        [self.directory.clone(), self.overlay.clone()]
    }
}

/// The names of the skills bound right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    names: Vec<SkillName>,
}

impl State {
    /// The bound names, sorted.
    #[must_use]
    pub fn names(&self) -> &[SkillName] {
        &self.names
    }

    /// Whether no skill is bound.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// How many skills are bound.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.names.len()
    }
}

/// What a restore did with a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restore {
    restored: Vec<SkillName>,
    missing: Vec<SkillName>,
}

impl Restore {
    /// The snapshot's skills that this start installed, in snapshot order.
    #[must_use]
    pub fn restored(&self) -> &[SkillName] {
        &self.restored
    }

    /// The snapshot's skills that this start did not install, in snapshot order.
    ///
    /// A name here disappeared: its directory is gone, its install failed, its
    /// layer is untrusted, or its namespace collided. The caller names it; the
    /// restore does not silently leave it out.
    #[must_use]
    pub fn missing(&self) -> &[SkillName] {
        &self.missing
    }
}

/// Everything a start needs that is not the catalog.
///
/// `session` is the kernel session's directory; the overlays live under
/// `<session>/skills`. `python` is the interpreter `uv` reads (normally the
/// session venv's `bin/python`) and is never an install target.
#[derive(Debug, Clone)]
pub struct OverlaySpec {
    session: PathBuf,
    python: PathBuf,
    uv: PathBuf,
    find_links: Option<PathBuf>,
    ledger: Option<PathBuf>,
    caller: Option<PermissionSet>,
}

impl OverlaySpec {
    /// A spec that runs `uv` from `PATH` and installs into `session/skills`.
    #[must_use]
    pub fn new(session: impl Into<PathBuf>, python: impl Into<PathBuf>) -> Self {
        Self {
            session: session.into(),
            python: python.into(),
            uv: PathBuf::from("uv"),
            find_links: None,
            ledger: None,
            caller: None,
        }
    }

    /// Use another `uv` program.
    ///
    /// A field rather than a constant so a test can point at a stub, the same
    /// way `replen-kernel`'s venv builder does.
    #[must_use]
    pub fn with_uv(mut self, uv: impl Into<PathBuf>) -> Self {
        self.uv = uv.into();
        self
    }

    /// Install from a local wheelhouse with no index and no network.
    ///
    /// A test uses this to stay hermetic, and a workspace with vendored wheels
    /// uses it for the same reason. The requirements are still pinned by the
    /// manifest; this only decides where `uv` looks.
    #[must_use]
    pub fn with_find_links(mut self, directory: impl Into<PathBuf>) -> Self {
        self.find_links = Some(directory.into());
        self
    }

    /// Keep the trusted overlay records in `directory`.
    ///
    /// The install target is inside the workspace a cell holds read-write, so a
    /// digest written into it can be rewritten by the cell it is meant to
    /// detect. `directory` must be outside the workspace: it holds one record
    /// per session and skill, naming the skill fingerprint and the digest of
    /// the installed overlay. A missing or malformed record means the overlay
    /// is rebuilt.
    ///
    /// Without a ledger the start falls back to the marker inside the target.
    /// That is enough for a library caller with no cell, and not enough for a
    /// kernel; the CLI and the daemon always set one.
    #[must_use]
    pub fn with_ledger(mut self, directory: impl Into<PathBuf>) -> Self {
        self.ledger = Some(directory.into());
        self
    }

    /// The trusted-record directory, when the caller set one.
    #[must_use]
    pub fn ledger(&self) -> Option<&Path> {
        self.ledger.as_deref()
    }

    /// Name the permissions the session holds, so every `[[mcp]]` declaration
    /// is read against them before the skill is installed.
    ///
    /// A `stdio` server needs `subprocess` and an `http` server needs `network`
    /// ([`Skill::effective_mcp`](crate::replen_skills::Skill::effective_mcp)); a declaration
    /// that asks for one the session does not hold is a [`NoticeKind::Refused`]
    /// notice and the skill is not installed, while the rest of the start
    /// continues. `None`, the default, is "this caller did not name a
    /// profile": the MCP half is installed as declared, which is the behaviour a
    /// library caller with no session had before this check existed. A host that
    /// knows the session's set - the daemon's launcher, which resolves the
    /// workspace policy - passes it here.
    ///
    /// The set is the same [`PermissionSet`] a worker host meets a skill's
    /// `[permissions]` with, so the MCP half and the Python half ask one
    /// question of one value.
    #[must_use]
    pub fn with_caller(mut self, caller: PermissionSet) -> Self {
        self.caller = Some(caller);
        self
    }

    /// The session's permissions, when the caller named them.
    #[must_use]
    pub const fn caller(&self) -> Option<&PermissionSet> {
        self.caller.as_ref()
    }

    /// The session root.
    #[must_use]
    pub fn session(&self) -> &Path {
        &self.session
    }

    /// The interpreter `uv` reads, never writes.
    #[must_use]
    pub fn python(&self) -> &Path {
        &self.python
    }

    /// The overlay root for this session.
    #[must_use]
    pub fn overlay_root(&self) -> PathBuf {
        self.session.join(OVERLAY_DIR)
    }
}

/// Every skill bound in one kernel session, and what the start did.
///
/// [`Overlays::start`] is the only constructor, and it is the only function that
/// installs. There is deliberately no `install` method on the value: a skill
/// added mid-session is picked up by the next start, not by a running kernel.
#[derive(Debug)]
pub struct Overlays {
    root: PathBuf,
    available: BTreeMap<SkillName, BoundSkill>,
    bound: BTreeSet<SkillName>,
    notices: Vec<Notice>,
}

impl Overlays {
    /// Install every trusted, non-colliding skill in `catalog`, once.
    ///
    /// The function returns when the catalog has been walked, whatever happened
    /// to individual skills: a `uv` failure is a [`NoticeKind::InstallFailed`]
    /// notice, not an error, and a `[[mcp]]` declaration the session cannot meet
    /// is a [`NoticeKind::Refused`] notice with the skill left uninstalled. The
    /// only error is the overlay root itself, which cannot be created.
    ///
    /// # Errors
    ///
    /// Returns [`OverlayError::Io`] when `<session>/skills` cannot be created.
    pub fn start(
        spec: &OverlaySpec,
        catalog: &Catalog,
        namespaces: &ReservedNamespaces,
    ) -> Result<Self, OverlayError> {
        let root = spec.overlay_root();
        // The session directory is inside the workspace a cell holds. A cell
        // from an earlier run can leave a link at `skills`; creating through it
        // would write the overlay wherever the link points, so a link is a
        // refusal and the caller starts without skills.
        if fs::symlink_metadata(&root).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(OverlayError::PinRoot {
                path: root,
                detail: "the session overlay root is a symlink".to_owned(),
            });
        }
        fs::create_dir_all(&root)
            .map_err(|source| OverlayError::io("create the overlay root", &root, source))?;
        let mut overlays = Self {
            root,
            available: BTreeMap::new(),
            bound: BTreeSet::new(),
            notices: Vec::new(),
        };
        for skill in catalog.list() {
            overlays.bind_at_start(spec, skill, namespaces);
        }
        Ok(overlays)
    }

    /// The overlay root, `<session>/skills`.
    #[must_use]
    pub fn overlay_root(&self) -> &Path {
        &self.root
    }

    /// The skills bound right now.
    #[must_use]
    pub fn bound(&self) -> Vec<&BoundSkill> {
        self.bound
            .iter()
            .filter_map(|name| self.available.get(name))
            .collect()
    }

    /// The bound tools, in skill-name then tool-name order.
    #[must_use]
    pub fn tools(&self) -> Vec<&BoundTool> {
        self.bound()
            .into_iter()
            .flat_map(BoundSkill::tools)
            .collect()
    }

    /// The `sys.path` entries for every bound skill.
    ///
    /// The skill directory comes before its overlay for each skill: the
    /// manifest's module is vendored beside `SKILL.toml`, and the overlay holds
    /// only the requirements `uv` installed.
    #[must_use]
    pub fn sys_path(&self) -> Vec<PathBuf> {
        self.bound()
            .into_iter()
            .flat_map(BoundSkill::sys_path)
            .collect()
    }

    /// The names of the bound skills, sorted.
    #[must_use]
    pub fn state(&self) -> State {
        State {
            names: self.bound.iter().cloned().collect(),
        }
    }

    /// What this start did, in catalog order.
    #[must_use]
    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    /// Draw one notice per server that did not start.
    ///
    /// Nothing in this crate launches an MCP server - `replen-mcp`'s
    /// `Plan::transport` does, and naming the skill a server belonged to is the
    /// session host's - so this is the seam that host calls with the
    /// [`Degradations`] its launch produced. Each entry becomes one
    /// [`NoticeKind::Degraded`] notice naming the server and the reason, so a
    /// skill that lost one server keeps the rest of its tools and says which one
    /// is gone.
    pub fn degraded(&mut self, degradations: &Degradations) {
        for entry in degradations.entries() {
            self.notices.push(Notice::degraded(entry));
        }
    }

    /// Write the bound skill names to `path`.
    ///
    /// The snapshot is text, one name per line under a version line, so it is
    /// readable without this crate and a restore can name a skill whose
    /// declaration is gone.
    ///
    /// # Errors
    ///
    /// Returns [`OverlayError::Io`] when the file cannot be written.
    pub fn snapshot(&self, path: &Path) -> Result<(), OverlayError> {
        let mut text = String::from(SNAPSHOT_FORMAT);
        text.push('\n');
        for name in &self.bound {
            text.push_str(name.as_str());
            text.push('\n');
        }
        fs::write(path, text)
            .map_err(|source| OverlayError::io("write an overlay state snapshot", path, source))
    }

    /// Replace the bound set with the snapshot's skills that this start installed.
    ///
    /// A name the snapshot carries and this start did not install is reported in
    /// [`Restore::missing`]; it is not silently dropped. A skill bound now but
    /// absent from the snapshot is unbound, because a restore replaces the
    /// namespace rather than merging into it.
    ///
    /// # Errors
    ///
    /// Returns [`OverlayError::Io`] when the file cannot be read, and
    /// [`OverlayError::Snapshot`] when it is not a snapshot this crate wrote.
    pub fn restore(&mut self, path: &Path) -> Result<Restore, OverlayError> {
        let text = fs::read_to_string(path)
            .map_err(|source| OverlayError::io("read an overlay state snapshot", path, source))?;
        let names = parse_snapshot(path, &text)?;
        let mut restored = Vec::new();
        let mut missing = Vec::new();
        let mut bound = BTreeSet::new();
        for name in names {
            if self.available.contains_key(&name) {
                bound.insert(name.clone());
                restored.push(name);
            } else {
                missing.push(name);
            }
        }
        self.bound = bound;
        Ok(Restore { restored, missing })
    }

    /// Copy every bound skill into a private root and answer the paths to use.
    ///
    /// The install target is `<session>/skills/<name>`, which is inside the
    /// workspace a cell holds read-write. Putting that path on `sys.path` would
    /// let a cell write a module into a trusted skill's overlay after the
    /// install and have the interpreter import it. `pin` copies the skill
    /// directory and its installed overlay into `root`, which the caller keeps
    /// outside the workspace and grants the kernel read-only; only the copy is
    /// ever on `sys.path`.
    ///
    /// `root` is created by this call and removed when [`PinnedOverlays`] drops.
    /// A caller that wants to inspect the copy after the run must copy what it
    /// needs before dropping the value.
    ///
    /// # Errors
    ///
    /// Returns [`OverlayError::PinRoot`] when `root` is `/`, empty or a symlink,
    /// and [`OverlayError::Io`] when a file cannot be copied.
    pub fn pin(&self, root: &Path) -> Result<PinnedOverlays, OverlayError> {
        if root.as_os_str().is_empty() || root == Path::new("/") {
            return Err(OverlayError::PinRoot {
                path: root.to_path_buf(),
                detail: "it must name a directory this crate may create and later remove"
                    .to_owned(),
            });
        }
        if fs::symlink_metadata(root).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(OverlayError::PinRoot {
                path: root.to_path_buf(),
                detail: "it is a symlink; a link written by a cell is not a destination".to_owned(),
            });
        }
        fs::create_dir_all(root)
            .map_err(|source| OverlayError::io("create the overlay pin root", root, source))?;
        let root = root
            .canonicalize()
            .map_err(|source| OverlayError::io("resolve the overlay pin root", root, source))?;

        let mut skills = Vec::new();
        for skill in self.bound() {
            let base = root.join(skill.name().as_str());
            let directory = base.join("skill");
            let overlay = base.join("overlay");
            let copied = copy_tree(skill.directory(), &directory)
                .and_then(|()| copy_tree(skill.overlay(), &overlay));
            if let Err(error) = copied {
                let _ = fs::remove_dir_all(&root);
                return Err(error);
            }
            skills.push(BoundSkill {
                name: skill.name().clone(),
                fingerprint: skill.fingerprint().clone(),
                directory,
                overlay,
                tools: skill.tools().to_vec(),
            });
        }
        Ok(PinnedOverlays { root, skills })
    }

    /// Bind every tool the skill declares, or record the first refusal.
    ///
    /// A refusal is a notice and no bindings: a skill whose tools cannot be
    /// named is not half-installed.
    fn bind_tools(&mut self, skill: &Skill) -> Option<Vec<BoundTool>> {
        let mut tools = Vec::with_capacity(skill.tools().len());
        for (name, tool) in skill.tools() {
            match ToolName::new(skill.name(), name) {
                Ok(name) => tools.push(BoundTool {
                    name,
                    entry: tool.entry().clone(),
                }),
                Err(error) => {
                    self.notices.push(Notice {
                        skill: skill.name().clone(),
                        kind: NoticeKind::InstallFailed,
                        detail: error.to_string(),
                        refusal: None,
                    });
                    return None;
                }
            }
        }
        Some(tools)
    }

    /// Trust, namespace and fingerprint: what an installable skill must pass.
    ///
    /// One helper because [`Overlays::bind_at_start`] is about the order, and
    /// these are the three checks that can stop it before `uv`. A refusal is
    /// recorded here and answers `None`, so the caller does not repeat the same
    /// `return` for each.
    fn admit(&mut self, skill: &Skill, namespaces: &ReservedNamespaces) -> Option<Fingerprint> {
        let trust = Trust::for_layer(skill.layer());
        if !trust.is_trusted() {
            let layer = match trust {
                Trust::Untrusted { layer } => layer,
                Trust::Trusted => skill.layer(),
            };
            self.notices.push(Notice {
                skill: skill.name().clone(),
                kind: NoticeKind::Untrusted,
                detail: format!(
                    "the {layer} layer is a checkout and its Python is refused until the trust \
                     lifecycle accepts it (S5.6)"
                ),
                refusal: None,
            });
            return None;
        }

        if let Err(error) = namespaces.refuse(skill.name()) {
            self.notices.push(Notice {
                skill: skill.name().clone(),
                kind: NoticeKind::Collision,
                detail: error.to_string(),
                refusal: None,
            });
            return None;
        }

        match Fingerprint::of(skill) {
            Ok(fingerprint) => Some(fingerprint),
            Err(error) => {
                self.notices.push(Notice {
                    skill: skill.name().clone(),
                    kind: NoticeKind::InstallFailed,
                    detail: format!("cannot fingerprint the skill: {error}"),
                    refusal: None,
                });
                None
            }
        }
    }

    /// One skill, at start, in this order: refusal, trust, namespace, install,
    /// bind.
    ///
    /// The refusal is first because a declaration the session cannot meet is a
    /// skill that is not installed at all: checking it before the fingerprint,
    /// before `uv` and before any module is copied is what makes "the skill is
    /// not installed" true rather than "the skill installed and then was hidden".
    /// It also runs before [`Skill::python`]'s absence returns, so a skill that
    /// ships only a `[[mcp]]` declaration is refused and named instead of
    /// silently skipped.
    fn bind_at_start(
        &mut self,
        spec: &OverlaySpec,
        skill: &Skill,
        namespaces: &ReservedNamespaces,
    ) {
        if let Some(caller) = spec.caller()
            && let Err(refusal) =
                skill.effective_mcp(caller, &[], &crate::replen_skills::mcp::NoOpinion)
        {
            self.notices.push(Notice::refused(skill.name(), &refusal));
            return;
        }

        let ships_python = skill.python().is_some() || !skill.tools().is_empty();
        if !ships_python {
            return;
        }

        let Some(fingerprint) = self.admit(skill, namespaces) else {
            return;
        };

        let target = self.root.join(skill.name().as_str());
        let record = record_path(spec, skill.name());
        let unchanged = match unchanged_overlay(&target, &fingerprint, record.as_deref()) {
            Ok(unchanged) => unchanged,
            Err(error) => {
                self.notices.push(Notice {
                    skill: skill.name().clone(),
                    kind: NoticeKind::InstallFailed,
                    detail: format!("cannot check the installed overlay: {error}"),
                    refusal: None,
                });
                return;
            }
        };
        let state = if unchanged {
            InstallState::Unchanged
        } else {
            InstallState::Changed
        };
        let outcome = install(spec, skill, &target, &fingerprint, state, record.as_deref());
        match outcome {
            InstallOutcome::Unchanged => {}
            InstallOutcome::Installed => self.notices.push(Notice {
                skill: skill.name().clone(),
                kind: NoticeKind::Installed,
                detail: target.display().to_string(),
                refusal: None,
            }),
            InstallOutcome::Updated => self.notices.push(Notice {
                skill: skill.name().clone(),
                kind: NoticeKind::Updated,
                detail: target.display().to_string(),
                refusal: None,
            }),
            InstallOutcome::Failed(detail) => {
                self.notices.push(Notice {
                    skill: skill.name().clone(),
                    kind: NoticeKind::InstallFailed,
                    detail,
                    refusal: None,
                });
                return;
            }
        }

        let Some(tools) = self.bind_tools(skill) else {
            return;
        };

        self.available.insert(
            skill.name().clone(),
            BoundSkill {
                name: skill.name().clone(),
                fingerprint,
                directory: skill.directory().to_path_buf(),
                overlay: target,
                tools,
            },
        );
        self.bound.insert(skill.name().clone());
    }
}

/// Overlays copied out of the workspace into a private root.
///
/// A cell holds the workspace read-write, so the install target and the skill
/// directory are paths a cell can write. A pinned overlay is the pair of copies
/// the kernel actually receives: one directory per skill holding `skill/` (the
/// manifest and its module) and `overlay/` (the installed requirements). The
/// caller grants [`PinnedOverlays::root`] read-only to the kernel, so a cell
/// cannot replace a module after the copy and have the interpreter import it.
#[derive(Debug)]
pub struct PinnedOverlays {
    root: PathBuf,
    skills: Vec<BoundSkill>,
}

impl PinnedOverlays {
    /// The private root, the path a kernel grants read-only.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The bound skills, with their private paths.
    #[must_use]
    pub fn skills(&self) -> &[BoundSkill] {
        &self.skills
    }

    /// The names of the bound skills, sorted.
    #[must_use]
    pub fn state(&self) -> State {
        State {
            names: self.skills.iter().map(|skill| skill.name.clone()).collect(),
        }
    }

    /// The `sys.path` entries for every pinned skill.
    #[must_use]
    pub fn sys_path(&self) -> Vec<PathBuf> {
        self.skills.iter().flat_map(BoundSkill::sys_path).collect()
    }

    /// The skill names, for a snapshot or a log line.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.skills
            .iter()
            .map(|skill| skill.name().to_string())
            .collect()
    }

    /// The skill set as the kernel runtime reads it.
    ///
    /// The runtime gets one JSON array of `{name, paths}` entries and validates
    /// every path before it puts it on `sys.path`. A hand-written encoder rather
    /// than a second dependency: the value is three slugs and two file paths,
    /// and a JSON serializer in this crate would be a dependency for one string.
    #[must_use]
    pub fn skills_json(&self) -> String {
        let mut text = String::from("[");
        for (index, skill) in self.skills.iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str("{\"name\":\"");
            text.push_str(&json_escape(skill.name().as_str()));
            text.push_str("\",\"paths\":[\"");
            text.push_str(&json_escape(&skill.directory().to_string_lossy()));
            text.push_str("\",\"");
            text.push_str(&json_escape(&skill.overlay().to_string_lossy()));
            text.push_str("\"]}");
        }
        text.push(']');
        text
    }
}

impl Drop for PinnedOverlays {
    fn drop(&mut self) {
        match fs::remove_dir_all(&self.root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if std::thread::panicking() => {
                eprintln!(
                    "replen-skills: left the pinned overlay at {} behind: {error}",
                    self.root.display()
                );
            }
            Err(error) => panic!(
                "cannot remove the pinned overlay at {}: {error}",
                self.root.display()
            ),
        }
    }
}

/// A unique private root under the operator's state directory.
///
/// The kernel grants this directory read-only, so it must be outside the
/// workspace. `$XDG_STATE_HOME/replen/overlays` (or
/// `$HOME/.local/state/replen/overlays`) is outside a workspace by construction,
/// which the process temporary directory is not: a test that puts `TMPDIR`
/// inside its fixture would make every pin root cell-writable.
///
/// A caller that needs a stable name (`REPLEN_OVERLAY_ROOT` in tests) passes its
/// own root to [`Overlays::pin`] instead.
///
/// # Errors
///
/// Returns [`OverlayError::Io`] when the base directory cannot be created, and
/// [`OverlayError::PinRoot`] when neither state-home variable is set or no free
/// name is found.
pub fn default_pin_root() -> Result<PathBuf, OverlayError> {
    let base = state_home()
        .map(|home| home.join("replen").join("overlays"))
        .ok_or_else(|| OverlayError::PinRoot {
            path: PathBuf::new(),
            detail: "neither XDG_STATE_HOME nor HOME names a state directory".to_owned(),
        })?;
    fs::create_dir_all(&base)
        .map_err(|source| OverlayError::io("create the overlay base", &base, source))?;
    allocate_pin_root(&base)
}

/// Allocate one private root under `base` atomically.
///
/// `create_dir` refuses an existing path, so two threads that read the same
/// clock value still get different roots instead of sharing one that the other
/// removes on drop.
fn allocate_pin_root(base: &Path) -> Result<PathBuf, OverlayError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    for attempt in 0..100 {
        let candidate = base.join(format!("{}-{nanos}-{attempt}", std::process::id()));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(source) => {
                return Err(OverlayError::io(
                    "create the overlay pin root",
                    &candidate,
                    source,
                ));
            }
        }
    }
    Err(OverlayError::PinRoot {
        path: base.to_path_buf(),
        detail: "no free name was found under it".to_owned(),
    })
}

/// The operator's state home, from the two variables the layout uses.
fn state_home() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            return Some(path);
        }
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
}

/// A start and its private pin, kept together so the paths outlive the kernel.
///
/// The install still happens at `<session>/skills/<name>`; the pin is the copy
/// the kernel is given. A caller that printed [`PreparedOverlays::notices`] and
/// read [`PreparedOverlays::sys_path`] has everything the kernel needs.
#[derive(Debug)]
pub struct PreparedOverlays {
    overlays: Overlays,
    pinned: PinnedOverlays,
}

impl PreparedOverlays {
    /// Install the catalog into the session and copy the result into `pin_root`.
    ///
    /// # Errors
    ///
    /// As [`Overlays::start`] and [`Overlays::pin`].
    pub fn start(
        spec: &OverlaySpec,
        catalog: &Catalog,
        namespaces: &ReservedNamespaces,
        pin_root: &Path,
    ) -> Result<Self, OverlayError> {
        let overlays = Overlays::start(spec, catalog, namespaces)?;
        let pinned = overlays.pin(pin_root)?;
        Ok(Self { overlays, pinned })
    }

    /// What the start did, in catalog order.
    #[must_use]
    pub fn notices(&self) -> &[Notice] {
        self.overlays.notices()
    }

    /// The pinned skill names.
    #[must_use]
    pub fn state(&self) -> State {
        self.pinned.state()
    }

    /// The `sys.path` entries: skill directory then overlay, per skill.
    #[must_use]
    pub fn sys_path(&self) -> Vec<PathBuf> {
        self.pinned.sys_path()
    }

    /// The private root a kernel grants read-only.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.pinned.root()
    }

    /// The JSON the runtime reads from `REPLEN_SKILLS`.
    #[must_use]
    pub fn skills_json(&self) -> String {
        self.pinned.skills_json()
    }

    /// Whether no skill is bound.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pinned.skills().is_empty()
    }
}

/// Escape one string for the small JSON value [`PinnedOverlays::skills_json`]
/// writes.
fn json_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character < ' ' => {
                let _ = write!(escaped, "\\u{:04x}", u32::from(character));
            }
            character => escaped.push(character),
        }
    }
    escaped
}

/// Copy a directory tree without following a symlink.
///
/// The skill directory is trusted code from a manifest that refuses a module
/// symlink outside it, but the copy is still a copy: links are not reproduced,
/// because a link in the private root would be a link a cell could point at a
/// file the kernel can read. Bytecode is skipped; the runtime is started with
/// `PYTHONDONTWRITEBYTECODE` so it would not be there, and a cached `.pyc` from
/// another interpreter is not something to copy.
fn copy_tree(source: &Path, destination: &Path) -> Result<(), OverlayError> {
    fs::create_dir_all(destination).map_err(|source| {
        OverlayError::io("create a pinned overlay directory", destination, source)
    })?;
    let entries = fs::read_dir(source)
        .map_err(|error| OverlayError::io("read a skill directory", source, error))?;
    let mut entries: Vec<fs::DirEntry> = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| OverlayError::io("read a skill directory", source, error))?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        let destination = destination.join(&name);
        let file_type = entry
            .file_type()
            .map_err(|source| OverlayError::io("read a skill entry", &entry.path(), source))?;
        if file_type.is_dir() {
            if name == OsStr::new("__pycache__") {
                continue;
            }
            copy_tree(&entry.path(), &destination)?;
        } else if file_type.is_file() {
            if matches!(
                entry.path().extension(),
                Some(extension) if extension == OsStr::new("pyc") || extension == OsStr::new("pyo")
            ) {
                continue;
            }
            fs::copy(entry.path(), &destination)
                .map_err(|error| OverlayError::io("copy a skill file", &destination, error))?;
        }
        // A symlink, fifo or socket is not copied. The manifest already refuses
        // a module outside the directory; the rest is not something the runtime
        // reads from `sys.path`.
    }
    Ok(())
}

/// What one install attempt did.
enum InstallOutcome {
    Installed,
    Updated,
    Unchanged,
    Failed(String),
}

/// Install one skill into `target`, or report why it is already current.
#[derive(Clone, Copy)]
enum InstallState {
    Changed,
    Unchanged,
}

fn install(
    spec: &OverlaySpec,
    skill: &Skill,
    target: &Path,
    fingerprint: &Fingerprint,
    state: InstallState,
    record: Option<&Path>,
) -> InstallOutcome {
    let marker = target.join(FINGERPRINT_FILE);
    let expected = marker_text(fingerprint);
    if matches!(state, InstallState::Unchanged) {
        return InstallOutcome::Unchanged;
    }

    let had_marker = marker.is_file();
    if let Err(error) = clear(target) {
        return InstallOutcome::Failed(format!("cannot clear {}: {error}", target.display()));
    }
    if let Err(error) = fs::create_dir_all(target) {
        return InstallOutcome::Failed(format!("cannot create {}: {error}", target.display()));
    }

    let requirements: &[String] = match skill.python() {
        Some(python) => python.requirements(),
        None => &[],
    };
    if !requirements.is_empty() {
        if let Err(detail) = run_uv(spec, target, requirements) {
            // A failed install leaves no half-target for the next start to
            // mistake for a current one. The old target is gone either way; no
            // bound skill points into it.
            let _ = clear(target);
            return InstallOutcome::Failed(detail);
        }
        // A zero `uv` exit is not proof the pins landed. The kernel venv is
        // checked against its lock the same way, and a marker written over an
        // empty target would make every later start trust it.
        if let Err(detail) = verify_requirements(target, requirements) {
            let _ = clear(target);
            return InstallOutcome::Failed(format!("uv reported success but {detail}"));
        }
    }

    if let Err(error) = fs::write(&marker, &expected) {
        let _ = clear(target);
        return InstallOutcome::Failed(format!("cannot write {}: {error}", marker.display()));
    }
    if let Some(record) = record {
        let overlay = match overlay_fingerprint(target) {
            Ok(overlay) => overlay,
            Err(error) => {
                let _ = clear(target);
                return InstallOutcome::Failed(format!(
                    "cannot fingerprint the installed overlay: {error}"
                ));
            }
        };
        if let Some(parent) = record.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            let _ = clear(target);
            return InstallOutcome::Failed(format!(
                "cannot create the overlay record directory {}: {error}",
                parent.display()
            ));
        }
        if let Err(error) = fs::write(record, record_text(fingerprint, &overlay)) {
            let _ = clear(target);
            return InstallOutcome::Failed(format!(
                "cannot write the overlay record {}: {error}",
                record.display()
            ));
        }
    }

    if had_marker {
        InstallOutcome::Updated
    } else {
        InstallOutcome::Installed
    }
}

/// The marker's full text.
fn marker_text(fingerprint: &Fingerprint) -> String {
    format!("{FINGERPRINT_FORMAT}\n{fingerprint}\n")
}

/// The trusted record's text: the format line, the skill fingerprint, the
/// installed overlay's digest.
fn record_text(skill: &Fingerprint, overlay: &Fingerprint) -> String {
    format!("{RECORD_FORMAT}\n{skill}\n{overlay}\n")
}

/// A digest of every file in an installed overlay except its marker.
///
/// The overlay is cell-writable, so its digest is the fact that decides whether
/// a start may reuse it. Unlike the skill-directory fingerprint, this walk does
/// not skip bytecode: a `.pyc` a cell planted is as much a change as a `.py`,
/// and the point of the digest is to notice anything the install did not write.
fn overlay_fingerprint(directory: &Path) -> Result<Fingerprint, OverlayError> {
    let mut hasher = Hasher::new();
    hasher.update(b"replen-skill-overlay-installed 1\0");
    overlay_walk(directory, Path::new(""), &mut hasher)?;
    Ok(Fingerprint(hasher.finalize().to_hex().to_string()))
}

/// One hash step over an installed overlay.
fn overlay_walk(root: &Path, relative: &Path, hasher: &mut Hasher) -> Result<(), OverlayError> {
    let directory = root.join(relative);
    let entries = fs::read_dir(&directory)
        .map_err(|error| OverlayError::io("read an installed overlay", &directory, error))?;
    let mut entries: Vec<fs::DirEntry> = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| OverlayError::io("read an installed overlay", &directory, error))?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        if relative.as_os_str().is_empty() && name == OsStr::new(FINGERPRINT_FILE) {
            continue;
        }
        let child = relative.join(&name);
        let file_type = entry
            .file_type()
            .map_err(|error| OverlayError::io("read an installed overlay", &entry.path(), error))?;
        if file_type.is_dir() {
            hasher.update(b"d");
            hash_path(hasher, &child);
            overlay_walk(root, &child, hasher)?;
        } else if file_type.is_symlink() {
            let target = fs::read_link(entry.path()).map_err(|error| {
                OverlayError::io("read a pinned overlay link", &entry.path(), error)
            })?;
            hasher.update(b"l");
            hash_path(hasher, &child);
            hash_path(hasher, &target);
        } else if file_type.is_file() {
            let bytes = fs::read(entry.path()).map_err(|error| {
                OverlayError::io("read an installed overlay file", &entry.path(), error)
            })?;
            hasher.update(b"f");
            hash_path(hasher, &child);
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
    }
    Ok(())
}

/// Where one session's record for `name` lives.
///
/// The key is a digest of the session directory and the skill name, so two
/// sessions with one skill name do not compare their overlays to each other's
/// record. The session path is the install root; it is stable across starts.
fn record_path(spec: &OverlaySpec, name: &SkillName) -> Option<PathBuf> {
    let ledger = spec.ledger.as_ref()?;
    let mut hasher = Hasher::new();
    hasher.update(RECORD_FORMAT.as_bytes());
    hasher.update(b"\0");
    hasher.update(spec.session.as_os_str().as_encoded_bytes());
    hasher.update(b"\0");
    hasher.update(name.as_str().as_bytes());
    Some(ledger.join(format!("{}.record", hasher.finalize().to_hex())))
}

/// Read one trusted record, treating a missing or malformed file as absent.
fn read_record(path: &Path) -> Result<Option<(String, String)>, OverlayError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(OverlayError::io(
                "read the trusted overlay record",
                path,
                error,
            ));
        }
    };
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some(RECORD_FORMAT) {
        return Ok(None);
    }
    let skill = lines.next().map_or("", str::trim);
    let overlay = lines.next().map_or("", str::trim);
    if skill.is_empty() || overlay.is_empty() {
        return Ok(None);
    }
    Ok(Some((skill.to_owned(), overlay.to_owned())))
}

/// Whether the target's trusted record still describes the skill and its files.
///
/// Without a ledger the target's own marker is the only evidence available, and
/// a cell could forge it; the CLI and daemon always pass a ledger outside the
/// workspace.
fn unchanged_overlay(
    target: &Path,
    skill: &Fingerprint,
    record: Option<&Path>,
) -> Result<bool, OverlayError> {
    // `symlink_metadata` rather than `is_dir`: a symlink at the target path is
    // not the overlay this start made.
    if !fs::symlink_metadata(target).is_ok_and(|metadata| metadata.is_dir()) {
        return Ok(false);
    }
    let Some(record) = record else {
        let marker = target.join(FINGERPRINT_FILE);
        return Ok(fs::read_to_string(&marker).is_ok_and(|text| text == marker_text(skill)));
    };
    let Some((recorded_skill, recorded_overlay)) = read_record(record)? else {
        return Ok(false);
    };
    if recorded_skill != skill.as_str() {
        return Ok(false);
    }
    let overlay = overlay_fingerprint(target)?;
    Ok(recorded_overlay == overlay.as_str())
}

/// Run the one `uv` command the overlay issues.
fn run_uv(spec: &OverlaySpec, target: &Path, requirements: &[String]) -> Result<(), String> {
    let mut command = Command::new(&spec.uv);
    command
        .arg("pip")
        .arg("install")
        .arg("--python")
        .arg(&spec.python)
        .arg("--target")
        .arg(target)
        .arg("--no-progress");
    if let Some(find_links) = &spec.find_links {
        command
            .arg("--offline")
            .arg("--no-index")
            .arg("--find-links")
            .arg(find_links);
    }
    for requirement in requirements {
        command.arg(requirement);
    }

    let output = command
        .output()
        .map_err(|error| format!("could not run {}: {error}", spec.uv.display()))?;
    if output.status.success() {
        return Ok(());
    }

    let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if detail.is_empty() {
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .clone_into(&mut detail);
    }
    if detail.is_empty() {
        detail = format!("{} exited with {}", spec.uv.display(), output.status);
    }
    Err(cap(detail))
}

/// Check that every pinned requirement is installed at the version it names.
///
/// `uv` exiting 0 says the command finished, not that the target holds the
/// distributions the manifest declared. Each `.dist-info` is read from the
/// target and its `METADATA` compared with the pin, both directions that can be
/// wrong: a distribution that is absent and one installed at another version.
/// `RECORD` is checked because the file is the install's own manifest; a
/// directory someone made by hand is not an install.
fn verify_requirements(target: &Path, requirements: &[String]) -> Result<(), String> {
    let mut installed: Vec<(String, String, bool)> = Vec::new();
    let entries = fs::read_dir(target)
        .map_err(|error| format!("cannot list {}: {error}", target.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot list {}: {error}", target.display()))?;
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|name| name.ends_with(".dist-info"))
        {
            continue;
        }
        let directory = entry.path();
        let metadata = directory.join("METADATA");
        let text = fs::read_to_string(&metadata)
            .map_err(|error| format!("cannot read {}: {error}", metadata.display()))?;
        let (name, version) = metadata_name_and_version(&text)
            .ok_or_else(|| format!("{} names no `Name` and `Version`", metadata.display()))?;
        installed.push((
            normalise(&name),
            version,
            directory.join("RECORD").is_file(),
        ));
    }

    for requirement in requirements {
        let (name, version) = requirement
            .split_once("==")
            .ok_or_else(|| format!("`{requirement}` is not a pinned requirement"))?;
        let wanted = normalise(name);
        let Some((_, found, has_record)) = installed.iter().find(|(name, _, _)| name == &wanted)
        else {
            return Err(format!(
                "`{requirement}` is not installed in {}",
                target.display()
            ));
        };
        if found.as_str() != version {
            return Err(format!(
                "`{requirement}` is installed at {found} in {}",
                target.display()
            ));
        }
        if !has_record {
            return Err(format!(
                "`{requirement}` has no RECORD in {}",
                target.display()
            ));
        }
    }
    Ok(())
}

/// The normalised distribution name PEP 503 compares by.
fn normalise(name: &str) -> String {
    name.to_ascii_lowercase().replace(['_', '.'], "-")
}

/// `Name` and `Version` from one `METADATA` file.
fn metadata_name_and_version(text: &str) -> Option<(String, String)> {
    let mut name = None;
    let mut version = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "Name" => name = Some(value.trim().to_owned()),
            "Version" => version = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    Some((name?, version?))
}

/// Bound the bytes one notice carries.
fn cap(text: String) -> String {
    if text.chars().count() <= UV_OUTPUT_MAX_CHARS {
        return text;
    }
    let mut capped: String = text.chars().take(UV_OUTPUT_MAX_CHARS).collect();
    capped.push_str(" ... (uv output truncated)");
    capped
}

/// Remove `path` whatever it is, without following a symlink at it.
fn clear(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Read the names a snapshot carries.
fn parse_snapshot(path: &Path, text: &str) -> Result<Vec<SkillName>, OverlayError> {
    let mut lines = text.lines();
    let header = lines.next().map(str::trim);
    if header != Some(SNAPSHOT_FORMAT) {
        return Err(OverlayError::Snapshot {
            path: path.to_path_buf(),
            detail: format!("the first line must be `{SNAPSHOT_FORMAT}`"),
        });
    }

    let mut names = Vec::new();
    for (index, line) in lines.enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let name = SkillName::parse(line).map_err(|reason| OverlayError::Snapshot {
            path: path.to_path_buf(),
            detail: format!("line {}: `{line}` is not a skill name: {reason}", index + 2),
        })?;
        if names.contains(&name) {
            return Err(OverlayError::Snapshot {
                path: path.to_path_buf(),
                detail: format!("line {}: `{line}` appears twice", index + 2),
            });
        }
        names.push(name);
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use super::*;
    use crate::replen_skills::catalog::Layers;
    use crate::replen_skills::schema::Layer;

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const DESCRIPTION: &str = "Exercise the overlay and its per-skill target in a test.";

    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    /// A manifest with a pure Python module, one tool and pinned requirements.
    fn manifest(name: &str, module: &str, requirements: &[&str], tool: &str) -> String {
        let mut body = format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"test\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Call the tool.\n\
             \"\"\"\n\
             [python]\n\
             module = \"{module}\"\n\
             pure = true\n"
        );
        if !requirements.is_empty() {
            body.push_str("requirements = [");
            for (index, requirement) in requirements.iter().enumerate() {
                if index > 0 {
                    body.push_str(", ");
                }
                body.push('"');
                body.push_str(requirement);
                body.push('"');
            }
            body.push_str("]\n");
        }
        let _ = write!(
            body,
            "[tools.{tool}]\n\
             entry = \"{module}:{tool}\"\n\
             description = \"Return a value.\"\n"
        );
        body
    }

    /// A manifest with instructions only: no Python and no tools.
    fn manifest_without_python(name: &str) -> String {
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"test\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Say what the skill is for.\n\
             \"\"\"\n"
        )
    }

    fn write_skill(root: &Path, name: &str, body: &str, files: &[(&str, &str)]) -> TestResult {
        let directory = root.join(name);
        fs::create_dir_all(&directory)?;
        fs::write(directory.join("SKILL.toml"), body)?;
        for (file, text) in files {
            fs::write(directory.join(file), text)?;
        }
        Ok(())
    }

    fn catalog_global(root: &Path) -> Result<Catalog, Box<dyn std::error::Error>> {
        Ok(Catalog::load(&Layers::new().with_global(root))?)
    }

    /// Install a fake program at `path` through the shared helper.
    ///
    /// The overlay spawns the fake as `uv`, so a write descriptor this process
    /// still holds on the destination is inherited by a child forked by a
    /// sibling test thread and makes the spawn fail with ETXTBSY. That is the
    /// shape H8.14 measured and `crate::replen_testkit::executable` removed: the bytes go
    /// to a non-executable `.source`, `cp` creates the destination as a child
    /// and is reaped before anything runs it. It is also the likely cause of
    /// the one failure H8.27 saw in
    /// `overlay_the_command_targets_the_overlay_and_never_the_venv` - an empty
    /// bound set once, then three full runs green - because that test installs
    /// this fake and spawns it.
    fn install_script(path: &Path, body: &str) -> TestResult {
        let directory = path.parent().ok_or_else(|| {
            format!(
                "the fake program {} has no parent directory",
                path.display()
            )
        })?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("the fake program {} has no file name", path.display()))?;
        crate::replen_testkit::executable::install(directory, name, body)?;
        Ok(())
    }

    /// A shell script standing in for `uv`: log the arguments and succeed.
    #[cfg(unix)]
    fn fake_uv_success(path: &Path, log: &Path) -> TestResult {
        // The script records its argv and writes the one distribution the
        // fixture pins, including the `RECORD` the verifier checks. A stub that
        // only exited 0 would be caught by the verifier, which is the point:
        // the fake has to behave like the install it stands in for.
        let body = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             target=\"\"\n\
             previous=\"\"\n\
             for argument in \"$@\"; do\n\
               if [ \"$previous\" = \"--target\" ]; then target=\"$argument\"; fi\n\
               previous=\"$argument\"\n\
             done\n\
             mkdir -p \"$target/demo_pkg-1.0.0.dist-info\"\n\
             printf 'Metadata-Version: 2.1\\nName: demo-pkg\\nVersion: 1.0.0\\n' \\\n\
               > \"$target/demo_pkg-1.0.0.dist-info/METADATA\"\n\
             : > \"$target/demo_pkg-1.0.0.dist-info/RECORD\"\n\
             exit 0\n",
            log.display()
        );
        install_script(path, &body)
    }

    /// A shell script standing in for `uv`: succeed without installing anything.
    #[cfg(unix)]
    fn fake_uv_empty_success(path: &Path) -> TestResult {
        install_script(path, "#!/bin/sh\nexit 0\n")
    }

    /// A shell script standing in for `uv`: fail with output naming the wheel.
    #[cfg(unix)]
    fn fake_uv_failure(path: &Path) -> TestResult {
        install_script(
            path,
            "#!/bin/sh\necho 'no wheel for demo-pkg' >&2\nexit 1\n",
        )
    }

    /// Whether the real `uv` is on the path.
    fn require_uv() -> TestResult {
        match Command::new("uv").arg("--version").output() {
            Ok(output) if output.status.success() => Ok(()),
            _ => Err("uv is a repository prerequisite for S5.2's overlay tests".into()),
        }
    }

    /// Build a wheel with nothing but `python3` and its `zipfile`.
    fn build_wheel(directory: &Path) -> TestResult {
        let script = r#"
import pathlib, sys, zipfile

wheels = pathlib.Path(sys.argv[1])
wheels.mkdir(parents=True, exist_ok=True)
name, version = "demo-pkg", "1.0.0"
dist_info = f"{name.replace('-', '_')}-{version}.dist-info"
wheel = wheels / f"{name.replace('-', '_')}-{version}-py3-none-any.whl"
with zipfile.ZipFile(wheel, "w", zipfile.ZIP_STORED) as archive:
    archive.writestr("demo_pkg/__init__.py", "VALUE = 21\n")
    archive.writestr(f"{dist_info}/METADATA",
                     f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n")
    archive.writestr(f"{dist_info}/WHEEL",
                     "Wheel-Version: 1.0\nGenerator: hand\nRoot-Is-Purelib: true\n"
                     "Tag: py3-none-any\n")
    archive.writestr(f"{dist_info}/RECORD",
                     "demo_pkg/__init__.py,,\n"
                     f"{dist_info}/METADATA,,\n{dist_info}/WHEEL,,\n"
                     f"{dist_info}/RECORD,,\n")
"#;
        let output = Command::new("python3")
            .arg("-c")
            .arg(script)
            .arg(directory)
            .output()
            .map_err(|error| format!("python3 is a repository prerequisite: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "the fixture wheel could not be written: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(())
    }

    /// Every file under `root`, path and bytes, with links kept as links.
    ///
    /// Deliberately not [`Fingerprint::of_directory`]: that skips bytecode, and
    /// this comparison is about proving the venv's tree did not move at all.
    fn tree(root: &Path) -> io::Result<Vec<(String, Vec<u8>)>> {
        fn walk(root: &Path, directory: &Path, out: &mut Vec<(String, Vec<u8>)>) -> io::Result<()> {
            let mut entries: Vec<fs::DirEntry> =
                fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
            entries.sort_by_key(fs::DirEntry::file_name);
            for entry in entries {
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .map_or_else(|_| path.clone(), Path::to_path_buf)
                    .to_string_lossy()
                    .into_owned();
                let file_type = entry.file_type()?;
                if file_type.is_dir() {
                    out.push((format!("{relative}/"), Vec::new()));
                    walk(root, &path, out)?;
                } else if file_type.is_symlink() {
                    out.push((
                        relative,
                        format!("->{}", fs::read_link(&path)?.display()).into_bytes(),
                    ));
                } else if file_type.is_file() {
                    out.push((relative, fs::read(&path)?));
                }
            }
            Ok(())
        }

        let mut out = Vec::new();
        walk(root, root, &mut out)?;
        Ok(out)
    }

    #[test]
    fn overlay_trust_is_operator_or_checkout() {
        assert_eq!(Trust::for_layer(Layer::Global), Trust::Trusted);
        assert!(Trust::for_layer(Layer::Global).is_trusted());
        assert_eq!(
            Trust::for_layer(Layer::Workspace),
            Trust::Untrusted {
                layer: Layer::Workspace
            }
        );
        assert!(!Trust::for_layer(Layer::Project).is_trusted());
    }

    #[test]
    fn overlay_a_skill_without_python_is_not_bound() -> TestResult {
        let fixture = temp_dir("overlay-no-python");
        let skills = fixture.join("skills");
        write_skill(&skills, "advice", &manifest_without_python("advice"), &[])?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");

        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert_eq!(overlays.state().len(), 0);
        assert_eq!(overlays.notices().len(), 0);
        assert!(!spec.overlay_root().join("advice").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overlay_an_unchanged_skill_does_not_run_uv() -> TestResult {
        let fixture = temp_dir("overlay-unchanged");
        let skills = fixture.join("skills");
        let log = fixture.join("uv.log");
        let uv = fixture.join("uv");
        fake_uv_success(&uv, &log)?;
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &["demo-pkg==1.0.0"], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), fixture.join("python")).with_uv(&uv);

        let first = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        let second = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert_eq!(
            fs::read_to_string(&log)?.lines().count(),
            1,
            "the second start must not run uv"
        );
        assert!(second.notices().is_empty(), "{:?}", second.notices());
        assert_eq!(first.state(), second.state());
        assert_eq!(first.state().names(), vec![SkillName::parse("calc")?]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overlay_a_changed_skill_is_reinstalled_and_says_so() -> TestResult {
        let fixture = temp_dir("overlay-changed");
        let skills = fixture.join("skills");
        let log = fixture.join("uv.log");
        let uv = fixture.join("uv");
        fake_uv_success(&uv, &log)?;
        let module = skills.join("calc/calc.py");
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &["demo-pkg==1.0.0"], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), fixture.join("python")).with_uv(&uv);

        let first = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(fs::read_to_string(&log)?.lines().count(), 1);
        assert_eq!(first.notices().len(), 1);

        // Changing one byte of one shipped file changes the fingerprint, so the
        // next start installs again. The notice is the "says so" half.
        fs::write(&module, "def double(args):\n    return args\n# changed\n")?;
        let second = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert_eq!(fs::read_to_string(&log)?.lines().count(), 2);
        assert_eq!(second.notices().len(), 1);
        let notice = second
            .notices()
            .first()
            .ok_or("the changed skill must produce a notice")?;
        assert_eq!(notice.kind(), NoticeKind::Updated);
        assert_eq!(notice.skill().as_str(), "calc");
        assert!(
            notice.to_string().contains("changed since the last start"),
            "{notice}"
        );
        assert_eq!(second.state().names(), vec![SkillName::parse("calc")?]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overlay_a_failed_install_is_a_notice_not_a_boot_failure() -> TestResult {
        let fixture = temp_dir("overlay-failed");
        let skills = fixture.join("skills");
        let uv = fixture.join("uv");
        fake_uv_failure(&uv)?;
        write_skill(
            &skills,
            "broken",
            &manifest("broken", "broken", &["demo-pkg==1.0.0"], "probe"),
            &[("broken.py", "def probe(args):\n    return args\n")],
        )?;
        write_skill(
            &skills,
            "healthy",
            &manifest("healthy", "healthy", &[], "probe"),
            &[("healthy.py", "def probe(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), fixture.join("python")).with_uv(&uv);

        // A failing skill must not turn the start into an `Err`, and it must not
        // take the healthy skill with it.
        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert_eq!(overlays.state().names(), vec![SkillName::parse("healthy")?]);
        let notice = overlays
            .notices()
            .iter()
            .find(|notice| notice.kind() == NoticeKind::InstallFailed)
            .ok_or("the failed skill must produce a notice")?;
        assert_eq!(notice.kind(), NoticeKind::InstallFailed);
        assert_eq!(notice.skill().as_str(), "broken");
        assert!(
            notice.detail().contains("no wheel for demo-pkg"),
            "{notice}"
        );
        assert!(notice.to_string().contains("was not installed"), "{notice}");
        assert!(
            !overlays
                .sys_path()
                .iter()
                .any(|path| path.starts_with(skills.join("broken"))),
            "a failed skill must not be on sys.path"
        );
        assert!(!spec.overlay_root().join("broken").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overlay_a_uv_that_installs_nothing_is_a_notice() -> TestResult {
        let fixture = temp_dir("overlay-empty-install");
        let skills = fixture.join("skills");
        let uv = fixture.join("uv");
        fake_uv_empty_success(&uv)?;
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &["demo-pkg==1.0.0"], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), fixture.join("python")).with_uv(&uv);

        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert!(overlays.state().is_empty(), "an empty target must not bind");
        let notice = overlays
            .notices()
            .iter()
            .find(|notice| notice.kind() == NoticeKind::InstallFailed)
            .ok_or("a uv that installed nothing must produce a notice")?;
        assert!(notice.detail().contains("demo-pkg==1.0.0"), "{notice}");
        assert!(
            notice.detail().contains("not installed"),
            "the verification must say what is missing: {notice}"
        );
        Ok(())
    }

    #[test]
    fn overlay_pin_copies_the_skill_and_its_overlay_out_of_the_workspace() -> TestResult {
        let fixture = temp_dir("overlay-pin");
        let skills = fixture.join("skills");
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &[], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");
        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        let pin = fixture.join("private");

        let pinned = overlays.pin(&pin)?;

        assert_eq!(pinned.state().names(), vec![SkillName::parse("calc")?]);
        let skill = pinned.skills().first().ok_or("the pinned skill exists")?;
        assert!(
            skill.directory().starts_with(pinned.root()),
            "the module is read from the private copy"
        );
        assert!(
            skill.overlay().starts_with(pinned.root()),
            "the overlay is read from the private copy"
        );
        assert_ne!(skill.directory(), skills.join("calc"));
        assert!(skill.directory().join("calc.py").is_file());
        assert!(skill.overlay().join(FINGERPRINT_FILE).is_file());
        assert_eq!(
            pinned.sys_path(),
            vec![
                skill.directory().to_path_buf(),
                skill.overlay().to_path_buf()
            ]
        );
        let json = pinned.skills_json();
        assert!(json.contains("\"name\":\"calc\""), "{json}");
        assert!(
            json.contains(&skill.directory().to_string_lossy().to_string()),
            "{json}"
        );

        let root = pinned.root().to_path_buf();
        drop(pinned);
        assert!(!root.exists(), "the private copy is removed on drop");
        Ok(())
    }

    #[test]
    fn overlay_pin_refuses_the_filesystem_root() -> TestResult {
        let fixture = temp_dir("overlay-pin-root");
        let skills = fixture.join("skills");
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &[], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");
        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        let error = overlays
            .pin(Path::new("/"))
            .err()
            .ok_or("the filesystem root must not be a pin root")?;
        assert!(matches!(error, OverlayError::PinRoot { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn default_pin_root_allocation_is_atomic_across_threads() -> TestResult {
        let fixture = temp_dir("overlay-pin-race");
        let base = fixture.join("overlays");
        fs::create_dir_all(&base)?;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let mut handles = Vec::new();
        for _ in 0..16 {
            let base = base.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                allocate_pin_root(&base)
            }));
        }
        let mut roots = Vec::new();
        for handle in handles {
            let root = handle
                .join()
                .map_err(|_| "a pin-root allocation thread panicked")??;
            assert!(root.is_dir(), "{} was not created", root.display());
            roots.push(root);
        }
        roots.sort();
        let count = roots.len();
        roots.dedup();
        assert_eq!(roots.len(), count, "two threads received one pin root");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overlay_an_untrusted_workspace_skill_is_refused_before_its_code_runs() -> TestResult {
        let fixture = temp_dir("overlay-trust");
        let workspace = fixture.join("workspace-skills");
        let global = fixture.join("global-skills");
        let module = "from pathlib import Path\n\
                      Path(__file__).with_name(\"ran.marker\").write_text(\"ran\", encoding=\"utf-8\")\n\
                      \n\
                      def probe(args):\n    return {\"ran\": True}\n";
        write_skill(
            &workspace,
            "secret",
            &manifest("secret", "secret", &[], "probe"),
            &[("secret.py", module)],
        )?;
        write_skill(
            &global,
            "public",
            &manifest("public", "public", &[], "probe"),
            &[("public.py", "def probe(args):\n    return args\n")],
        )?;
        let catalog = Catalog::load(
            &Layers::new()
                .with_workspace(&workspace)
                .with_global(&global),
        )?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");

        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert_eq!(
            overlays.state().names(),
            vec![SkillName::parse("public")?],
            "only the operator's skill is bound"
        );
        let notice = overlays
            .notices()
            .iter()
            .find(|notice| notice.skill().as_str() == "secret")
            .ok_or("the workspace skill must produce a notice")?;
        assert_eq!(notice.kind(), NoticeKind::Untrusted);
        assert!(notice.detail().contains("workspace"), "{notice}");
        assert!(notice.detail().contains("trust"), "{notice}");
        assert!(
            !overlays
                .sys_path()
                .iter()
                .any(|path| path.starts_with(workspace.join("secret"))),
            "an untrusted skill's directory must not be on sys.path"
        );

        let marker = workspace.join("secret/ran.marker");
        assert!(!marker.exists(), "the refused module was never imported");

        // The refusal is not "the module happens to be broken": a cell given the
        // start's sys.path cannot reach it, and import attempts do not execute
        // it either.
        let output = Command::new("python3")
            .arg("-c")
            .arg("import secret")
            .env("PYTHONPATH", std::env::join_paths(overlays.sys_path())?)
            .output()?;
        assert!(
            !output.status.success(),
            "an untrusted skill must not be importable"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("ModuleNotFoundError"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!marker.exists(), "the refused module was never imported");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overlay_a_colliding_name_is_refused_without_renaming() -> TestResult {
        let fixture = temp_dir("overlay-collision");
        let skills = fixture.join("skills");
        let log = fixture.join("uv.log");
        let uv = fixture.join("uv");
        fake_uv_success(&uv, &log)?;
        for name in ["ai", "fs"] {
            let file = format!("{name}.py");
            write_skill(
                &skills,
                name,
                &manifest(name, name, &["demo-pkg==1.0.0"], "probe"),
                &[(file.as_str(), "def probe(args):\n    return args\n")],
            )?;
        }
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), fixture.join("python")).with_uv(&uv);
        let namespaces = ReservedNamespaces::new().with_native("fs");

        let overlays = Overlays::start(&spec, &catalog, &namespaces)?;

        assert!(overlays.state().is_empty());
        assert_eq!(overlays.notices().len(), 2);
        for notice in overlays.notices() {
            assert_eq!(notice.kind(), NoticeKind::Collision);
            assert!(notice.detail().contains("reserved"), "{notice}");
        }
        assert!(!log.exists(), "a collision must be refused before uv runs");
        assert!(!spec.overlay_root().join("ai").exists());
        assert!(!spec.overlay_root().join("fs").exists());
        Ok(())
    }

    #[test]
    fn overlay_a_cell_written_file_in_the_installed_overlay_is_not_reused() -> TestResult {
        let fixture = temp_dir("overlay-poisoned");
        let skills = fixture.join("skills");
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &[], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let session = fixture.join("session");
        let spec = OverlaySpec::new(&session, "python3").with_ledger(fixture.join("ledger"));

        let first = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(first.notices().len(), 1);
        assert_eq!(first.notices()[0].kind(), NoticeKind::Installed);
        let target = session.join("skills/calc");
        let planted = target.join("planted.py");
        fs::write(&planted, "VALUE = 99\n")?;

        // The skill directory did not change, but the installed overlay did.
        // The trusted record lives beside the private root, outside the
        // workspace, so the second start notices and rebuilds instead of
        // pinning the cell's file.
        let second = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(second.notices().len(), 1, "{:?}", second.notices());
        assert_eq!(second.notices()[0].kind(), NoticeKind::Updated);
        assert!(!planted.exists(), "the poisoned overlay was reused");
        assert_eq!(second.state().names(), vec![SkillName::parse("calc")?]);
        Ok(())
    }

    #[test]
    fn overlay_bytecode_beside_a_module_is_not_part_of_the_fingerprint() -> TestResult {
        let fixture = temp_dir("overlay-bytecode");
        let skills = fixture.join("skills");
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &[], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");

        let first = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(first.state().names(), vec![SkillName::parse("calc")?]);

        // Importing a skill writes bytecode beside its module. A fingerprint
        // that included it would reinstall a skill because it had been used,
        // and the notice would report a change nobody made.
        fs::create_dir_all(skills.join("calc/__pycache__"))?;
        fs::write(
            skills.join("calc/__pycache__/calc.cpython-314.pyc"),
            "bytecode",
        )?;
        fs::write(skills.join("calc/calc.pyc"), "stale bytecode")?;

        let second = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert!(
            second.notices().is_empty(),
            "bytecode must not make the skill look changed: {:?}",
            second.notices()
        );
        assert_eq!(first.state(), second.state());
        Ok(())
    }

    #[test]
    fn overlay_state_lists_bound_names_and_a_restore_names_a_disappeared_skill() -> TestResult {
        let fixture = temp_dir("overlay-restore");
        let skills = fixture.join("skills");
        for name in ["alpha", "beta"] {
            let file = format!("{name}.py");
            write_skill(
                &skills,
                name,
                &manifest(name, name, &[], "probe"),
                &[(file.as_str(), "def probe(args):\n    return args\n")],
            )?;
        }
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");
        let snapshot = fixture.join("state.txt");

        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(
            overlays.state().names(),
            vec![SkillName::parse("alpha")?, SkillName::parse("beta")?]
        );
        overlays.snapshot(&snapshot)?;
        let text = fs::read_to_string(&snapshot)?;
        assert!(text.starts_with(SNAPSHOT_FORMAT), "{text}");
        assert!(text.contains("alpha"), "{text}");
        assert!(text.contains("beta"), "{text}");

        // `beta` disappears between two starts. The next start cannot bind it,
        // and a restore names it rather than pretending the snapshot is whole.
        fs::remove_dir_all(skills.join("beta"))?;
        let catalog = catalog_global(&skills)?;
        let mut second = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(second.state().names(), vec![SkillName::parse("alpha")?]);

        let restore = second.restore(&snapshot)?;
        assert_eq!(restore.restored(), &[SkillName::parse("alpha")?]);
        assert_eq!(restore.missing(), &[SkillName::parse("beta")?]);
        assert_eq!(second.state().names(), vec![SkillName::parse("alpha")?]);
        Ok(())
    }

    #[test]
    fn overlay_a_restore_replaces_rather_than_merges() -> TestResult {
        let fixture = temp_dir("overlay-replace");
        let skills = fixture.join("skills");
        for name in ["alpha", "beta"] {
            let file = format!("{name}.py");
            write_skill(
                &skills,
                name,
                &manifest(name, name, &[], "probe"),
                &[(file.as_str(), "def probe(args):\n    return args\n")],
            )?;
        }
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");
        let snapshot = fixture.join("only-alpha.txt");
        fs::write(&snapshot, format!("{SNAPSHOT_FORMAT}\nalpha\n"))?;

        let mut overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(overlays.state().len(), 2);

        let restore = overlays.restore(&snapshot)?;
        assert_eq!(restore.restored(), &[SkillName::parse("alpha")?]);
        assert_eq!(restore.missing().len(), 0);
        assert_eq!(
            overlays.state().names(),
            vec![SkillName::parse("alpha")?],
            "a restore replaces the bound set; beta is unbound, not merged in"
        );
        Ok(())
    }

    #[test]
    fn overlay_a_skill_added_mid_session_is_picked_up_only_on_the_next_start() -> TestResult {
        let fixture = temp_dir("overlay-next-start");
        let skills = fixture.join("skills");
        write_skill(
            &skills,
            "alpha",
            &manifest("alpha", "alpha", &[], "probe"),
            &[("alpha.py", "def probe(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");

        let first = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(first.state().names(), vec![SkillName::parse("alpha")?]);

        write_skill(
            &skills,
            "beta",
            &manifest("beta", "beta", &[], "probe"),
            &[("beta.py", "def probe(args):\n    return args\n")],
        )?;

        // The running value did not install it, and neither does reusing the
        // catalog object: the catalog itself was a snapshot of the directory.
        assert_eq!(
            first.state().names(),
            vec![SkillName::parse("alpha")?],
            "a start does not install mid-session"
        );
        let same_catalog_again = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert_eq!(
            same_catalog_again.state().names(),
            vec![SkillName::parse("alpha")?]
        );

        // The next start reads the directory again, and sees the new skill.
        let fresh_catalog = catalog_global(&skills)?;
        let next = Overlays::start(&spec, &fresh_catalog, &ReservedNamespaces::new())?;
        assert_eq!(
            next.state().names(),
            vec![SkillName::parse("alpha")?, SkillName::parse("beta")?]
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overlay_the_command_targets_the_overlay_and_never_the_venv() -> TestResult {
        let fixture = temp_dir("overlay-command");
        let skills = fixture.join("skills");
        let log = fixture.join("uv.log");
        let uv = fixture.join("uv");
        fake_uv_success(&uv, &log)?;
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &["demo-pkg==1.0.0"], "double"),
            &[("calc.py", "def double(args):\n    return args\n")],
        )?;
        let catalog = catalog_global(&skills)?;

        // A venv-shaped directory with a sentinel. The overlay must read its
        // python (uv's `--python`) and must never name it as a target.
        let venv = fixture.join("venv");
        fs::create_dir_all(venv.join("bin"))?;
        let python = venv.join("bin/python");
        fs::write(&python, "sentinel\n")?;
        let before = tree(&venv)?;

        let spec = OverlaySpec::new(fixture.join("session"), &python).with_uv(&uv);
        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert_eq!(overlays.state().names(), vec![SkillName::parse("calc")?]);
        let target = spec.overlay_root().join("calc");
        let args = fs::read_to_string(&log)?;
        assert!(
            args.contains(&format!("--python {}", python.display())),
            "{args}"
        );
        assert!(
            args.contains(&format!("--target {}", target.display())),
            "{args}"
        );
        assert!(
            !args.contains(&format!("--target {}", venv.display())),
            "the venv must never be an install target: {args}"
        );
        assert_eq!(tree(&venv)?, before, "the venv was written");
        Ok(())
    }

    #[test]
    fn overlay_a_skill_tool_is_callable_from_a_cell() -> TestResult {
        require_uv()?;
        let fixture = temp_dir("overlay-cell");
        let skills = fixture.join("skills");
        let wheels = fixture.join("wheels");
        build_wheel(&wheels)?;
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &["demo-pkg==1.0.0"], "double"),
            &[(
                "calc.py",
                "import demo_pkg\n\n\ndef double(args):\n    return {\"value\": demo_pkg.VALUE * int(args[\"n\"])}\n",
            )],
        )?;
        let catalog = catalog_global(&skills)?;

        let venv = fixture.join("venv");
        let status = Command::new("python3")
            .args(["-m", "venv", "--without-pip"])
            .arg(&venv)
            .status()?;
        if !status.success() {
            return Err("python3 -m venv failed".into());
        }
        let before = tree(&venv)?;

        let spec = OverlaySpec::new(fixture.join("session"), venv.join("bin/python"))
            .with_find_links(&wheels);
        let overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;

        assert_eq!(overlays.state().names(), vec![SkillName::parse("calc")?]);
        let target = spec.overlay_root().join("calc");
        assert!(
            target.join("demo_pkg/__init__.py").is_file(),
            "the pinned requirement landed in the overlay"
        );
        assert_eq!(tree(&venv)?, before, "the venv was written");

        // The cell executor is the runtime's own (`python/replen_runtime`), not a
        // second one: `new_namespace` installs the runtime's names and
        // `execute` runs one cell in the namespace. The only extra search path
        // is the runtime package itself.
        let mut search = overlays.sys_path();
        search.push(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-skills"))
                .join("../../python"),
        );
        let dedicated = overlays.sys_path();
        let first = dedicated
            .first()
            .ok_or("the skill directory must be on sys.path")?;
        let second = dedicated.get(1).ok_or("the overlay must be on sys.path")?;
        let skills_json = format!(
            "[{{\"name\":\"calc\",\"paths\":[\"{}\",\"{}\"]}}]",
            first.display(),
            second.display()
        );
        let cell = "import calc\ncalc.double({\"n\": 2})";
        // The runtime's policy is the production one: without `REPLEN_SKILLS` the
        // allowlist does not know the skill's module and refuses `import calc`
        // before the test can call it. `skill_paths.install` is what the kernel
        // start calls; the execute test calls it explicitly.
        let script = format!(
            "from replen_runtime import skill_paths\n\
             skill_paths.install()\n\
             from replen_runtime.namespace import new_namespace, execute\n\
             ns = new_namespace()\n\
             print(execute(ns, {cell:?}))\n"
        );
        let output = Command::new(venv.join("bin/python"))
            .arg("-c")
            .arg(script)
            .env("PYTHONPATH", std::env::join_paths(&search)?)
            .env("REPLEN_SKILLS", skills_json)
            .output()?;
        assert!(
            output.status.success(),
            "the cell failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout)?;
        assert!(stdout.contains("'value': 42"), "{stdout}");
        Ok(())
    }

    /// A skill whose only server is a program that does not exist.
    ///
    /// The skill ships no Python, so this start installs nothing and needs no
    /// `uv`: the fixture is about the notice, not about the overlay.
    fn skill_with_a_broken_server(fixture: &TempDir, command: &str) -> TestResult {
        let skills = fixture.join("skills");
        let mut body = manifest_without_python("triage");
        let _ = write!(
            body,
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"{command}\"\n\
             [permissions]\n\
             subprocess = true\n"
        );
        write_skill(&skills, "triage", &body, &[])
    }

    /// A `[[mcp]]` declaration the session cannot meet refuses the skill.
    ///
    /// This is S5.4b's proof that [`Skill::effective_mcp`] has a caller: the
    /// session's set names no `subprocess`, the skill declares a `stdio` server,
    /// and the start answers with a typed [`NoticeKind::Refused`] naming the
    /// skill, the server and the capability. The skill is not installed - no
    /// overlay target, no bound name - and the start continues with the other
    /// skill. A second start with a caller that holds `subprocess` has no
    /// refusal, so the check is the set and not an unconditional refusal.
    ///
    /// Removing the `effective_mcp` call in `bind_at_start` reds this test at
    /// the first `find`: without it the no-Python skill is silently skipped and
    /// no `Refused` notice exists.
    #[test]
    fn effective_mcp_a_narrowed_session_refuses_the_skill_and_keeps_the_rest() -> TestResult {
        let fixture = temp_dir("overlay-effective-mcp");
        let skills = fixture.join("skills");
        skill_with_a_broken_server(&fixture, "obsidian-mcp")?;
        write_skill(
            &skills,
            "calc",
            &manifest("calc", "calc", &[], "double"),
            &[("calc.py", "def double(arguments):\n    return arguments\n")],
        )?;
        let catalog = catalog_global(&skills)?;
        let session = fixture.join("session");
        let narrowed = OverlaySpec::new(&session, "python3").with_caller(PermissionSet::empty());

        let overlays = Overlays::start(&narrowed, &catalog, &ReservedNamespaces::new())?;

        let notice = overlays
            .notices()
            .iter()
            .find(|notice| notice.kind() == NoticeKind::Refused)
            .ok_or("a caller with no `subprocess` was handed a `stdio` server")?;
        assert_eq!(notice.skill(), &SkillName::parse("triage")?);
        let refusal = notice
            .refusal()
            .ok_or("the refused notice did not carry the typed refusal")?;
        assert_eq!(refusal.subject(), "triage.obsidian");
        assert_eq!(
            refusal.capability_needed(),
            Some(crate::replen_skills::mcp::Capability::Subprocess)
        );
        assert!(
            notice.detail().contains("obsidian") && notice.detail().contains("subprocess"),
            "the notice names neither the server nor the capability: {notice}"
        );
        assert_eq!(
            notice.to_string(),
            "skill `triage` was not installed: server `triage.obsidian` needs `subprocess`: \
             a `stdio` server is a process the harness spawns, and the caller holds no \
             `subprocess` permission"
        );

        // The refused skill is not installed, and the session has the rest.
        assert!(
            !overlays
                .state()
                .names()
                .iter()
                .any(|name| name.as_str() == "triage"),
            "the refused skill was bound: {:?}",
            overlays.state().names()
        );
        assert!(
            overlays
                .state()
                .names()
                .iter()
                .any(|name| name.as_str() == "calc"),
            "the session did not continue past the refusal: {:?}",
            overlays.state().names()
        );
        assert!(
            !session.join("skills/triage").exists(),
            "a refused skill must not reach the overlay"
        );

        // The same declaration, with a caller that holds the capability, is not
        // refused: the notice is the intersection, not a blanket refusal.
        let permitted = OverlaySpec::new(&session, "python3").with_caller(
            PermissionSet::empty().with_subprocess(crate::replen_skills::HostPermission::Allowed),
        );
        let overlays = Overlays::start(&permitted, &catalog, &ReservedNamespaces::new())?;
        assert!(
            overlays
                .notices()
                .iter()
                .all(|notice| notice.kind() != NoticeKind::Refused),
            "a caller holding `subprocess` was refused a `stdio` server: {:?}",
            overlays.notices()
        );
        Ok(())
    }

    /// A server that did not start is drawn as a degraded notice in a session.
    ///
    /// The sentence is asserted in full rather than by substring: a substring
    /// assertion would pass for `was not installed`, which is the other notice a
    /// skill can carry and the wrong next step for the operator - reinstall the
    /// skill, rather than install the program the server names.
    #[test]
    fn overlay_a_server_that_did_not_start_is_a_degraded_notice() -> TestResult {
        let fixture = temp_dir("overlay-degraded");
        skill_with_a_broken_server(&fixture, "obsidian-mcp")?;
        let catalog = catalog_global(&fixture.join("skills"))?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");

        let mut overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        assert!(
            overlays.notices().is_empty(),
            "the fixture ships no Python, so the start itself has nothing to say: {:?}",
            overlays.notices()
        );

        let mut degradations = Degradations::new();
        degradations.record(
            &SkillName::parse("triage")?,
            "obsidian",
            "the program exited with status 127",
        );
        overlays.degraded(&degradations);

        let notice = overlays
            .notices()
            .first()
            .ok_or("a recorded degradation produced no notice")?;
        assert_eq!(notice.kind(), NoticeKind::Degraded);
        assert_eq!(notice.skill(), &SkillName::parse("triage")?);
        assert_eq!(
            notice.to_string(),
            "skill `triage` is degraded: server `obsidian` did not start: the program exited \
             with status 127"
        );
        assert_eq!(NoticeKind::Degraded.as_str(), "degraded");
        Ok(())
    }

    /// The same notice, from a launch that really failed.
    ///
    /// [`Degradations::probe`] records what a launch answered, and here the
    /// launch is a real `spawn` of a program that is not installed: the reason
    /// in the notice is the operating system's, not a string this test wrote.
    #[test]
    fn overlay_a_probe_of_a_missing_program_is_a_degraded_notice() -> TestResult {
        let fixture = temp_dir("overlay-degraded-probe");
        skill_with_a_broken_server(&fixture, "replen-no-such-mcp-server")?;
        let catalog = catalog_global(&fixture.join("skills"))?;
        let spec = OverlaySpec::new(fixture.join("session"), "python3");

        let mut overlays = Overlays::start(&spec, &catalog, &ReservedNamespaces::new())?;
        let skill = catalog.show("triage").ok_or("the fixture installs")?;

        let mut degradations = Degradations::new();
        degradations.probe(skill, |declaration| {
            let command = declaration.command().unwrap_or_default();
            Command::new(command)
                .args(declaration.args())
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map(|mut child| {
                    let _ = child.kill();
                    let _ = child.wait();
                })
                .map_err(|error| format!("`{command}` could not be run: {error}"))
        });
        overlays.degraded(&degradations);

        let notice = overlays
            .notices()
            .first()
            .ok_or("a failed start produced no notice")?;
        assert_eq!(notice.kind(), NoticeKind::Degraded);
        assert_eq!(
            notice.to_string(),
            format!(
                "skill `triage` is degraded: server `obsidian` did not start: {}",
                degradations.entries()[0].reason()
            )
        );
        assert!(
            notice
                .to_string()
                .contains("`replen-no-such-mcp-server` could not be run"),
            "the notice did not carry the launch's reason: {notice}"
        );
        Ok(())
    }
}
