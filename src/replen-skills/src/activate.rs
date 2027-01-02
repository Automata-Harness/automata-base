//! Activation, and the three levels a skill is disclosed at.
//!
//! A hundred installed skills must cost a hundred short lines, not a hundred
//! documents. So a skill is read in three levels:
//!
//! 1. **Catalog.** [`LevelOne`] borrows the installed [`Skill`] and exposes its
//!    name, category and description. That is the whole always-present view,
//!    about a hundred tokens per skill (`SPEC.md` section 6, mechanism 12).
//!    [`CatalogView`] is the same view over the one installed [`Catalog`];
//!    nothing here discovers a second catalog.
//! 2. **Instructions.** [`Activations::activate`] marks one skill active, and
//!    only then does [`Activations::body`] answer with its `instructions`. A
//!    deactivation removes it, so the body is no longer part of the prompt. The
//!    budget is the context compiler's
//!    (`crates/replen-context/src/skills.rs`); this module decides what is in it,
//!    and the test asserts the body's tokens leave with it.
//! 3. **Resources.** [`resources`] lists the files under the skill's
//!    `references/` and `assets/` directories, as paths. It reads no file: the
//!    prompt names each one as `skill:<name>/references/<file>` or
//!    `skill:<name>/assets/<file>`, and the model reads it through `ai.fs` when
//!    it needs it, which is what makes a large reference free until it is asked
//!    for. `ai.fs` resolves the spec against the skill's own root, so a global
//!    skill outside the workspace is readable without widening the workspace.
//!    Only those two directories are exposed, and only for a read, so
//!    ADR-0004's "no arbitrary data directory" still holds. A kind directory
//!    that is a symlink is [`ResourceError::MalformedKind`] and lists nothing,
//!    so the prompt never names a path `ai.fs` would refuse. The walk also
//!    leaves out a file whose inode has a second name: `ai.fs.read` refuses a
//!    hardlink through `crate::replen_permissions::PathResource::require_single_name`,
//!    so naming one would hand the model a path the read rejects. See
//!    `docs/skills.md`, "Level 3".
//!
//! # Triggers
//!
//! [`Activations::matching`] reports which installed skills a [`Task`] asks
//! for, and why:
//!
//! | trigger | how it arrives |
//! |---|---|
//! | [`Trigger::SlashCommand`] | `/skill <name>` in the task text |
//! | [`Trigger::TaskItem`] | the item's `skills:` field, or the task naming the skill |
//! | [`Trigger::Description`] | an `auto` skill whose triggers or description match |
//! | [`Trigger::Manual`] | `ai.skills.activate`, routed to [`Activations::activate`] |
//!
//! An `auto` skill is offered by description; a `manual` skill is matched only
//! by an explicit request - the slash command, the task item, or the manual
//! call. The Python bridge that declares `ai.skills.activate` is not in this
//! crate: [`ACTIVATE_VERB`] is the verb it carries, and the library call behind
//! it is [`Activations::activate`] with [`Trigger::Manual`]. Wiring the verb
//! belongs to the bridge (`crates/replen-cli/src/capability.rs`), and the turn
//! loop that carries the active set is `crates/replen-daemon/src/turn.rs`; both
//! are S5.3b, not this crate.
//!
//! # One line each, and no body in the line
//!
//! [`LevelOne::line`] flattens every field, so a description cannot smuggle a
//! second entry into the catalog. There is no field for `instructions` on
//! [`LevelOne`], which is the structural reason a caller holding a whole
//! [`Skill`] cannot pass the body to the catalog by accident.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_skills::catalog::Catalog;
use crate::replen_skills::schema::{Activation, Skill, SkillName};

/// The bridge verb a manual activation arrives on.
///
/// The capability bridge declares the verb; this crate only names it and
/// answers the library call behind it, because the bridge's crate is outside
/// this item's scope.
pub const ACTIVATE_VERB: &str = "skills.activate";

/// The directory a skill's prose references live under.
pub const REFERENCES_DIR: &str = "references";

/// The directory a skill's assets live under.
pub const ASSETS_DIR: &str = "assets";

/// How many content words a task must share with a description before it
/// counts as a description match.
///
/// Two rather than one: a single shared word is how "the build failed" matches
/// half the catalog. The words are filtered of short and stop words first, so a
/// match is two words the description and the task both use as content.
const DESCRIPTION_MATCH_WORDS: usize = 2;

/// The words a match ignores, because every description uses them.
const STOP_WORDS: [&str; 31] = [
    "about", "after", "and", "any", "are", "before", "but", "can", "for", "from", "has", "how",
    "into", "its", "not", "only", "over", "the", "than", "that", "them", "then", "there", "these",
    "they", "this", "use", "when", "where", "with", "you",
];

/// Which level-3 directory a resource lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceKind {
    /// Prose, examples and checklists under `references/`.
    References,
    /// Templates and other data files under `assets/`.
    Assets,
}

impl ResourceKind {
    /// The directory's name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::References => REFERENCES_DIR,
            Self::Assets => ASSETS_DIR,
        }
    }

    /// The two directories, in a fixed order.
    const fn all() -> [Self; 2] {
        [Self::References, Self::Assets]
    }
}

/// One file a skill discloses at level 3.
///
/// The type carries a path and no bytes: a resource is read on demand through
/// `ai.fs`, never copied into the prompt or onto disk by activation. The path
/// the prompt names is `skill:<name>/<relative>`; the daemon builds it with
/// `crate::replen_tools::fs::skill_spec` and `ai.fs` resolves that spec against the
/// skill's own root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    kind: ResourceKind,
    relative: PathBuf,
    path: PathBuf,
}

impl Resource {
    /// Which of the two directories holds it.
    #[must_use]
    pub const fn kind(&self) -> ResourceKind {
        self.kind
    }

    /// The path relative to the skill directory, which the prompt names after
    /// the skill: `skill:<name>/references/guide.md`.
    #[must_use]
    pub fn relative(&self) -> &Path {
        &self.relative
    }

    /// The canonical path on disk, which is what `ai.fs` resolves the named
    /// `skill:` spec to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Why a skill's level-3 resources could not be listed.
#[derive(Debug)]
pub enum ResourceError {
    /// A directory or a file could not be read.
    Read {
        /// The path.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// A resource resolves outside the `references/` or `assets/` directory it
    /// is declared under.
    ///
    /// A symlink is the way this happens: the skill directory may be inside the
    /// workspace, but `references/link` pointing at `/etc/passwd` is not a
    /// reference. The refusal is an error rather than a silent skip, because a
    /// skipped escape is a listing that disagrees with the tree.
    Escape {
        /// The path that escaped.
        path: PathBuf,
    },
    /// A kind directory is a symlink, or otherwise does not resolve to exactly
    /// `<skill directory>/<kind>`.
    ///
    /// This is malformed rather than merely empty. `references/` linked to the
    /// skill directory itself would make the walk name `SKILL.toml` as a
    /// reference, and the prompt would name a `skill:` path `ai.fs` refuses; a
    /// kind directory exists only as that directory, never through a link.
    MalformedKind {
        /// The path declared under the skill directory.
        path: PathBuf,
        /// The kind directory's name: `references` or `assets`.
        kind: &'static str,
    },
}

impl fmt::Display for ResourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => write!(
                formatter,
                "the resource directory {} could not be read: {source}",
                path.display()
            ),
            Self::Escape { path } => write!(
                formatter,
                "the resource {} resolves outside its skill's `{REFERENCES_DIR}/` or \
                 `{ASSETS_DIR}/` directory",
                path.display()
            ),
            Self::MalformedKind { path, kind } => write!(
                formatter,
                "the level-3 directory {} does not resolve to exactly `{kind}/` under the \
                 skill's directory; the `{kind}/` directory may not be a symlink",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ResourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Escape { .. } | Self::MalformedKind { .. } => None,
        }
    }
}

/// List the files under a skill's `references/` and `assets/`, sorted.
///
/// A directory that is not there is empty, not an error: most skills have no
/// level-3 material. A file that resolves outside its directory is
/// [`ResourceError::Escape`], a kind directory that is a symlink or resolves to
/// anything but `<skill directory>/<kind>` is
/// [`ResourceError::MalformedKind`], and an unreadable directory is
/// [`ResourceError::Read`]. A file whose inode has a second name is skipped:
/// `crate::replen_permissions::PathResource::require_single_name` makes `ai.fs.read`
/// refuse it, and a path the prompt names has to be one the read answers.
/// Nothing is copied and nothing is parsed.
///
/// # Errors
///
/// [`ResourceError::Read`] when a directory listed cannot be read,
/// [`ResourceError::Escape`] when a resource is a symlink that resolves outside
/// its `references/` or `assets/` directory, and
/// [`ResourceError::MalformedKind`] when the kind directory itself is not
/// exactly `<skill directory>/<kind>`.
pub fn resources(skill: &Skill) -> Result<Vec<Resource>, ResourceError> {
    let directory = skill.directory();
    let root = fs::canonicalize(directory).map_err(|source| ResourceError::Read {
        path: directory.to_path_buf(),
        source,
    })?;

    let mut out = Vec::new();
    for kind in ResourceKind::all() {
        let path = directory.join(kind.as_str());
        if !path.is_dir() {
            continue;
        }
        let kind_root = fs::canonicalize(&path).map_err(|source| ResourceError::Read {
            path: path.clone(),
            source,
        })?;
        // The kind directory is its name, not a link to somewhere else. A link
        // to the skill root would otherwise make `strip_prefix(root)` name
        // `SKILL.toml` as a reference, and the prompt would name a `skill:` path
        // `ai.fs` refuses. Equality is on the canonical parent plus the kind
        // name, so a real directory passed through the skill directory's own
        // symlink still compares equal after both are canonicalized.
        if kind_root != root.join(kind.as_str()) {
            return Err(ResourceError::MalformedKind {
                path,
                kind: kind.as_str(),
            });
        }
        let mut visited = BTreeSet::new();
        visited.insert(kind_root.clone());
        walk(&root, &kind_root, kind, &mut visited, &mut out)?;
    }
    out.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(out)
}

/// Walk one resource directory, refusing every file that escapes it.
fn walk(
    root: &Path,
    directory: &Path,
    kind: ResourceKind,
    visited: &mut BTreeSet<PathBuf>,
    out: &mut Vec<Resource>,
) -> Result<(), ResourceError> {
    let entries = fs::read_dir(directory).map_err(|source| ResourceError::Read {
        path: directory.to_path_buf(),
        source,
    })?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ResourceError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        paths.push(entry.path());
    }
    paths.sort();

    for path in paths {
        let resolved = fs::canonicalize(&path).map_err(|source| ResourceError::Read {
            path: path.clone(),
            source,
        })?;
        if !resolved.starts_with(directory) {
            return Err(ResourceError::Escape { path });
        }
        let metadata = fs::metadata(&resolved).map_err(|source| ResourceError::Read {
            path: path.clone(),
            source,
        })?;
        if metadata.is_dir() {
            // A symlink back to a directory already walked would otherwise
            // recurse forever; a set of canonical directories ends that.
            if visited.insert(resolved.clone()) {
                walk(root, &resolved, kind, visited, out)?;
            }
        } else if metadata.is_file() {
            // A file with a second name is skipped, not named: `ai.fs.read`
            // refuses it through `require_single_name`, so listing it would
            // put a path in the prompt that the read cannot answer. Skipping
            // leaves the rest of the directory disclosed, which a refusal of
            // the whole skill would not.
            if link_count(&metadata) > 1 {
                continue;
            }
            let relative = resolved
                .strip_prefix(root)
                .map_err(|_| ResourceError::Escape { path: path.clone() })?
                .to_path_buf();
            out.push(Resource {
                kind,
                relative,
                path: resolved,
            });
        }
    }
    Ok(())
}

/// The number of directory entries that name `metadata`'s inode.
///
/// `crate::replen_permissions::PathResource::require_single_name` is the rule of record:
/// `ai.fs.read`, `fs.write` and `fs.edit` refuse a regular file with more than
/// one name, because a rule matches a name and a hardlink is a second name for
/// the same bytes. `replen-skills` does not depend on `replen-permissions`, so the
/// count is read here to keep the disclosure in step with the refusal; both
/// sides read the same Unix `nlink`, and a platform without it answers one, as
/// that crate does. A change to the rule belongs in that crate first.
#[cfg(unix)]
fn link_count(metadata: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;

    metadata.nlink()
}

/// The number of directory entries that name an inode, where the platform
/// keeps one.
#[cfg(not(unix))]
fn link_count(_metadata: &fs::Metadata) -> u64 {
    1
}

/// Why a skill cannot be activated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivationError {
    /// No installed skill has the name.
    Unknown {
        /// The name the caller asked for.
        name: String,
    },
}

impl fmt::Display for ActivationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { name } => write!(formatter, "`{name}` is not an installed skill"),
        }
    }
}

impl std::error::Error for ActivationError {}

/// What asked for a skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// The task's description or one of the skill's triggers matched.
    Description,
    /// An explicit `/skill <name>` command.
    SlashCommand,
    /// The task item's `skills:` field, or the task naming the skill.
    TaskItem,
    /// A manual `ai.skills.activate`.
    Manual,
}

impl Trigger {
    /// The word a notice or an event uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Description => "description",
            Self::SlashCommand => "slash",
            Self::TaskItem => "task-item",
            Self::Manual => "manual",
        }
    }
}

/// What the agent is working on, as activation sees it.
///
/// `text` is the item's prose; `named` is its `skills:` field, already split
/// into names. The explicit `/skill <name>` command is parsed out of the text
/// when the task is built, so every trigger is a property of one value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Task {
    text: String,
    lower: String,
    words: Vec<String>,
    named: Vec<String>,
    explicit: Option<String>,
}

impl Task {
    /// A task from its prose.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let lower = text.to_lowercase();
        let words = content_words(&lower);
        let explicit = explicit_skill(&lower);
        Self {
            text,
            lower,
            words,
            named: Vec::new(),
            explicit,
        }
    }

    /// The same task with one name from its item's `skills:` field.
    #[must_use]
    pub fn with_named(mut self, name: impl AsRef<str>) -> Self {
        let name = name.as_ref().to_ascii_lowercase();
        if !self.named.contains(&name) {
            self.named.push(name);
        }
        self
    }

    /// The same task with every name from its item's `skills:` field.
    #[must_use]
    pub fn with_named_skills<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for name in names {
            self = self.with_named(name);
        }
        self
    }

    /// The prose.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The name an explicit `/skill` command named, when there was one.
    #[must_use]
    pub fn explicit(&self) -> Option<&str> {
        self.explicit.as_deref()
    }

    /// The names the item's `skills:` field declared.
    #[must_use]
    pub fn named(&self) -> &[String] {
        &self.named
    }

    /// Whether the prose names a skill at a word boundary.
    fn names(&self, name: &str) -> bool {
        let mut from = 0;
        while let Some(offset) = self.lower[from..].find(name) {
            let start = from + offset;
            let end = start + name.len();
            let before = self.lower[..start].chars().next_back();
            let after = self.lower[end..].chars().next();
            let left = before.is_none_or(|character| !wordish(character));
            let right = after.is_none_or(|character| !wordish(character));
            if left && right {
                return true;
            }
            from = end;
        }
        false
    }

    /// Whether an `auto` skill's triggers or description match the prose.
    fn matches_description(&self, skill: &Skill) -> bool {
        if skill.activation() != Activation::Auto {
            return false;
        }
        for trigger in skill.triggers() {
            let words = content_words(&trigger.to_lowercase());
            if !words.is_empty() && words.iter().all(|word| self.words.contains(word)) {
                return true;
            }
        }
        let description = content_words(&skill.description().to_lowercase());
        let shared = description
            .iter()
            .filter(|word| word.len() > 3 && self.words.contains(word))
            .count();
        shared >= DESCRIPTION_MATCH_WORDS
    }
}

/// One skill a task asked for, and the trigger that said so.
#[derive(Clone, Copy, Debug)]
pub struct TriggerMatch<'a> {
    skill: &'a Skill,
    trigger: Trigger,
}

impl<'a> TriggerMatch<'a> {
    /// The skill.
    #[must_use]
    pub const fn skill(&self) -> &'a Skill {
        self.skill
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &'a str {
        self.skill.name().as_str()
    }

    /// What matched.
    #[must_use]
    pub const fn trigger(&self) -> Trigger {
        self.trigger
    }
}

/// The level-1 view of one installed skill.
///
/// It borrows the [`Skill`] and exposes only the metadata fields. There is
/// deliberately no accessor for `instructions`: the whole point of level 1 is
/// that the body is not reachable from it.
#[derive(Clone, Copy, Debug)]
pub struct LevelOne<'a> {
    skill: &'a Skill,
}

impl<'a> LevelOne<'a> {
    /// The level-1 view of one skill.
    #[must_use]
    pub const fn new(skill: &'a Skill) -> Self {
        Self { skill }
    }

    /// The name the model activates it by.
    #[must_use]
    pub fn name(&self) -> &'a str {
        self.skill.name().as_str()
    }

    /// The catalog grouping.
    #[must_use]
    pub fn category(&self) -> &'a str {
        self.skill.category()
    }

    /// The one sentence that says what it is for.
    #[must_use]
    pub fn description(&self) -> &'a str {
        self.skill.description()
    }

    /// The whole catalog line: name, category and description, flattened.
    ///
    /// The line is what the prompt carries until the skill activates, so it is
    /// one line by construction and costs roughly a hundred tokens at the
    /// description bound.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "skill {} [{}]: {}",
            self.name(),
            self.category(),
            one_line(self.description())
        )
    }
}

/// The level-1 view of every installed skill, in name order.
#[derive(Clone, Debug)]
pub struct CatalogView<'a> {
    entries: Vec<LevelOne<'a>>,
}

impl<'a> CatalogView<'a> {
    /// The level-1 view of one catalog.
    ///
    /// The order is [`Catalog::list`]'s, which is the installed names sorted, so
    /// the view is deterministic without a second sort here.
    #[must_use]
    pub fn new(catalog: &'a Catalog) -> Self {
        Self {
            entries: catalog.list().into_iter().map(LevelOne::new).collect(),
        }
    }

    /// The entries, in name order.
    #[must_use]
    pub fn entries(&self) -> &[LevelOne<'a>] {
        &self.entries
    }

    /// One line per entry.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.entries.iter().map(LevelOne::line).collect()
    }

    /// Every line, joined the way a section is rendered.
    #[must_use]
    pub fn text(&self) -> String {
        self.lines().join("\n")
    }

    /// How many skills the catalog holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the catalog is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Which skills are active, and the one catalog they come from.
///
/// The manager never copies a skill. It holds a borrow of the catalog and the
/// names of the active set, so the level-2 body a caller reads is the parsed
/// `SKILL.toml`'s own `instructions` and not a second copy that could drift.
#[derive(Debug)]
pub struct Activations<'a> {
    catalog: &'a Catalog,
    active: BTreeMap<SkillName, Trigger>,
}

impl<'a> Activations<'a> {
    /// No active skill, over the one installed catalog.
    #[must_use]
    pub const fn new(catalog: &'a Catalog) -> Self {
        Self {
            catalog,
            active: BTreeMap::new(),
        }
    }

    /// The level-1 view, which does not depend on what is active.
    #[must_use]
    pub fn catalog(&self) -> CatalogView<'a> {
        CatalogView::new(self.catalog)
    }

    /// The skills a task asks for, in catalog name order.
    ///
    /// This does not change the active set; [`Self::activate_matching`] does.
    /// The strongest applicable trigger is the first one that matches: an
    /// explicit command beats a task item, and a task item beats a description.
    #[must_use]
    pub fn matching(&self, task: &Task) -> Vec<TriggerMatch<'a>> {
        let mut matches = Vec::new();
        for skill in self.catalog.list() {
            if let Some(trigger) = trigger_for(skill, task) {
                matches.push(TriggerMatch { skill, trigger });
            }
        }
        matches
    }

    /// Activate every skill a task asks for, returning the ones that were not
    /// already active.
    pub fn activate_matching(&mut self, task: &Task) -> Vec<(&'a Skill, Trigger)> {
        let matches = self.matching(task);
        let mut activated = Vec::new();
        for hit in matches {
            let name = hit.skill.name().clone();
            if let Entry::Vacant(slot) = self.active.entry(name) {
                slot.insert(hit.trigger);
                activated.push((hit.skill, hit.trigger));
            }
        }
        activated
    }

    /// Activate one skill and return it.
    ///
    /// An already-active skill is not an error: the call is idempotent and the
    /// trigger is replaced with the one the caller just supplied. The manual
    /// `ai.skills.activate` route is this call with [`Trigger::Manual`].
    ///
    /// # Errors
    ///
    /// [`ActivationError::Unknown`] when no installed skill has the name.
    pub fn activate(&mut self, name: &str, trigger: Trigger) -> Result<&'a Skill, ActivationError> {
        let catalog: &'a Catalog = self.catalog;
        let Some(skill) = catalog.show(name) else {
            return Err(ActivationError::Unknown {
                name: name.to_owned(),
            });
        };
        self.active.insert(skill.name().clone(), trigger);
        Ok(skill)
    }

    /// The full instructions of one active skill, or `None` when it is not
    /// active.
    ///
    /// This is the only accessor that answers with a level-2 body, and it is
    /// empty until [`Self::activate`] was called.
    #[must_use]
    pub fn body(&self, name: &str) -> Option<&'a str> {
        if !self.active.contains_key(name) {
            return None;
        }
        let catalog: &'a Catalog = self.catalog;
        catalog.show(name).map(Skill::instructions)
    }

    /// The active skills, in name order.
    #[must_use]
    pub fn active(&self) -> Vec<&'a Skill> {
        let catalog: &'a Catalog = self.catalog;
        self.active
            .keys()
            .filter_map(|name| catalog.show(name.as_str()))
            .collect()
    }

    /// Each active skill's name and full instructions, in name order.
    #[must_use]
    pub fn active_bodies(&self) -> Vec<(&'a str, &'a str)> {
        let catalog: &'a Catalog = self.catalog;
        self.active
            .keys()
            .filter_map(|name| {
                catalog
                    .show(name.as_str())
                    .map(|skill| (skill.name().as_str(), skill.instructions()))
            })
            .collect()
    }

    /// Whether a skill is active.
    #[must_use]
    pub fn is_active(&self, name: &str) -> bool {
        self.active.contains_key(name)
    }

    /// Deactivate one skill, freeing its level-2 body.
    ///
    /// Returns whether it was active.
    pub fn deactivate(&mut self, name: &str) -> bool {
        self.active.remove(name).is_some()
    }
}

/// The trigger that applies to one skill, strongest first.
fn trigger_for(skill: &Skill, task: &Task) -> Option<Trigger> {
    let name = skill.name().as_str();
    if task.explicit.as_deref() == Some(name) {
        return Some(Trigger::SlashCommand);
    }
    if task.named.iter().any(|named| named == name) || task.names(name) {
        return Some(Trigger::TaskItem);
    }
    task.matches_description(skill)
        .then_some(Trigger::Description)
}

/// Whether a character can be part of a skill name in prose.
fn wordish(character: char) -> bool {
    character.is_alphanumeric() || character == '-' || character == '_'
}

/// The content words of a lowercased text, deduplicated and sorted.
///
/// Short words are kept: a skill name may be `git`, and a trigger may be `rg`.
/// The length test belongs to the description overlap, where a two-letter word
/// is noise, not here.
fn content_words(text: &str) -> Vec<String> {
    let mut words = BTreeSet::new();
    for word in text.split(|character: char| !character.is_alphanumeric()) {
        if !word.is_empty() && !STOP_WORDS.contains(&word) {
            words.insert(word);
        }
    }
    words.into_iter().map(str::to_owned).collect()
}

/// The name after an explicit `/skill` token, when the text has one.
fn explicit_skill(text: &str) -> Option<String> {
    let mut tokens = text.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == "/skill" {
            let candidate = tokens.next()?;
            let name = candidate.trim_matches(|character: char| {
                !(character.is_ascii_alphanumeric() || character == '-')
            });
            if !name.is_empty() {
                return Some(name.to_owned());
            }
        }
    }
    None
}

/// Flatten text to one line.
fn one_line(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_skills::catalog::Layers;

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A fresh directory for one test, removed when the test ends.
    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    /// A manifest with the activation, category, triggers and body a test chose.
    fn manifest(
        name: &str,
        category: &str,
        activation: &str,
        triggers: &[&str],
        instructions: &str,
    ) -> String {
        let triggers = triggers
            .iter()
            .map(|trigger| format!("\"{trigger}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"Exercise activation for {name}.\"\n\
             category = \"{category}\"\n\
             visibility = \"internal\"\n\
             activation = \"{activation}\"\n\
             triggers = [{triggers}]\n\
             instructions = \"\"\"\n\
             {instructions}\n\
             \"\"\"\n"
        )
    }

    /// Write `<root>/<name>/SKILL.toml`.
    fn write_skill(root: &Path, name: &str, body: &str) -> TestResult {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(
            directory.join(crate::replen_skills::manifest::MANIFEST),
            body,
        )?;
        Ok(())
    }

    /// Write one more file inside a skill directory.
    fn write_file(root: &Path, name: &str, file: &str, text: &str) -> TestResult {
        let directory = root.join(name);
        if let Some(parent) = directory.join(file).parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(directory.join(file), text)?;
        Ok(())
    }

    /// The catalog of one fixture root, with no global layer.
    fn load(root: &Path) -> Result<Catalog, Box<dyn std::error::Error>> {
        Ok(Catalog::load(&Layers::new().with_workspace(root))?)
    }

    /// The four-bytes-per-token pre-flight bound `replen-context::ByteMeter` uses.
    ///
    /// Repeated in the test rather than imported: `replen-skills` does not depend
    /// on the compiler, and the assertion is about the body's tokens leaving the
    /// prompt, not about the compiler's arithmetic.
    fn tokens(text: &str) -> usize {
        text.lines().map(|line| (line.len() + 1).div_ceil(4)).sum()
    }

    /// The tokens of every active body.
    fn active_body_tokens(activations: &Activations<'_>) -> usize {
        activations
            .active_bodies()
            .iter()
            .map(|(_, body)| tokens(body))
            .sum()
    }

    #[test]
    fn activation_catalog_carries_metadata_and_not_the_body() -> TestResult {
        let dir = temp_dir("activation-metadata");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest(
                "alpha",
                "build",
                "auto",
                &["build failed"],
                "The body is the build triage procedure.\nIt is never in the catalog.",
            ),
        )?;
        let catalog = load(&root)?;

        let view = CatalogView::new(&catalog);
        assert_eq!(view.len(), 1);
        let entry = &view.entries()[0];
        assert_eq!(entry.name(), "alpha");
        assert_eq!(entry.category(), "build");
        assert_eq!(entry.description(), "Exercise activation for alpha.");
        assert_eq!(
            entry.line(),
            "skill alpha [build]: Exercise activation for alpha."
        );

        let text = view.text();
        assert!(!text.contains("build triage procedure"), "{text}");
        assert!(!text.contains("never in the catalog"), "{text}");
        assert_eq!(text.lines().count(), 1, "an entry took a second line");
        Ok(())
    }

    #[test]
    fn activation_loads_exactly_one_body() -> TestResult {
        let dir = temp_dir("activation-one-body");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "auto", &["build failed"], "Alpha body."),
        )?;
        write_skill(
            &root,
            "beta",
            &manifest("beta", "review", "auto", &["review the diff"], "Beta body."),
        )?;
        let catalog = load(&root)?;

        let mut activations = Activations::new(&catalog);
        assert_eq!(activations.body("alpha"), None);
        let skill = activations.activate("alpha", Trigger::Manual)?;
        assert_eq!(skill.instructions().trim(), "Alpha body.");
        assert_eq!(
            activations.body("alpha").map(str::trim),
            Some("Alpha body.")
        );
        assert_eq!(
            activations.body("beta"),
            None,
            "an unactivated skill exposed its body"
        );
        assert_eq!(activations.active_bodies().len(), 1);
        assert_eq!(activations.active_bodies()[0].0, "alpha");
        Ok(())
    }

    #[test]
    fn activation_deactivation_frees_the_body_budget() -> TestResult {
        let dir = temp_dir("activation-free");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest(
                "alpha",
                "build",
                "auto",
                &["build failed"],
                "First instruction line.\nSecond instruction line with more words.\nThird line.",
            ),
        )?;
        let catalog = load(&root)?;
        let skill = catalog.show("alpha").ok_or("the skill must install")?;

        let mut activations = Activations::new(&catalog);
        let catalog_tokens = tokens(&activations.catalog().text());
        let before = catalog_tokens + active_body_tokens(&activations);

        activations.activate("alpha", Trigger::Manual)?;
        let loaded = catalog_tokens + active_body_tokens(&activations);
        assert_eq!(loaded - before, tokens(skill.instructions()));

        assert!(activations.deactivate("alpha"));
        let after = catalog_tokens + active_body_tokens(&activations);
        assert_eq!(after, before, "deactivation left the body in the budget");
        assert!(!activations.deactivate("alpha"));
        Ok(())
    }

    #[test]
    fn activation_matches_an_explicit_slash_command() -> TestResult {
        let dir = temp_dir("activation-slash");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "manual", &[], "Alpha body."),
        )?;
        let catalog = load(&root)?;

        let task = Task::new("/skill alpha because the build failed");
        assert_eq!(task.explicit(), Some("alpha"));
        let activations = Activations::new(&catalog);
        let hits = activations.matching(&task);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].trigger(), Trigger::SlashCommand);
        assert_eq!(hits[0].name(), "alpha");
        Ok(())
    }

    #[test]
    fn activation_matches_a_task_item_naming_the_skill() -> TestResult {
        let dir = temp_dir("activation-task-item");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "manual", &[], "Alpha body."),
        )?;
        write_skill(
            &root,
            "beta",
            &manifest("beta", "review", "manual", &[], "Beta body."),
        )?;
        let catalog = load(&root)?;
        let activations = Activations::new(&catalog);

        // The item's own `skills:` field.
        let declared = Task::new("Run the evidence.").with_named_skills(["alpha"]);
        let hits = activations.matching(&declared);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].trigger(), Trigger::TaskItem);

        // Prose that names it.
        let prose = Task::new("please use alpha for this");
        let hits = activations.matching(&prose);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].trigger(), Trigger::TaskItem);
        assert_eq!(hits[0].name(), "alpha");

        // A word that merely contains the name is not a naming.
        let near = Task::new("please use alphabet soup");
        assert!(activations.matching(&near).is_empty());
        Ok(())
    }

    #[test]
    fn activation_matches_an_auto_description_and_skips_a_manual_skill() -> TestResult {
        let dir = temp_dir("activation-description");
        let root = dir.join("skills");
        write_skill(
            &root,
            "automatic",
            &manifest(
                "automatic",
                "build",
                "auto",
                &["build failed", "triage the log"],
                "Automatic body.",
            ),
        )?;
        write_skill(
            &root,
            "handmade",
            &manifest(
                "handmade",
                "build",
                "manual",
                &["build failed", "triage the log"],
                "Manual body.",
            ),
        )?;
        let catalog = load(&root)?;
        let activations = Activations::new(&catalog);

        let task = Task::new("the build failed on the release branch");
        let hits = activations.matching(&task);
        assert_eq!(hits.len(), 1, "a manual skill was offered: {hits:?}");
        assert_eq!(hits[0].name(), "automatic");
        assert_eq!(hits[0].trigger(), Trigger::Description);
        assert_eq!(hits[0].trigger().as_str(), "description");
        Ok(())
    }

    #[test]
    fn activation_matches_a_short_trigger_word() -> TestResult {
        let dir = temp_dir("activation-short-trigger");
        let root = dir.join("skills");
        write_skill(
            &root,
            "ripgrep-like",
            &manifest(
                "ripgrep-like",
                "search",
                "auto",
                &["rg", "search the tree"],
                "Search body.",
            ),
        )?;
        let catalog = load(&root)?;
        let activations = Activations::new(&catalog);

        let hits = activations.matching(&Task::new("use rg to search the tree"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].trigger(), Trigger::Description);
        Ok(())
    }

    #[test]
    fn activation_an_unknown_name_is_a_typed_refusal() -> TestResult {
        let dir = temp_dir("activation-unknown");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "manual", &[], "Alpha body."),
        )?;
        let catalog = load(&root)?;
        let mut activations = Activations::new(&catalog);

        match activations.activate("missing", Trigger::Manual) {
            Err(ActivationError::Unknown { name }) => {
                assert_eq!(name, "missing", "the refusal must name the name");
            }
            other => return Err(format!("expected `Unknown`, got {other:?}").into()),
        }
        assert!(activations.active().is_empty());
        assert_eq!(activations.body("missing"), None);
        Ok(())
    }

    #[test]
    fn activation_matching_does_not_activate_until_asked() -> TestResult {
        let dir = temp_dir("activation-apply");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "auto", &["build failed"], "Alpha body."),
        )?;
        let catalog = load(&root)?;
        let mut activations = Activations::new(&catalog);

        let task = Task::new("the build failed");
        assert_eq!(activations.matching(&task).len(), 1);
        assert!(!activations.is_active("alpha"));
        assert_eq!(activations.activate_matching(&task).len(), 1);
        assert!(activations.is_active("alpha"));
        assert!(activations.activate_matching(&task).is_empty());
        Ok(())
    }

    #[test]
    fn activation_resources_are_paths_and_nothing_is_copied() -> TestResult {
        let dir = temp_dir("activation-resources");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "auto", &["build failed"], "Alpha body."),
        )?;
        write_file(
            &root,
            "alpha",
            "references/guide.md",
            "REFERENCE BODY the prompt must not carry.",
        )?;
        write_file(&root, "alpha", "assets/template.txt", "ASSET BODY.")?;
        let catalog = load(&root)?;
        let skill = catalog.show("alpha").ok_or("the skill must install")?;

        let before = files_under(skill.directory())?;
        let resources = resources(skill)?;
        let after = files_under(skill.directory())?;
        assert_eq!(before, after, "listing resources copied a file");
        assert_eq!(resources.len(), 2);

        assert_eq!(resources[0].kind(), ResourceKind::Assets);
        assert_eq!(resources[0].relative(), Path::new("assets/template.txt"));
        assert_eq!(resources[1].kind(), ResourceKind::References);
        assert_eq!(resources[1].relative(), Path::new("references/guide.md"));
        assert!(resources[0].path().is_file());

        let mut activations = Activations::new(&catalog);
        activations.activate("alpha", Trigger::Manual)?;
        assert!(!activations.catalog().text().contains("REFERENCE BODY"));
        assert!(
            !activations
                .body("alpha")
                .unwrap_or_default()
                .contains("REFERENCE BODY")
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn activation_a_resource_symlink_may_not_escape() -> TestResult {
        use std::os::unix::fs::symlink;

        let dir = temp_dir("activation-resource-escape");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "auto", &["build failed"], "Alpha body."),
        )?;
        write_file(&root, "alpha", "references/keep.md", "kept")?;
        std::fs::write(dir.join("outside.txt"), "outside")?;
        symlink(
            dir.join("outside.txt"),
            root.join("alpha/references/link.md"),
        )?;
        let catalog = load(&root)?;
        let skill = catalog.show("alpha").ok_or("the skill must install")?;

        match resources(skill) {
            Err(ResourceError::Escape { path }) => {
                assert!(path.ends_with("references/link.md"), "{}", path.display());
            }
            other => return Err(format!("expected an escape refusal, got {other:?}").into()),
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn activation_a_symlinked_kind_directory_is_malformed() -> TestResult {
        use std::os::unix::fs::symlink;

        // A kind directory must be exactly `<skill>/<kind>`. Linked to the
        // skill directory itself, `strip_prefix(root)` would name `SKILL.toml`
        // as a reference and the prompt would name a path `ai.fs` refuses.
        for (name, kind) in [("alpha", REFERENCES_DIR), ("beta", ASSETS_DIR)] {
            let dir = temp_dir(&format!("activation-kind-symlink-{kind}"));
            let root = dir.join("skills");
            write_skill(
                &root,
                name,
                &manifest(name, "build", "auto", &["build failed"], "Alpha body."),
            )?;
            symlink(root.join(name), root.join(name).join(kind))?;
            let catalog = load(&root)?;
            let skill = catalog.show(name).ok_or("the skill must install")?;

            match resources(skill) {
                Err(ResourceError::MalformedKind { path, kind: got }) => {
                    println!(
                        "{}",
                        ResourceError::MalformedKind {
                            path: path.clone(),
                            kind: got
                        }
                    );
                    assert!(path.ends_with(kind), "{}", path.display());
                    assert_eq!(got, kind);
                }
                other => {
                    return Err(format!("expected a malformed-kind refusal, got {other:?}").into());
                }
            }
        }
        Ok(())
    }

    /// A resource with a second hardlink name is not named.
    ///
    /// `ai.fs.read` refuses a regular file whose inode has another name
    /// (`crate::replen_permissions::PathResource::require_single_name`), so a listing
    /// that named one would hand the prompt a path the read rejects. The walk
    /// skips both names of the inode and keeps the rest of the directory.
    #[cfg(unix)]
    #[test]
    fn activation_a_hardlinked_resource_is_not_named() -> TestResult {
        use std::os::unix::fs::MetadataExt;

        let dir = temp_dir("activation-hardlinked-resource");
        let root = dir.join("skills");
        write_skill(
            &root,
            "alpha",
            &manifest("alpha", "build", "auto", &["build failed"], "Alpha body."),
        )?;
        write_file(&root, "alpha", "references/plain.md", "PLAIN")?;
        write_file(&root, "alpha", "references/guide.md", "GUIDE")?;
        std::fs::hard_link(
            root.join("alpha/references/guide.md"),
            root.join("alpha/references/alias.md"),
        )?;
        assert_eq!(
            std::fs::metadata(root.join("alpha/references/guide.md"))?.nlink(),
            2,
            "the fixture is not a hardlink"
        );
        let catalog = load(&root)?;
        let skill = catalog.show("alpha").ok_or("the skill must install")?;

        let listed = resources(skill)?;
        let named: Vec<&Path> = listed.iter().map(Resource::relative).collect();
        assert_eq!(
            named,
            vec![Path::new("references/plain.md")],
            "a resource with a second name was named: {named:?}"
        );
        Ok(())
    }

    /// Every file under `root`, recursively, for the no-copy assertion.
    fn files_under(root: &Path) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
        let mut files = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(&directory)? {
                let path = entry?.path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        files.sort();
        Ok(files)
    }
}
