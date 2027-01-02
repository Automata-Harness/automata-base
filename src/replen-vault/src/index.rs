//! The note index: every note as a row, its links as edges, its tags as
//! labels.
//!
//! # What the index is, and what it is not
//!
//! The vault is the source of truth and the index is derived and disposable
//! (ADR-0006). [`NoteIndex`] is that derived thing: it reads each note once,
//! records what the note says in a shape a query can use, and hands the whole
//! thing to the graph as one [`Snapshot`]. Deleting `.replen/index/` costs a
//! rebuild, and a rebuild is the same call over the same files - which is why
//! [`NoteIndex::write`] and [`NoteIndex::rebuild`] share one insert path, the
//! graph's.
//!
//! **Nothing here writes a note.** A note is read through [`Vault::read`], and
//! the only writer in this crate is still [`crate::replen_vault::Note::write_normalized`]. An
//! index that recorded its own opinion in a note - a hash, a timestamp, a
//! status - would turn prose into a merge conflict, so the derived facts live
//! in the index and the note keeps its bytes.
//!
//! # What a row holds
//!
//! | Field | Why it is indexed |
//! |---|---|
//! | path | the note's identity, and what a wikilink resolves to |
//! | title | frontmatter `title`, else the first heading, else the file name |
//! | frontmatter | the declared facts, as `key` and a canonical value text |
//! | headings | text, level, line and the anchor a `path#anchor` address names |
//! | body | the note's text after the frontmatter, which includes its headings |
//! | hash | the content hash of the bytes, so an unchanged note is skipped |
//! | mtime | carried, not compared: see below |
//! | visibility | the declared visibility, when it declares one |
//! | category | frontmatter `category`, as a slug, and nothing else |
//! | doc kind | frontmatter `doc_kind`, as a slug, and nothing else |
//!
//! A tag is not a field. `#category/kernel` becomes the label
//! `category/kernel` - the term a query matches - and leaves
//! [`IndexedNote::category`] at `None`, because a tag is prose and prose does
//! not declare a field. The declaration is the frontmatter; the tag is a
//! label.
//!
//! # What reaches the graph, and what stays in the row
//!
//! The graph's `notes` row has four columns - path, title, body, hash - so the
//! rest of what a row holds (the frontmatter pairs, the headings, the block
//! ids, the mtime) is the index's own knowledge, and it is what
//! [`NoteIndex::section`] and an incremental update answer from. The facts the
//! graph can carry as rows do go there: the note, its resolved links, and its
//! labels. The canonical dump therefore compares a note through its hash, which
//! is the content of the same bytes, rather than through a second copy of them.
//!
//! A link row's target is the note the link lands on. A link that lands nowhere
//! has no note to name, so it is stored as the note addressed it - `b#Nowhere`
//! for `[[b#Nowhere]]` - and not as the bare `b` its target field holds. The
//! bare form is byte-identical to a resolved `[[b]]`, and a row that cannot be
//! told apart from a good one has already lost the finding it was kept for.
//! What the row still cannot say is *why* it did not land; that answer is
//! [`NoteIndex::broken_links`], which carries the
//! [`crate::replen_vault::links::LinkProblem`].
//!
//! A row is a **target, not an occurrence**. The identity is
//! `(note, kind, target)`, so a note that writes `[[b]]` twice - in its
//! introduction and again in its conclusion, which is how documents are
//! written - writes one row. The occurrences are not lost: both stay in
//! [`NoteIndex::outgoing`] with their lines, and a [`Backlink`] carries the
//! line, because a line number is a fact about the written form and the written
//! form is the vault's. The batch deduplicates before it reaches the graph, so
//! a duplicate cannot make the write fail and the counts are rows the graph
//! holds. [`NoteIndex::batch`] states the decision from the writer's side.
//!
//! # Full text, and why `body` includes the headings
//!
//! The graph's `fts_notes` indexes the `title` and `body` columns and is kept
//! current by triggers. A heading is a line of the note's text, so `body` is
//! the note's text *after* the frontmatter - headings and all - and the full
//! text answer covers title, headings and body without a second table, a second
//! trigger set, or a schema migration this item does not own. A section is
//! still addressable on its own: [`NoteIndex::section`] answers a
//! [`SectionRef`] - `path#anchor` - from the heading rows.
//!
//! # An anchor is stable, until an earlier heading takes its number
//!
//! A heading's anchor is [`slug`] of its text, so it depends on nothing but the
//! text: an edit to a section's prose moves no anchor, and an edit that adds a
//! heading of a **new** text moves no anchor either, because a text's numbering
//! only counts headings of that same text.
//!
//! The exception is the one that costs a link. A repeated text is numbered in
//! document order - the second `# Notes` is `notes-1`, the third `notes-2` - so
//! adding an **earlier** heading whose text duplicates a later one renumbers the
//! later one. A note holding `# Notes` and then `## Notes` answers to `notes` and
//! `notes-1`; put a third `# Notes` above them and the `## Notes` section is now
//! `notes-2`. A `[[note#notes-1]]` written yesterday does not land on it today.
//!
//! This is a property of numbering duplicates by position, and it is not
//! fixable by looking harder at the text: two headings with the same text are
//! indistinguishable by text, so no rule keyed on the text can keep them apart
//! under an insertion. The stable anchor is an author-written block id
//! (`^notes`), which the note declares and the index never derives.
//!
//! What becomes of a link that named the old number depends on who took it. If
//! a heading still holds it, the link lands on **that** heading - the wrong
//! section, and nothing says so - and if none does, it is
//! [`crate::replen_vault::links::LinkProblem::NoSuchHeading`]. Neither is acceptable, and
//! that is why the answer is a block id rather than a cleverer slug rule.
//!
//! # The graph holds a label's name, never its status
//!
//! The graph's `labels` row is `(name, description)`: there is no status
//! column, so `proposed` and `canonical` are the same row to anything reading
//! the graph. [`NoteIndex::labels`] answers the status, from the vocabulary,
//! and it is the only answer to that question until `replen-graph` grows the
//! column - a schema change this item does not own.
//!
//! # mtime is carried and never compared
//!
//! A caller that wants to know whether a note changed asks the index for the
//! mtime it recorded and compares it with the file. It is deliberately **not**
//! part of what is written to the graph, and deliberately not part of any
//! canonical rendering: a timestamp in a dump makes two checkouts of the same
//! vault disagree, and the fact a rebuild has to reproduce is the note's
//! content, not when the file was last touched.
//!
//! # Tags become labels, and a tag is never canonical
//!
//! A tag is prose, so it is a proposal. `#category/kernel` names the term
//! `category/kernel`; `#fixtures` names `tag/fixtures`; a tag whose first
//! segment is not one of the registry's curated keys - and a tag that tries to
//! declare a core facet such as `#audience/public` - folds into `tag/`, in
//! [`crate::replen_labels::slugify`]'s spelling. The *status* of a label is the
//! registry's to say: a term the registry holds is what the registry says it
//! is, and a name the registry has never heard of is [`Status::Proposed`],
//! never canonical. A canonical term has a definition and two examples, and
//! only [`crate::replen_labels::Registry`] can grant that.
//!
//! # Incremental means one note, and the link table
//!
//! [`NoteIndex::update`] re-reads the notes it is told changed, replaces their
//! rows, and re-resolves the links **from the rows it already holds** - the
//! link table - rather than walking the vault again. A note that was not named
//! is not read: a vault holding a note this build cannot parse still updates
//! cleanly, as long as the malformed note is not the one that changed.
//!
//! # A third-party symbol is refused
//!
//! ADR-0010 decision 3: the vault documents this repository, the index
//! documents the world. A note's claim may point at a dependency by path and
//! may never restate its surface, so a claim naming a symbol of a crate this
//! workspace does not host is refused with
//! [`VaultError::ThirdPartySymbol`] rather than indexed: there is nothing here
//! to hash it against, and it would go stale silently.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::replen_graph::{
    Counts, Graph, GraphError, LabelOrigin, LabelSpec, NodeLabelSpec, NodeRef, NoteLink,
    NoteLinkKind, NoteSpec, Snapshot,
};
use crate::replen_labels::{Entry, Facet, Key, LabelError, Registry, Status, slugify};

use crate::replen_vault::error::{PathDefect, VaultError};
use crate::replen_vault::layout::{Vault, Visibility};
use crate::replen_vault::links::{
    Backlink, BrokenLink, HeadingRef, LinkGraph, LinkNote, LinkSite, Outgoing,
};
use crate::replen_vault::note::NotePath;
use crate::replen_vault::parse::slug::slug;
use crate::replen_vault::parse::{Block, Document, Entry as FrontmatterEntry, Value};

/// The label every note carries, because a note is what it is.
pub const KIND_LABEL: &str = "kind/note";

/// Whether a tag may name a term of the registry's curated layer.
///
/// A tag is prose and prose cannot declare a core facet: `#audience/public`
/// in a note is a tag about who may see it, not a declaration that the note is
/// public. The declaration is the frontmatter, and the folder is the rule.
fn is_curated_key(text: &str) -> bool {
    matches!(Key::parse(text), Ok(Key::Curated(_)))
}

/// The label a tag names.
///
/// `#category/kernel` is `category/kernel`; `#fixtures` is `tag/fixtures`;
/// `#nested/two` is `tag/nested-two`, because `nested` is not a key and the
/// spelling has to fold into one that a query can match.
#[must_use]
pub fn tag_label(tag: &str) -> Option<String> {
    if let Some((key, value)) = tag.split_once('/')
        && is_curated_key(key)
    {
        let value = slugify(value);
        if !value.is_empty() {
            return Some(format!("{key}/{value}"));
        }
    }
    let folded = slugify(tag);
    if folded.is_empty() {
        return None;
    }
    Some(format!("tag/{folded}"))
}

/// The root of a symbol target, when the target names a symbol at all.
///
/// A claim target is a path (`crates/replen-graph/src/model.rs`) or a symbol
/// (`replen-graph::Graph::open`). Only the second has a `::`, and only the second
/// can name something this workspace does not host.
#[must_use]
pub fn symbol_root(target: &str) -> Option<&str> {
    target
        .split_once("::")
        .map(|(root, _)| root)
        .filter(|root| !root.is_empty())
}

/// What the index needs to know and a note cannot supply.
///
/// Two facts, and both are the workspace's rather than the note's: the label
/// registry (what a tag means, and whether the vocabulary has curated it) and
/// the names of the code this workspace hosts (what a claim may name). An
/// empty vocabulary is a legitimate value - it says nothing is registered and
/// nothing is ours, which is exactly what a caller that has neither should
/// say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Vocabulary {
    registry: Registry,
    projects: BTreeSet<String>,
}

impl Vocabulary {
    /// A vocabulary that has declared nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A vocabulary whose registry is the one `path` declares.
    ///
    /// This is the call that wires the shipped registry: `.replen/labels.toml` is a
    /// registry file, and without it every label - `kind/note` included - is a
    /// proposal. Nothing here looks for that file on its own; a library that
    /// guessed at a workspace root would be guessing at a tree it was never
    /// told about, and the index would then depend on where it was run from.
    ///
    /// # Errors
    ///
    /// Returns [`VocabularyDefect::Read`] when the file cannot be read, and
    /// [`VocabularyDefect::Registry`] when it is not a registry file this build
    /// reads.
    pub fn from_registry_file(path: impl AsRef<Path>) -> Result<Self, VocabularyDefect> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| VocabularyDefect::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let registry = crate::replen_labels::format::load(&text).map_err(|source| {
            VocabularyDefect::Registry {
                path: path.to_path_buf(),
                source,
            }
        })?;
        Ok(Self::new().with_registry(registry))
    }

    /// The same vocabulary, with the registry the tags are read against.
    #[must_use]
    pub fn with_registry(mut self, registry: Registry) -> Self {
        self.registry = registry;
        self
    }

    /// The same vocabulary, with the projects this workspace hosts.
    #[must_use]
    pub fn with_projects<I, S>(mut self, projects: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.projects = projects.into_iter().map(Into::into).collect();
        self
    }

    /// The registry.
    #[must_use]
    pub const fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The projects this workspace hosts, in name order.
    pub fn projects(&self) -> impl Iterator<Item = &str> {
        self.projects.iter().map(String::as_str)
    }

    /// Whether `root` names code of this workspace.
    ///
    /// `crate`, `self` and `super` are Rust path keywords rather than crates,
    /// and a symbol written with one is a symbol of the file that wrote it.
    #[must_use]
    pub fn knows(&self, root: &str) -> bool {
        matches!(root, "crate" | "self" | "super") || self.projects.contains(root)
    }

    /// The registry's entry for a label name, when it has one.
    #[must_use]
    pub fn entry(&self, name: &str) -> Option<&Entry> {
        let (key, value) = name.split_once('/')?;
        let key = Key::parse(key).ok()?;
        let id = self.registry.lookup(key, value)?;
        self.registry.live(id).ok()
    }

    /// What the registry says about a label name.
    ///
    /// A name the registry has never heard of is [`Status::Proposed`]: the
    /// index can propose a term by reading a note, and only a curator can make
    /// one canonical.
    #[must_use]
    pub fn claim(&self, name: &str) -> LabelClaim {
        LabelClaim {
            name: name.to_owned(),
            status: self.entry(name).map_or(Status::Proposed, Entry::status),
        }
    }
}

/// Why a vocabulary could not be read from a registry file.
#[derive(Debug)]
pub enum VocabularyDefect {
    /// The registry file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The file is not a registry file this build reads.
    Registry {
        /// The file.
        path: PathBuf,
        /// The reader's reason, with the line it refused.
        source: LabelError,
    },
}

impl core::fmt::Display for VocabularyDefect {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Read { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Registry { path, source } => write!(formatter, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for VocabularyDefect {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Registry { source, .. } => Some(source),
        }
    }
}

/// A label the index would attach, and what the registry says it is worth.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LabelClaim {
    name: String,
    status: Status,
}

impl LabelClaim {
    /// The label's name, `key/value`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The registry's status for it, or `proposed` when the registry has never
    /// heard of it.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// Whether a human has curated this label.
    #[must_use]
    pub fn is_canonical(&self) -> bool {
        self.status == Status::Canonical
    }
}

impl core::fmt::Display for LabelClaim {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{} ({})", self.name, self.status)
    }
}

/// A note's claim that it describes something.
///
/// A claim whose target names a symbol of a crate this workspace does not host
/// is refused at index time (ADR-0010 decision 3), so a `Claim` that exists
/// names either a path in this repository or a symbol of one of its projects.
/// Compiling the claim against the code is `replen-coverage`'s work, not this
/// item's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    target: String,
    line: usize,
}

impl Claim {
    /// What the claim names.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The line the claim is declared on, 1-based.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }
}

/// One note, as the index holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedNote {
    path: NotePath,
    title: String,
    frontmatter: Vec<(String, String)>,
    headings: Vec<HeadingRef>,
    blocks: Vec<String>,
    links: Vec<LinkSite>,
    claims: Vec<Claim>,
    body: String,
    hash: String,
    modified: Option<SystemTime>,
    visibility: Option<Visibility>,
    folder_visibility: Option<Visibility>,
    category: Option<String>,
    doc_kind: Option<String>,
    labels: Vec<String>,
}

impl IndexedNote {
    /// The note's path, which is its identity.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// The note's title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The frontmatter as `key` and a canonical value text, in declaration
    /// order.
    #[must_use]
    pub fn frontmatter(&self) -> &[(String, String)] {
        &self.frontmatter
    }

    /// The headings, in document order, with their anchors.
    #[must_use]
    pub fn headings(&self) -> &[HeadingRef] {
        &self.headings
    }

    /// The block ids, in document order.
    #[must_use]
    pub fn blocks(&self) -> &[String] {
        &self.blocks
    }

    /// The wikilinks as written, in document order.
    #[must_use]
    pub fn links(&self) -> &[LinkSite] {
        &self.links
    }

    /// The claims the note declares.
    #[must_use]
    pub fn claims(&self) -> &[Claim] {
        &self.claims
    }

    /// The note's text after the frontmatter, headings included.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }

    /// The content hash of the note's bytes.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// When the file was last modified, when the platform says.
    #[must_use]
    pub const fn modified(&self) -> Option<SystemTime> {
        self.modified
    }

    /// The visibility the frontmatter declares, when it declares one.
    #[must_use]
    pub const fn visibility(&self) -> Option<Visibility> {
        self.visibility
    }

    /// The visibility the note's folder declares, when it is one of the three.
    ///
    /// Recorded beside the declared one and never reconciled with it: a
    /// disagreement is [`crate::replen_vault::VaultReport`]'s finding, and an index that
    /// picked a winner would be the second opinion the report exists to avoid.
    #[must_use]
    pub const fn folder_visibility(&self) -> Option<Visibility> {
        self.folder_visibility
    }

    /// The category, as a slug, when the note declares one.
    #[must_use]
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }

    /// The document kind, as a slug, when the note declares one.
    #[must_use]
    pub fn doc_kind(&self) -> Option<&str> {
        self.doc_kind.as_deref()
    }

    /// The label names the note carries, in the order the note declares them.
    #[must_use]
    pub fn labels(&self) -> &[String] {
        &self.labels
    }
}

/// What an incremental update did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Update {
    /// How many notes were read from disk: the changed ones, and no others.
    pub read: usize,
    /// How many notes the index holds afterwards.
    pub total: usize,
}

/// Why an address is not `path#anchor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionDefect {
    /// The part before the `#` is not a vault-relative note path.
    Path(PathDefect),
    /// The address names no anchor.
    NoAnchor,
}

impl core::fmt::Display for SectionDefect {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Path(defect) => write!(formatter, "{defect}"),
            Self::NoAnchor => formatter
                .write_str("a section address is `path#anchor`, and this one names no anchor"),
        }
    }
}

impl std::error::Error for SectionDefect {}

/// A section of a note: `public/guide/wikilinks.md#local-heading`.
///
/// The address is what a query or a client sends, so it is parsed rather than
/// guessed: the path half is a [`NotePath`] and the anchor half is matched
/// against the heading anchors the index holds, through [`slug`], so
/// `#What this is` and `#what-this-is` are the same section.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SectionRef {
    note: NotePath,
    anchor: String,
}

impl SectionRef {
    /// Parse `path#anchor`.
    ///
    /// # Errors
    ///
    /// Returns [`SectionDefect::Path`] when the path half is not a note path,
    /// and [`SectionDefect::NoAnchor`] when there is no `#` or nothing after
    /// it.
    pub fn parse(text: &str) -> Result<Self, SectionDefect> {
        let Some((path, anchor)) = text.split_once('#') else {
            return Err(SectionDefect::NoAnchor);
        };
        Self::of(NotePath::parse(path).map_err(SectionDefect::Path)?, anchor)
    }

    /// An address from its two halves.
    ///
    /// # Errors
    ///
    /// Returns [`SectionDefect::NoAnchor`] when the anchor is empty.
    pub fn of(note: NotePath, anchor: impl Into<String>) -> Result<Self, SectionDefect> {
        let anchor = anchor.into();
        if anchor.trim().is_empty() {
            return Err(SectionDefect::NoAnchor);
        }
        Ok(Self { note, anchor })
    }

    /// The note.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The anchor, as the address spelled it.
    #[must_use]
    pub fn anchor(&self) -> &str {
        &self.anchor
    }
}

impl core::fmt::Display for SectionRef {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}#{}", self.note, self.anchor)
    }
}

/// Why an index could not be read or written.
#[derive(Debug)]
pub enum IndexError {
    /// The vault could not be read.
    Vault(VaultError),
    /// The graph refused a row.
    Graph(GraphError),
}

impl core::fmt::Display for IndexError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Vault(error) => write!(formatter, "{error}"),
            Self::Graph(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for IndexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Vault(error) => Some(error),
            Self::Graph(error) => Some(error),
        }
    }
}

impl From<VaultError> for IndexError {
    fn from(error: VaultError) -> Self {
        Self::Vault(error)
    }
}

impl From<GraphError> for IndexError {
    fn from(error: GraphError) -> Self {
        Self::Graph(error)
    }
}

/// Every note of a vault, indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteIndex {
    notes: Vec<IndexedNote>,
    links: LinkGraph,
    vocabulary: Vocabulary,
}

impl NoteIndex {
    /// Index every note of `vault`, against an empty vocabulary.
    ///
    /// An empty vocabulary is a legitimate value and it is the wrong one for a
    /// workspace that has a registry: every label comes back
    /// [`Status::Proposed`], `kind/note` included, even though `.replen/labels.toml`
    /// declares that one canonical. Loading the registry is the caller's job -
    /// [`Vocabulary::from_registry_file`] is that call - and this constructor
    /// does not read it on its own, because the index would then depend on
    /// which directory it was run from. A caller that wants the shipped
    /// registry calls [`NoteIndex::build_in`].
    ///
    /// # Errors
    ///
    /// Returns [`VaultError`] when a note cannot be read or parsed, and
    /// [`VaultError::ThirdPartySymbol`] when a note's claim names a symbol of a
    /// crate this workspace does not host (ADR-0010 decision 3).
    pub fn build(vault: &Vault) -> Result<Self, VaultError> {
        Self::build_in(vault, &Vocabulary::new())
    }

    /// Index every note of `vault`, against `vocabulary`.
    ///
    /// # Errors
    ///
    /// As [`NoteIndex::build`].
    pub fn build_in(vault: &Vault, vocabulary: &Vocabulary) -> Result<Self, VaultError> {
        let mut notes = Vec::new();
        for path in vault.note_paths()? {
            notes.push(index_note(vault, path, vocabulary)?);
        }
        let mut index = Self {
            notes,
            links: LinkGraph::default(),
            vocabulary: vocabulary.clone(),
        };
        index.relink();
        Ok(index)
    }

    /// Every note, in path order.
    #[must_use]
    pub fn notes(&self) -> &[IndexedNote] {
        &self.notes
    }

    /// The note at `path`, when it is indexed.
    #[must_use]
    pub fn note(&self, path: &NotePath) -> Option<&IndexedNote> {
        self.position(path).map(|position| &self.notes[position])
    }

    /// The link graph.
    #[must_use]
    pub const fn links(&self) -> &LinkGraph {
        &self.links
    }

    /// The links `note` writes.
    #[must_use]
    pub fn outgoing(&self, note: &NotePath) -> &[Outgoing] {
        self.links.outgoing(note)
    }

    /// The other notes' links that land on `note`.
    #[must_use]
    pub fn backlinks(&self, note: &NotePath) -> &[Backlink] {
        self.links.backlinks(note)
    }

    /// The links that land nowhere, in note and line order.
    #[must_use]
    pub fn broken_links(&self) -> &[BrokenLink] {
        self.links.broken()
    }

    /// The notes no other note links to.
    #[must_use]
    pub fn orphans(&self) -> &[NotePath] {
        self.links.orphans()
    }

    /// The vocabulary the index was built against.
    #[must_use]
    pub const fn vocabulary(&self) -> &Vocabulary {
        &self.vocabulary
    }

    /// The heading a `path#anchor` address names.
    #[must_use]
    pub fn section(&self, address: &SectionRef) -> Option<&HeadingRef> {
        let wanted = slug(address.anchor());
        self.note(address.note())?
            .headings
            .iter()
            .find(|heading| heading.anchor == wanted || heading.text == address.anchor())
    }

    /// Every label the notes carry, with the registry's status for it.
    #[must_use]
    pub fn labels(&self) -> Vec<LabelClaim> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for note in &self.notes {
            for label in &note.labels {
                seen.insert(label.as_str());
            }
        }
        seen.into_iter()
            .map(|name| self.vocabulary.claim(name))
            .collect()
    }

    /// Re-read `changed` and re-resolve the links from the rows.
    ///
    /// Only the named notes are read. The backlinks are recomputed from the
    /// rows already in the index - the link table - so an incremental update
    /// over a vault holding a note this build cannot parse still succeeds, as
    /// long as the malformed note is not the one that changed.
    ///
    /// A note *deleted* from the vault is not noticed here: an update is told
    /// what changed, and a deletion is a rebuild. Noticing it needs a watcher's
    /// `Removed` event, which is a later item's.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError`] when a named note cannot be read or parsed, and
    /// [`VaultError::ThirdPartySymbol`] for a claim it refuses.
    pub fn update(&mut self, vault: &Vault, changed: &[NotePath]) -> Result<Update, VaultError> {
        for path in changed {
            let row = index_note(vault, path.clone(), &self.vocabulary)?;
            if let Some(position) = self.position(path) {
                self.notes[position] = row;
            } else {
                let position = self.notes.partition_point(|held| &held.path < path);
                self.notes.insert(position, row);
            }
        }
        self.relink();
        Ok(Update {
            read: changed.len(),
            total: self.notes.len(),
        })
    }

    /// The rows this index writes, as one batch.
    ///
    /// A label is a term of the vocabulary, so the batch carries one `labels`
    /// row per distinct name and one `node_labels` row per note that carries
    /// it: writing the same term once per note would be a batch that says the
    /// same thing four times.
    ///
    /// # A link row is a target, not an occurrence
    ///
    /// [`NoteLink`] has the identity `(note, kind, target)`: one row says "this
    /// note refers to that target", however many times the note writes the
    /// link. A note that writes `[[b]]` in its introduction and again in its
    /// conclusion writes one fact twice, so this batch carries **one** row and
    /// the graph is handed one row. `crate::replen_graph::schema` records the same
    /// decision from the table's side.
    ///
    /// The occurrences are not lost: both stay in [`NoteIndex::outgoing`] with
    /// their lines, and a [`Backlink`] carries the line, because a line number
    /// is a fact about the written form and the written form is the vault's,
    /// recomputed from the note. Giving the row a line would put an editing
    /// detail into a derived table and move the identity every time a
    /// paragraph above the link is added.
    ///
    /// Deduplicating here, rather than leaving it to the table's `UNIQUE`
    /// index, is what keeps the batch a set: a batch that carried the same row
    /// twice would be counted twice by [`Snapshot::counts`] and by
    /// [`Graph::write`], and the graph would hold one row. `replen-graph` keeps
    /// the identity and `ON CONFLICT DO NOTHING` as the backstop for a caller
    /// that does not deduplicate, because a table cannot say which note it
    /// refused.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError`] when a row is not a row the graph accepts.
    pub fn batch(&self) -> Result<Snapshot, GraphError> {
        let mut batch = Snapshot::new();
        let mut labels: BTreeSet<&str> = BTreeSet::new();
        for note in &self.notes {
            batch.note(NoteSpec::new(
                note.path.as_str(),
                &note.title,
                &note.body,
                &note.hash,
            )?);
            // The identities this note has already written, in the schema's
            // key. `NoteLinkKind` is a closed vocabulary of two values and the
            // key names it anyway, because the table's identity does.
            let mut targets: BTreeSet<(NoteLinkKind, String)> = BTreeSet::new();
            for landed in self.links.outgoing(&note.path) {
                // A link that lands is stored as the note it lands on, because
                // that is the edge a consumer joins on. A link that does not
                // land has no note to name, so it is stored as the note
                // addressed it, anchor and all: the finding survives the write
                // instead of collapsing into a row indistinguishable from a
                // resolved `[[b]]`.
                let target = graph_target(landed);
                if !targets.insert((NoteLinkKind::Note, target.clone())) {
                    continue;
                }
                batch.note_link(NoteLink::new(
                    note.path.as_str(),
                    NoteLinkKind::Note,
                    target,
                    None,
                )?);
            }
            for label in &note.labels {
                labels.insert(label.as_str());
                batch.node_label(NodeLabelSpec::new(
                    NodeRef::Note {
                        path: note.path.as_str().to_owned(),
                    },
                    label,
                    LabelOrigin::Rule,
                ));
            }
        }
        for label in labels {
            batch.label(LabelSpec::new(
                label,
                self.vocabulary
                    .entry(label)
                    .and_then(|entry| entry.definition())
                    .map(str::to_owned),
            )?);
        }
        Ok(batch)
    }

    /// Write the index into `graph`, leaving the rest of the graph alone.
    ///
    /// # An upsert cannot forget a link
    ///
    /// The graph's `note_links` rows are inserted, never deleted: an upsert has
    /// no way to express "this note no longer says this". So this is the write
    /// for a graph that holds no previous version of this index - the state
    /// after [`NoteIndex::build`] on a fresh `.replen/index/` - and an index that
    /// has been through [`NoteIndex::update`] goes through
    /// [`NoteIndex::rebuild`], which clears the tables first. The index's own
    /// link table is recomputed correctly either way; closing the gap on the
    /// graph's side needs a note-scoped prune, which `replen-graph` does not have
    /// and this item does not own.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError`] when a row is not a row the graph accepts, or the
    /// graph cannot be written.
    pub fn write(&self, graph: &mut Graph) -> Result<Counts, IndexError> {
        Ok(graph.write(&self.batch()?)?)
    }

    /// Empty the graph and write the index into it.
    ///
    /// The same batch as [`NoteIndex::write`], through the graph's own rebuild:
    /// one insert path, so a rebuild and an incremental build cannot disagree.
    ///
    /// # Errors
    ///
    /// As [`NoteIndex::write`].
    pub fn rebuild(&self, graph: &mut Graph) -> Result<Counts, IndexError> {
        Ok(graph.rebuild(&self.batch()?)?)
    }

    /// The position of `path`, by binary search over the path order.
    fn position(&self, path: &NotePath) -> Option<usize> {
        self.notes.binary_search_by(|held| held.path.cmp(path)).ok()
    }

    /// Re-resolve the links from the rows, without reading a file.
    fn relink(&mut self) {
        let view: Vec<LinkNote<'_>> = self
            .notes
            .iter()
            .map(|note| LinkNote {
                path: &note.path,
                headings: &note.headings,
                blocks: &note.blocks,
                links: &note.links,
            })
            .collect();
        self.links = LinkGraph::resolve(&view);
    }
}

/// The registry's audience value for the audience a vault visibility denotes.
///
/// The vault's `visibility` column and the registry's `audience` facet answer
/// the same question in different words, so the projection is by meaning:
///
/// - `public` is `audience/public`, "Another project may depend on it", which
///   is what a note in `public/` exists to be exported for.
/// - `internal` is `audience/workspace`, the registry's term for what "every
///   project in this workspace may use ... and nothing outside does". That is
///   the vault's own definition of `internal` - knowledge that stays in the
///   workspace. `audience/private` is narrower, "visible inside its own module
///   or crate and nowhere else", and would understate a note every project
///   here may read.
/// - `meta` is `audience/private`: the vault's own scaffolding, visible inside
///   the vault and to no other project.
///
/// Only the choice of value lives here. A term's definition, status and
/// examples are declared in `.replen/labels.toml` and nowhere else: this function
/// says which declared term a column denotes, never what a term means.
const fn audience_value(visibility: Visibility) -> &'static str {
    match visibility {
        Visibility::Public => "public",
        Visibility::Internal => "workspace",
        Visibility::Meta => "private",
    }
}

/// The audience label a note carries: the registry's name for the term its
/// visibility denotes.
///
/// A loaded registry is asked for the term, so the label is the registry's
/// canonical spelling and a curator's alias is followed. A registry that
/// declares other terms but not this one is a vocabulary gap, and the note
/// gets no audience label rather than a term the vault invented.
///
/// A vocabulary that carries no registry at all is the index's default build,
/// and the knowledge reader's project-only vocabulary. Nothing there can
/// resolve a term; the index proposes labels in that state - `kind/note` is
/// proposed the same way - so the projected term is written and the
/// declared-term test is what holds it against the shipped `.replen/labels.toml`.
fn audience_label(vocabulary: &Vocabulary, visibility: Visibility) -> Option<String> {
    let value = audience_value(visibility);
    let registry = vocabulary.registry();
    if registry.is_empty() {
        return Some(format!("{}/{}", Facet::Audience.tag(), value));
    }
    registry
        .lookup(Key::Facet(Facet::Audience), value)
        .and_then(|id| registry.live(id).ok())
        .map(|entry| entry.name().to_string())
}

/// Read one note and build its row.
fn index_note(
    vault: &Vault,
    path: NotePath,
    vocabulary: &Vocabulary,
) -> Result<IndexedNote, VaultError> {
    let note = vault.read(&path)?;
    let document = note.document();

    let frontmatter = frontmatter_pairs(document);
    let declared_visibility = document
        .frontmatter()
        .and_then(|frontmatter| frontmatter.scalar("visibility"))
        .and_then(Visibility::parse);
    let folder_visibility = path.folder().and_then(Visibility::of_folder);
    let category = declared(document, "category");
    let doc_kind = declared(document, "doc_kind");
    let claims = claims_of(document, &path, vocabulary)?;

    let mut labels = Vec::new();
    labels.push(KIND_LABEL.to_owned());
    if let Some(visibility) = declared_visibility
        && let Some(label) = audience_label(vocabulary, visibility)
    {
        labels.push(label);
    }
    if let Some(category) = &category {
        labels.push(format!("category/{category}"));
    }
    if let Some(doc_kind) = &doc_kind {
        labels.push(format!("doc_kind/{doc_kind}"));
    }
    for tag in tag_spellings(document) {
        if let Some(label) = tag_label(&tag) {
            labels.push(label);
        }
    }
    let mut seen = BTreeSet::new();
    labels.retain(|label| seen.insert(label.clone()));

    let modified = std::fs::metadata(vault.path_of(&path))
        .map_err(|source| VaultError::Read {
            path: vault.path_of(&path),
            source,
        })?
        .modified()
        .ok();

    Ok(IndexedNote {
        title: title_of(&path, document),
        frontmatter,
        headings: headings_of(document),
        blocks: document
            .block_ids()
            .into_iter()
            .map(|block| block.id.clone())
            .collect(),
        links: link_sites(document),
        claims,
        body: document
            .blocks()
            .iter()
            .map(Block::render)
            .collect::<String>(),
        hash: crate::replen_graph::schema::digest(note.source()),
        modified,
        visibility: declared_visibility,
        folder_visibility,
        category,
        doc_kind,
        labels,
        path,
    })
}

/// The frontmatter as `key` and a canonical value text.
fn frontmatter_pairs(document: &Document) -> Vec<(String, String)> {
    document.frontmatter().map_or_default(|frontmatter| {
        frontmatter
            .entries()
            .map(|entry| (entry.key().to_owned(), value_text(entry)))
            .collect()
    })
}

/// One frontmatter value as text.
///
/// A list joins on `, ` so the row is one line; a value the parser does not
/// model is kept as it was written, which is the same choice
/// [`Document::unmodelled`] reports.
fn value_text(entry: &FrontmatterEntry) -> String {
    match entry.value() {
        Value::Empty => String::new(),
        Value::Scalar(text) => text.clone(),
        Value::Inline(items) | Value::Block(items) => items.join(", "),
        Value::Other => entry.value_raw().trim().to_owned(),
    }
}

/// A frontmatter fact, as the slug a label value has to be.
fn declared(document: &Document, key: &str) -> Option<String> {
    let raw = document.frontmatter()?.scalar(key)?;
    let slug = slugify(raw);
    if slug.is_empty() { None } else { Some(slug) }
}

/// Every tag a note declares: the frontmatter list, then the inline tags.
fn tag_spellings(document: &Document) -> Vec<String> {
    let mut out: Vec<String> = document.frontmatter().map_or_default(|frontmatter| {
        frontmatter
            .list("tags")
            .into_iter()
            .map(str::to_owned)
            .collect()
    });
    out.extend(document.tags().into_iter().map(str::to_owned));
    out
}

/// The note's title: what it declares, else what it heads with, else its name.
fn title_of(path: &NotePath, document: &Document) -> String {
    if let Some(title) = document
        .frontmatter()
        .and_then(|frontmatter| frontmatter.scalar("title"))
        && !title.trim().is_empty()
    {
        return title.to_owned();
    }
    if let Some(heading) = document.headings().first()
        && !heading.text.trim().is_empty()
    {
        return heading.text.clone();
    }
    path.title().to_owned()
}

/// The headings, in document order, with their anchors.
fn headings_of(document: &Document) -> Vec<HeadingRef> {
    document
        .headings()
        .into_iter()
        .map(|heading| HeadingRef {
            line: heading.line,
            level: heading.level,
            text: heading.text.clone(),
            anchor: heading.slug.clone(),
        })
        .collect()
}

/// The wikilinks as written, in document order.
fn link_sites(document: &Document) -> Vec<LinkSite> {
    document
        .inlines()
        .into_iter()
        .filter_map(|site| {
            let link = site.link()?;
            Some(LinkSite {
                line: site.line,
                written: link.render(),
                target: link.target().to_owned(),
                heading: link.heading().map(str::to_owned),
                block: link.block().map(str::to_owned),
            })
        })
        .collect()
}

/// The target a link row carries.
///
/// A link that lands is the note it lands on, which is the edge a consumer
/// joins on. A link that lands nowhere has no note to name, so it keeps the
/// address the note wrote: the target, plus the anchor or block it named. The
/// bare target is not enough - `[[b#Nowhere]]` and a resolved `[[b]]` would
/// produce the same row, and the write would have thrown the finding away.
fn graph_target(landed: &Outgoing) -> String {
    if let Some(to) = &landed.to {
        return to.to_string();
    }
    let mut target = landed.site.target.clone();
    if let Some(heading) = &landed.site.heading {
        target.push('#');
        target.push_str(heading);
    } else if let Some(block) = &landed.site.block {
        target.push_str("#^");
        target.push_str(block);
    }
    target
}

/// The note's claims, refusing one that names a third-party symbol.
///
/// ADR-0010 decision 3. A claim target with no `::` is a path, and a path in a
/// note is prose about this repository. A target with a `::` names a symbol,
/// and its root must be a project this workspace hosts (or one of Rust's own
/// path keywords): anything else is a dependency's surface, which this
/// repository cannot hash and must not restate.
fn claims_of(
    document: &Document,
    path: &NotePath,
    vocabulary: &Vocabulary,
) -> Result<Vec<Claim>, VaultError> {
    let Some(frontmatter) = document.frontmatter() else {
        return Ok(Vec::new());
    };
    let Some(entry) = frontmatter.get("claims") else {
        return Ok(Vec::new());
    };
    let line = entry.line();
    let targets: Vec<&str> = frontmatter.list("claims");

    let mut claims = Vec::with_capacity(targets.len());
    for target in targets {
        if let Some(root) = symbol_root(target)
            && !vocabulary.knows(root)
        {
            return Err(VaultError::ThirdPartySymbol {
                note: path.to_string(),
                line,
                target: target.to_owned(),
                root: root.to_owned(),
            });
        }
        claims.push(Claim {
            target: target.to_owned(),
            line,
        });
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curated_tag_names_its_term() {
        assert_eq!(
            tag_label("category/kernel").as_deref(),
            Some("category/kernel")
        );
        assert_eq!(tag_label("doc_kind/adr").as_deref(), Some("doc_kind/adr"));
        assert_eq!(
            tag_label("category/Kernel Index").as_deref(),
            Some("category/kernel-index")
        );
    }

    #[test]
    fn a_tag_that_is_not_a_curated_key_folds_into_the_open_layer() {
        assert_eq!(tag_label("fixtures").as_deref(), Some("tag/fixtures"));
        assert_eq!(tag_label("nested/two").as_deref(), Some("tag/nested-two"));
        // A tag is prose: it cannot declare a core facet.
        assert_eq!(
            tag_label("audience/public").as_deref(),
            Some("tag/audience-public")
        );
        assert_eq!(tag_label("!!!"), None);
    }

    #[test]
    fn a_symbol_target_has_a_root_and_a_path_does_not() {
        assert_eq!(
            symbol_root("replen-graph::Graph::open"),
            Some("replen-graph")
        );
        assert_eq!(symbol_root("std::io::Read"), Some("std"));
        assert_eq!(symbol_root("crates/replen-graph/src/model.rs"), None);
        assert_eq!(symbol_root("::leading"), None);
    }

    #[test]
    fn the_workspace_knows_its_projects_and_rust_keywords() {
        let vocabulary = Vocabulary::new().with_projects(["replen-graph", "replen-vault"]);
        assert!(vocabulary.knows("replen-graph"));
        assert!(vocabulary.knows("crate"));
        assert!(!vocabulary.knows("std"));
        assert!(!vocabulary.knows("serde"));
        assert_eq!(
            vocabulary.projects().collect::<Vec<&str>>(),
            vec!["replen-graph", "replen-vault"]
        );
    }

    #[test]
    fn an_unregistered_label_is_proposed() {
        let vocabulary = Vocabulary::new();
        let claim = vocabulary.claim("category/kernel");
        assert_eq!(claim.status(), Status::Proposed);
        assert!(!claim.is_canonical());
        assert_eq!(claim.to_string(), "category/kernel (proposed)");
    }

    #[test]
    fn an_address_is_a_path_and_an_anchor() -> Result<(), Box<dyn std::error::Error>> {
        let address = SectionRef::parse("public/guide/wikilinks.md#local-heading")?;
        assert_eq!(address.note().as_str(), "public/guide/wikilinks.md");
        assert_eq!(address.anchor(), "local-heading");
        assert_eq!(
            address.to_string(),
            "public/guide/wikilinks.md#local-heading"
        );

        assert_eq!(
            SectionRef::parse("public/a.md"),
            Err(SectionDefect::NoAnchor)
        );
        assert_eq!(
            SectionRef::parse("public/a.md#"),
            Err(SectionDefect::NoAnchor)
        );
        assert!(matches!(
            SectionRef::parse("/a.md#x"),
            Err(SectionDefect::Path(PathDefect::Absolute))
        ));
        Ok(())
    }
}
