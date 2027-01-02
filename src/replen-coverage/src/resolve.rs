//! The resolver: which code a note claims, and whether the claim still holds.
//!
//! # What this module compiles
//!
//! A note makes claims ([`crate::replen_coverage::claims`]). This module turns each claim into a
//! [`CompiledClaim`]: the symbol or file set it names, the hashes of what it
//! names *now*, and a [`Status`] that compares those hashes against the
//! git-tracked lockfile (ADR-0006).
//!
//! ```
//! use replen_base::replen_coverage::lock::Lockfile;
//! use replen_base::replen_coverage::resolve::{Compiler, MemorySources, NoteDocument};
//! use replen_base::replen_graph::{ProjectKey, Range, SymbolRef};
//! use replen_base::replen_vault::{CodeSymbol, NotePath, Vocabulary};
//!
//! let project = ProjectKey::parse("kernel")?;
//! let id = SymbolRef::new(&project, "src/lib.rs#spawn")?;
//! let symbol = CodeSymbol::new(id, "spawn", "src/lib.rs", Range::new(0, 0, 0, 18)?)?;
//! let mut sources = MemorySources::new();
//! sources.insert("src/lib.rs", "pub fn spawn() {}\n".to_owned());
//! let compiler = Compiler::new(vec![symbol], Box::new(sources))
//!     .with_vocabulary(Vocabulary::new().with_projects(["kernel"]));
//! let note = NoteDocument::new(
//!     NotePath::parse("public/spawn.md")?,
//!     "---\nai:\n  covers:\n    - symbol: kernel::spawn\n---\n# Spawn\n".to_owned(),
//! );
//! let report = compiler.compile(&[note], &Lockfile::new());
//! assert_eq!(report.claims().len(), 1);
//! assert_eq!(report.claims()[0].status().as_str(), "draft");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # The resolver's rules
//!
//! A **symbol** claim resolves, in order, by exact SCIP identity, by
//! `project::human_key`, by `crate::replen_coverage::`/`self::`/`super::` and a unique suffix,
//! and by a bare human key. Two matches are `unknown` (`Ambiguous`), never the
//! first one: a claim that could mean two definitions has not been resolved.
//! A target whose root names a project this workspace does not host is
//! **refused by name** (ADR-0010 decision 3): the vault documents this
//! repository, and there is nothing here to hash a dependency's surface
//! against.
//!
//! A **file** claim names every symbol the catalog declares in that file. A
//! file claim with an `::ast` part is `unknown` (`AstSelector`): the selector
//! dialect is a tree query, this crate has no tree, and accepting the string as
//! a name suffix would be a different feature wearing the same spelling.
//!
//! In this crate a selected **node** is a catalog symbol. The catalog is the
//! graph's definition set, so a file or path claim's hash is the aggregate over
//! the symbols it selects, in symbol-identity order; a sub-AST selector would
//! need the tree this crate does not parse.
//!
//! A **path** claim globs the files the catalog declares through
//! `crate::replen_plan::matches`, the one path matcher in the workspace: the graph's
//! scope seeds, the scheduler's impact seeds and this selector all ask it, so
//! the grammar is not restated here. The retired local copy read a reversed
//! class range (`[z-a]`) as an empty class; the plan reads it as the ascending
//! range. The plan's validator checks the path, not the class syntax, so the
//! spelling is legal and the one matcher has one answer. No note in this tree
//! uses a reversed range, so every selector's answer is unchanged.
//!
//! A **query** claim is resolved by the retrieval layer, not here: the caller
//! supplies the symbol set a query selects, and a query with no supplied set is
//! `unknown` (`QueryNotResolved`). This crate owns the set's hash and its
//! stable order; it does not pretend to retrieve.
//!
//! A **snippet** claim names one symbol and a fence. It is fresh when the
//! fence's canonical token run occurs inside the symbol's canonical source
//! (`Rename::None`): the fence's text is what a reader copies, so a renamed
//! local is a visible change to the note even where the body hash ignores it.
//!
//! # The statuses, and when each is produced
//!
//! | status | produced when |
//! |---|---|
//! | `fresh` | the claim resolves, was reviewed, and every hash matches |
//! | `stale:signature` | the declaration or its doc moved |
//! | `stale:body` | the body moved, or the claimed node set gained or lost a symbol |
//! | `stale:snippet` | the fence's text moved, or no longer occurs in the source |
//! | `stale:dependency` | a directly referenced symbol's signature moved |
//! | `uncovered` | a catalog symbol that no reviewed claim names |
//! | `orphaned` | a reviewed claim whose target no longer resolves |
//! | `unknown` | hashing cannot be trusted, or the claim never resolved |
//! | `draft` | the claim resolves and no review recorded it |
//!
//! Every status is computed from hashes and the lockfile. None is computed from
//! prose similarity, a timestamp, or a model.
//!
//! `draft` is the status of a claim with no reviewed row, which is the answer to
//! "a note cannot be marked fresh by editing alone": editing creates the claim,
//! and [`Compiler::review`] is the only way to record a fingerprint. A `draft`
//! claim is not covered; neither is `unknown`, which is why
//! [`CompileReport::uncovered`] lists a symbol whose only claim is unknown.
//!
//! # The two claim vocabularies, reconciled
//!
//! `replen_vault` reads a note's top-level `claims:` list as note targets for
//! navigation; [`crate::replen_coverage::claims`] reads `ai.covers:` as coverage claims. A note
//! that uses both used to declare claims that only one reader saw. This module
//! reads **both**: an `ai.covers:` selector is authoritative for its kind, and
//! a `claims:` target is inferred as a symbol (`::`), a glob (`*`, `?`, `[`) or
//! a file (anything else), which is the vault's own rule for a bare target. The
//! union is deduplicated by target and kind; the same target declared with two
//! kinds is a [`Refusal::ClaimsConflict`] rather than two statuses for one note
//! claim.
//!
//! A note that declares `ai.visibility` or `ai.category` differently from its
//! top-level `visibility` or `category` is [`Refusal::Visibility`] or
//! [`Refusal::Category`]: the top level wins the layout question and the
//! disagreement is shown rather than silently resolved.
//!
//! A note-level refusal does not drop the note's claims: they are compiled and
//! visible, and the refusal is what fails the compile
//! ([`CompileReport::is_clean`]). A claim that is itself refused - a third-party
//! symbol - has no row at all, so nobody can mistake a refused claim for a
//! covered one.
//!
//! # Where the code comes from
//!
//! The catalog ([`CodeSymbol`]) is built by the graph, not here. The file text
//! comes from a [`SourceTree`]; [`MemorySources`] serves a test and
//! [`DiskSources`] reads a workspace with the containment rule a path from a
//! note requires.
//!
//! # Example
//!
//! The module example above is the whole contract: a claim with no reviewed row
//! is `draft`, and the resolver reports it as such without a note edit.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use crate::replen_graph::{CoverageStatus, SymbolRef};
use crate::replen_vault::index::symbol_root;
use crate::replen_vault::parse::{Block, Document};
use crate::replen_vault::{CodeSymbol, NotePath, Vocabulary};

use crate::replen_coverage::claims::{
    AiDeclarations, ClaimError, Origin, Selector, SelectorDefect,
};
use crate::replen_coverage::hash::{
    ClaimFingerprint, Hash, HashDefect, Language, Rename, SourceFile, canonical, canonical_hash,
    contains, deps_hash,
};
use crate::replen_coverage::lock::{ClaimId, ClaimKind, Lockfile};

/// The compiled status of a claim or of a symbol no claim covers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// The claim resolves and every hash matches the reviewed fingerprint.
    Fresh,
    /// The claim resolves and one hash moved; [`StaleReason`] says which.
    Stale(StaleReason),
    /// A catalog symbol no reviewed claim names.
    Uncovered,
    /// A reviewed claim whose target no longer resolves.
    Orphaned,
    /// The compiler cannot hash this claim, so it does not guess.
    Unknown(UnknownReason),
    /// The claim resolves and no review has recorded it.
    Draft,
}

impl Status {
    /// The spelling the lockfile and the reports use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale(StaleReason::Signature) => "stale:signature",
            Self::Stale(StaleReason::Body) => "stale:body",
            Self::Stale(StaleReason::Snippet) => "stale:snippet",
            Self::Stale(StaleReason::Dependency) => "stale:dependency",
            Self::Uncovered => "uncovered",
            Self::Orphaned => "orphaned",
            Self::Unknown(_) => "unknown",
            Self::Draft => "draft",
        }
    }

    /// Whether `text` is one of the nine status spellings.
    #[must_use]
    pub fn is_spelling(text: &str) -> bool {
        matches!(
            text,
            "fresh"
                | "stale:signature"
                | "stale:body"
                | "stale:snippet"
                | "stale:dependency"
                | "uncovered"
                | "orphaned"
                | "unknown"
                | "draft"
        )
    }

    /// Whether the claim counts as coverage.
    ///
    /// Only a fresh or stale claim does. A stale claim still describes the code
    /// (it needs review, not authorship), while a draft has never been reviewed
    /// and an unknown one is a status the compiler refuses to trust. This is
    /// what "`unknown` never counts as covered" means in code.
    #[must_use]
    pub const fn is_covered(self) -> bool {
        matches!(self, Self::Fresh | Self::Stale(_))
    }

    /// The coarse status the graph stores, when it has one.
    ///
    /// [`crate::replen_graph::CoverageStatus`] knows four states. `uncovered` is a
    /// property of a symbol rather than of a claim, and `draft` is a claim that
    /// has not been reviewed; neither is a claim state the graph vocabulary
    /// has, so both answer `None` rather than being folded into `unknown`.
    #[must_use]
    pub const fn graph_status(self) -> Option<CoverageStatus> {
        match self {
            Self::Fresh => Some(CoverageStatus::Fresh),
            Self::Stale(_) => Some(CoverageStatus::Stale),
            Self::Orphaned => Some(CoverageStatus::Orphaned),
            Self::Unknown(_) => Some(CoverageStatus::Unknown),
            Self::Uncovered | Self::Draft => None,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Which hash moved, strongest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum StaleReason {
    /// The declaration or its doc.
    Signature,
    /// The body, or the claimed node set.
    Body,
    /// The fence's text, or its occurrence in the source.
    Snippet,
    /// A directly referenced symbol's signature.
    Dependency,
}

impl StaleReason {
    /// The word a detail uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Signature => "signature",
            Self::Body => "body",
            Self::Snippet => "snippet",
            Self::Dependency => "dependency",
        }
    }
}

/// Why the compiler will not name a status.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnknownReason {
    /// No symbol, file or glob in the catalog answers the selector.
    NoSuchSymbol,
    /// More than one symbol answers it, and nothing chose between them.
    Ambiguous,
    /// The selector resolves to no node at all.
    NoNodes,
    /// The retrieval layer supplied no node set for the query.
    QueryNotResolved,
    /// A `file: path::ast` claim: the selector dialect is not supported here.
    AstSelector,
    /// A snippet claim that does not name one symbol.
    NotASnippet,
    /// The file says it is generated.
    Generated,
    /// The definition lives inside a macro.
    Macro,
    /// The source does not scan.
    Unparsed,
    /// The extension names no scanner.
    UnsupportedLanguage,
    /// The source tree does not hold the file.
    MissingSource,
    /// The symbol's range does not fit the file.
    Unlocated,
    /// The declaration has no tokens.
    Empty,
}

impl UnknownReason {
    /// The word a detail uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoSuchSymbol => "no-such-symbol",
            Self::Ambiguous => "ambiguous",
            Self::NoNodes => "no-nodes",
            Self::QueryNotResolved => "unresolved-query",
            Self::AstSelector => "ast-selector",
            Self::NotASnippet => "not-a-snippet",
            Self::Generated => "generated",
            Self::Macro => "macro",
            Self::Unparsed => "unparsed",
            Self::UnsupportedLanguage => "unsupported-language",
            Self::MissingSource => "missing-source",
            Self::Unlocated => "unlocated",
            Self::Empty => "empty",
        }
    }
}

impl fmt::Display for UnknownReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A note the resolver could not read, or a claim it refuses.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The claim names a symbol outside this workspace (ADR-0010 decision 3).
    ThirdPartySymbol {
        /// The note that claims it.
        note: NotePath,
        /// The line the claim is on.
        line: usize,
        /// The target as written.
        target: String,
        /// The root that is not a project this workspace hosts.
        root: String,
    },
    /// `ai.visibility` disagrees with the note's top-level `visibility`.
    Visibility {
        /// The note.
        note: NotePath,
        /// The line the `ai:` block starts on.
        line: usize,
        /// The top-level value that wins.
        top: String,
        /// The value the `ai:` block declared.
        declared: String,
    },
    /// `ai.category` disagrees with the note's top-level `category`.
    Category {
        /// The note.
        note: NotePath,
        /// The line the `ai:` block starts on.
        line: usize,
        /// The top-level value that wins.
        top: String,
        /// The value the `ai:` block declared.
        declared: String,
    },
    /// A `claims:` target is not a selector the grammar accepts.
    ClaimsTarget {
        /// The note.
        note: NotePath,
        /// The line of the `claims:` key.
        line: usize,
        /// The target as written.
        target: String,
        /// What the shared grammar refused.
        defect: SelectorDefect,
    },
    /// The same target is claimed with two different kinds.
    ClaimsConflict {
        /// The note.
        note: NotePath,
        /// The line of the second declaration.
        line: usize,
        /// The target both declarations name.
        target: String,
        /// The kind of the first declaration.
        first: &'static str,
        /// The kind of the second declaration.
        second: &'static str,
    },
    /// The note does not parse, or its `ai:` block does not.
    Note {
        /// The note.
        note: NotePath,
        /// What the vault's reader refused.
        defect: Box<ClaimError>,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ThirdPartySymbol {
                note,
                line,
                target,
                root,
            } => write!(
                formatter,
                "{note}:{line}: `{target}` names `{root}`, which this workspace does not host; \
                 a note documents this repository and cannot restate a dependency (ADR-0010)"
            ),
            Self::Visibility {
                note,
                line,
                top,
                declared,
            } => write!(
                formatter,
                "{note}:{line}: `ai.visibility: {declared}` disagrees with `visibility: {top}`"
            ),
            Self::Category {
                note,
                line,
                top,
                declared,
            } => write!(
                formatter,
                "{note}:{line}: `ai.category: {declared}` disagrees with `category: {top}`"
            ),
            Self::ClaimsTarget {
                note,
                line,
                target,
                defect,
            } => write!(formatter, "{note}:{line}: `{target}`: {defect}"),
            Self::ClaimsConflict {
                note,
                line,
                target,
                first,
                second,
            } => write!(
                formatter,
                "{note}:{line}: `{target}` is claimed as `{first}` and as `{second}`"
            ),
            Self::Note { defect, .. } => write!(formatter, "{defect}"),
        }
    }
}

impl std::error::Error for Refusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Note { defect, .. } => Some(defect),
            _ => None,
        }
    }
}

/// What a status is about, in enough detail to act on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Detail {
    /// One symbol moved, and which hash moved.
    Node {
        /// The symbol.
        symbol: SymbolRef,
        /// The hash that moved.
        reason: StaleReason,
    },
    /// A claimed set gained or lost symbols.
    Membership {
        /// Symbols the claim names now and did not at review.
        added: Vec<SymbolRef>,
        /// Symbols the claim named at review and does not now.
        removed: Vec<SymbolRef>,
    },
    /// The fence no longer occurs in the source, or its text moved.
    Snippet,
}

/// One claim, compiled.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CompiledClaim {
    id: ClaimId,
    note: NotePath,
    line: usize,
    kind: ClaimKind,
    target: String,
    status: Status,
    hash: Option<Hash>,
    fingerprint: Option<ClaimFingerprint>,
    reviewed_commit: Option<String>,
    detail: Option<Detail>,
}

impl CompiledClaim {
    /// The claim's lockfile identity.
    #[must_use]
    pub const fn id(&self) -> &ClaimId {
        &self.id
    }

    /// The note that declares it.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The line the claim is written on.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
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

    /// The compiled status.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// The aggregate hash of what the claim names now, when it hashed.
    #[must_use]
    pub const fn hash(&self) -> Option<&Hash> {
        self.hash.as_ref()
    }

    /// The per-node fingerprints computed now, when the claim hashed.
    #[must_use]
    pub const fn fingerprint(&self) -> Option<&ClaimFingerprint> {
        self.fingerprint.as_ref()
    }

    /// The commit the last review was against.
    #[must_use]
    pub fn reviewed_commit(&self) -> Option<&str> {
        self.reviewed_commit.as_deref()
    }

    /// Why the status says what it says, when there is more to say.
    #[must_use]
    pub const fn detail(&self) -> Option<&Detail> {
        self.detail.as_ref()
    }
}

/// A catalog symbol no reviewed claim names.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Uncovered {
    symbol: SymbolRef,
    file: String,
}

impl Uncovered {
    /// The symbol.
    #[must_use]
    pub const fn symbol(&self) -> &SymbolRef {
        &self.symbol
    }

    /// The file that defines it.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The status this row stands for: always [`Status::Uncovered`].
    #[must_use]
    pub const fn status(&self) -> Status {
        Status::Uncovered
    }
}

/// Everything one compile found.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct CompileReport {
    claims: Vec<CompiledClaim>,
    uncovered: Vec<Uncovered>,
    refusals: Vec<Refusal>,
}

impl CompileReport {
    /// The compiled claims, in note, line and target order.
    #[must_use]
    pub fn claims(&self) -> &[CompiledClaim] {
        &self.claims
    }

    /// The catalog symbols no reviewed claim names, in file and symbol order.
    #[must_use]
    pub fn uncovered(&self) -> &[Uncovered] {
        &self.uncovered
    }

    /// The claims and notes the resolver refused.
    #[must_use]
    pub fn refusals(&self) -> &[Refusal] {
        &self.refusals
    }

    /// Whether the compile refused nothing.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.refusals.is_empty()
    }

    /// How many claims carry `status`.
    #[must_use]
    pub fn count(&self, status: Status) -> usize {
        self.claims
            .iter()
            .filter(|claim| claim.status == status)
            .count()
    }

    /// The compiled claim for `id`, when the report holds it.
    #[must_use]
    pub fn claim(&self, id: &ClaimId) -> Option<&CompiledClaim> {
        self.claims.iter().find(|claim| claim.id == *id)
    }
}

/// A review the compiler resolved, ready to be recorded.
///
/// There is no public constructor: the only way to obtain one is
/// [`Compiler::review`], which resolves and hashes the claim first. A caller
/// therefore cannot mark a claim fresh by writing the status it wanted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reviewed {
    id: ClaimId,
    note: NotePath,
    kind: ClaimKind,
    target: String,
    hashes: ClaimFingerprint,
    commit: String,
}

impl Reviewed {
    /// The claim the review is about.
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

    /// The fingerprint at review time.
    #[must_use]
    pub const fn hashes(&self) -> &ClaimFingerprint {
        &self.hashes
    }

    /// The commit the review was against.
    #[must_use]
    pub fn commit(&self) -> &str {
        &self.commit
    }
}

/// Why a claim cannot be reviewed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReviewRefusal {
    /// The note declares no claim with that id.
    NoSuchClaim(ClaimId),
    /// The note or one of its claims is refused.
    Refused(Refusal),
    /// The claim resolves to nothing the compiler can hash.
    Unresolved(UnknownReason),
    /// A snippet's fence does not occur in the source it claims.
    SnippetMismatch,
    /// The commit is not a commit id this lockfile accepts.
    BadCommit(String),
}

impl fmt::Display for ReviewRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchClaim(id) => write!(formatter, "the note declares no claim `{id}`"),
            Self::Refused(refusal) => write!(formatter, "{refusal}"),
            Self::Unresolved(reason) => {
                write!(formatter, "the claim cannot be hashed: {reason}")
            }
            Self::SnippetMismatch => formatter.write_str("the fence does not occur in the source"),
            Self::BadCommit(commit) => write!(formatter, "`{commit}` is not a reviewed commit"),
        }
    }
}

impl std::error::Error for ReviewRefusal {}

/// A note's path and source, as the compiler reads it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NoteDocument {
    path: NotePath,
    source: String,
}

impl NoteDocument {
    /// A note at `path` holding `source`.
    #[must_use]
    pub const fn new(path: NotePath, source: String) -> Self {
        Self { path, source }
    }

    /// The note's path.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// The note's source text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }
}

/// Where the resolver reads a file's text.
pub trait SourceTree {
    /// The text of `path`, or `None` when the tree does not hold it.
    fn read(&self, path: &str) -> Option<String>;
}

impl SourceTree for BTreeMap<String, String> {
    fn read(&self, path: &str) -> Option<String> {
        self.get(path).cloned()
    }
}

/// A source tree held in memory, for a test or a caller that already read the
/// files.
#[derive(Clone, Default, Debug)]
pub struct MemorySources {
    files: BTreeMap<String, String>,
}

impl MemorySources {
    /// An empty tree.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace one file.
    pub fn insert(&mut self, path: impl Into<String>, text: impl Into<String>) {
        self.files.insert(path.into(), text.into());
    }

    /// The files, in path order.
    #[must_use]
    pub const fn files(&self) -> &BTreeMap<String, String> {
        &self.files
    }
}

impl SourceTree for MemorySources {
    fn read(&self, path: &str) -> Option<String> {
        self.files.get(path).cloned()
    }
}

/// A source tree read from a workspace root.
///
/// Every path is repository-relative, every component is a plain name, and the
/// canonical path must stay under the canonical root. A note is prose, and
/// prose is the one input this crate cannot trust to stay inside the tree; the
/// check is the same one `replen-tools` applies to a path a caller names.
#[derive(Clone, Debug)]
pub struct DiskSources {
    root: PathBuf,
}

impl DiskSources {
    /// The tree rooted at `root`.
    ///
    /// # Errors
    ///
    /// Returns the filesystem error when `root` cannot be canonicalized.
    pub fn new(root: impl AsRef<Path>) -> std::io::Result<Self> {
        Ok(Self {
            root: std::fs::canonicalize(root)?,
        })
    }

    /// The canonical root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether `path` is a repository-relative path of plain components.
    fn inside(path: &str) -> bool {
        if path.is_empty() || path.contains('\\') {
            return false;
        }
        let relative = Path::new(path);
        relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    }
}

impl SourceTree for DiskSources {
    fn read(&self, path: &str) -> Option<String> {
        if !Self::inside(path) {
            return None;
        }
        let canonical = std::fs::canonicalize(self.root.join(path)).ok()?;
        if !canonical.starts_with(&self.root) {
            return None;
        }
        std::fs::read_to_string(canonical).ok()
    }
}

/// One directly referenced symbol, as the graph's edge set supplies it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Dependency {
    /// An identity the catalog holds.
    Symbol(SymbolRef),
    /// A name no definition was resolved for.
    Named(String),
}

impl From<SymbolRef> for Dependency {
    fn from(symbol: SymbolRef) -> Self {
        Self::Symbol(symbol)
    }
}

/// The compiler: a catalog, a source tree, and the inputs only the caller has.
#[derive(Default)]
pub struct Compiler {
    catalog: Vec<CodeSymbol>,
    by_id: BTreeMap<SymbolRef, usize>,
    dependencies: BTreeMap<SymbolRef, Vec<Dependency>>,
    queries: BTreeMap<String, Vec<SymbolRef>>,
    vocabulary: Vocabulary,
    public_api: BTreeSet<SymbolRef>,
    sources: Option<Box<dyn SourceTree>>,
    files: RefCell<BTreeMap<String, Result<Rc<SourceFile>, UnknownReason>>>,
}

impl fmt::Debug for Compiler {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Compiler")
            .field("catalog", &self.catalog.len())
            .field("by_id", &self.by_id.len())
            .field("dependencies", &self.dependencies.len())
            .field("queries", &self.queries.len())
            .field("vocabulary", &self.vocabulary)
            .field("public_api", &self.public_api.len())
            .field("sources", &self.sources.is_some())
            .field("files", &self.files.borrow().len())
            .finish()
    }
}

impl Compiler {
    /// A compiler over `catalog`, reading code from `sources`.
    #[must_use]
    pub fn new(catalog: Vec<CodeSymbol>, sources: Box<dyn SourceTree>) -> Self {
        let mut catalog = catalog;
        catalog.sort_by(|left, right| left.id().cmp(right.id()));
        let mut by_id = BTreeMap::new();
        for (index, symbol) in catalog.iter().enumerate() {
            by_id.insert(symbol.id().clone(), index);
        }
        let mut compiler = Self {
            catalog,
            by_id,
            ..Self::default()
        };
        compiler.sources = Some(sources);
        compiler
    }

    /// The same compiler, with the graph's direct-reference edges.
    #[must_use]
    pub fn with_dependencies(mut self, dependencies: BTreeMap<SymbolRef, Vec<Dependency>>) -> Self {
        self.dependencies = dependencies;
        self
    }

    /// The same compiler, with the symbol sets the retrieval layer supplied.
    #[must_use]
    pub fn with_queries(mut self, queries: BTreeMap<String, Vec<SymbolRef>>) -> Self {
        self.queries = queries;
        self
    }

    /// The same compiler, with the workspace's projects.
    ///
    /// The vocabulary is what makes a third-party claim refusable: a symbol
    /// root that is not a project this workspace hosts is a dependency's
    /// surface (ADR-0010).
    #[must_use]
    pub fn with_vocabulary(mut self, vocabulary: Vocabulary) -> Self {
        self.vocabulary = vocabulary;
        self
    }

    /// The same compiler, with the public-API manifest.
    ///
    /// V4.8 makes the public API a manifest rather than `pub`, so this crate
    /// does not infer it: a symbol on this set gets an `api_hash`, and every
    /// other symbol does not.
    #[must_use]
    pub fn with_public_api(mut self, public: BTreeSet<SymbolRef>) -> Self {
        self.public_api = public;
        self
    }

    /// Compile every note against `lock`.
    ///
    /// `notes` is the whole vault: a report from a subset would orphan every
    /// claim it did not see once [`Lockfile::apply`] applied it. Notes are
    /// sorted by path, so the report does not depend on the order the caller
    /// walked the vault; a path that appears twice is one note, the first one.
    #[must_use]
    pub fn compile(&self, notes: &[NoteDocument], lock: &Lockfile) -> CompileReport {
        let mut ordered: Vec<&NoteDocument> = notes.iter().collect();
        ordered.sort_by(|left, right| left.path.cmp(&right.path));
        ordered.dedup_by(|left, right| left.path == right.path);

        let mut report = CompileReport::default();
        for note in ordered {
            let (seeds, refusals) = read_note(note);
            report.refusals.extend(refusals);
            for seed in seeds {
                match self.compile_seed(note, &seed, lock) {
                    Ok(claim) => report.claims.push(claim),
                    Err(refusal) => report.refusals.push(refusal),
                }
            }
        }
        report.claims.sort_by(|left, right| {
            (left.note.as_str(), left.line, left.target.as_str()).cmp(&(
                right.note.as_str(),
                right.line,
                right.target.as_str(),
            ))
        });
        report
            .refusals
            .sort_by(|left, right| refusal_key(left).cmp(&refusal_key(right)));
        report.uncovered = self.uncovered(&report.claims);
        report
    }

    /// Resolve `id` in `note` and take its fingerprint, for a review.
    ///
    /// This is the only producer of [`Reviewed`], and it refuses a note whose
    /// claims are refused and a claim that does not resolve: "mark reviewed"
    /// cannot mean "record the status I wanted".
    ///
    /// # Errors
    ///
    /// Returns [`ReviewRefusal`] when the commit is not a commit id, the note
    /// declares no claim with that id, the note or a claim of it is refused,
    /// the claim cannot be hashed, or a snippet's fence does not occur in the
    /// source.
    pub fn review(
        &self,
        note: &NoteDocument,
        id: &ClaimId,
        commit: &str,
    ) -> Result<Reviewed, ReviewRefusal> {
        if !crate::replen_coverage::lock::is_commit(commit) {
            return Err(ReviewRefusal::BadCommit(commit.to_owned()));
        }
        let (seeds, refusals) = read_note(note);
        if let Some(refusal) = refusals.into_iter().next() {
            return Err(ReviewRefusal::Refused(refusal));
        }
        let seed = seeds
            .into_iter()
            .find(|seed| seed.id == *id)
            .ok_or_else(|| ReviewRefusal::NoSuchClaim(id.clone()))?;
        self.check_target(&seed).map_err(ReviewRefusal::Refused)?;
        let outcome = self
            .resolve(note, &seed)
            .map_err(|failure| ReviewRefusal::Unresolved(failure.reason()))?;
        if !outcome.snippet_matched {
            return Err(ReviewRefusal::SnippetMismatch);
        }
        Ok(Reviewed {
            id: seed.id,
            note: note.path.clone(),
            kind: seed.kind,
            target: seed.selector.target().to_owned(),
            hashes: outcome.fingerprint,
            commit: commit.to_owned(),
        })
    }

    /// Compile one seed against the lockfile.
    fn compile_seed(
        &self,
        note: &NoteDocument,
        seed: &Seed,
        lock: &Lockfile,
    ) -> Result<CompiledClaim, Refusal> {
        self.check_target(seed)?;
        let entry = lock.get(&seed.id);
        let reviewed_commit = entry.and_then(|entry| entry.reviewed_commit());
        // Only a *reviewed* row proves the claim once resolved. A row a
        // previous compile wrote for an unresolved claim is not evidence; the
        // claim is still `unknown`, not `orphaned`.
        let was_reviewed = entry.and_then(|entry| entry.hashes()).is_some();
        let mut claim = CompiledClaim {
            id: seed.id.clone(),
            note: seed.note.clone(),
            line: seed.line,
            kind: seed.kind,
            target: seed.selector.target().to_owned(),
            status: Status::Unknown(UnknownReason::NoNodes),
            hash: None,
            fingerprint: None,
            reviewed_commit: reviewed_commit.map(str::to_owned),
            detail: None,
        };
        match self.resolve(note, seed) {
            Ok(outcome) => {
                claim.hash = Some(outcome.fingerprint.hash().clone());
                let reviewed = entry.and_then(|entry| entry.hashes());
                claim.status = match reviewed {
                    Some(locked) => {
                        let (status, detail) = compare(locked, &outcome);
                        claim.detail = detail;
                        status
                    }
                    None => Status::Draft,
                };
                claim.fingerprint = Some(outcome.fingerprint);
            }
            Err(failure) => {
                claim.status = match failure {
                    Failure::Unresolved(_reason) if was_reviewed => Status::Orphaned,
                    Failure::Unresolved(reason) | Failure::Unhashable(reason) => {
                        Status::Unknown(reason)
                    }
                };
            }
        }
        Ok(claim)
    }

    /// Refuse a claim whose target names code this workspace does not host.
    fn check_target(&self, seed: &Seed) -> Result<(), Refusal> {
        let Selector::Symbol(target) = &seed.selector else {
            return Ok(());
        };
        let Some(root) = symbol_root(target) else {
            return Ok(());
        };
        if self.vocabulary.knows(root) {
            return Ok(());
        }
        Err(Refusal::ThirdPartySymbol {
            note: seed.note.clone(),
            line: seed.line,
            target: target.clone(),
            root: root.to_owned(),
        })
    }

    /// Resolve one seed and hash what it names.
    fn resolve(&self, note: &NoteDocument, seed: &Seed) -> Result<Outcome, Failure> {
        let nodes = self.resolve_nodes(&seed.selector)?;
        if nodes.is_empty() {
            return Err(Failure::Unresolved(UnknownReason::NoNodes));
        }
        let snippet = matches!(seed.origin, Origin::Snippet { .. });
        if snippet && (nodes.len() != 1 || seed.kind != ClaimKind::Symbol) {
            return Err(Failure::Unresolved(UnknownReason::NotASnippet));
        }
        let mut fingerprints = BTreeMap::new();
        let mut snippet_matched = true;
        for symbol in &nodes {
            let index = self
                .by_id
                .get(symbol)
                .copied()
                .ok_or(Failure::Unresolved(UnknownReason::NoSuchSymbol))?;
            let definition = &self.catalog[index];
            let file = self.file(definition.file())?;
            let deps = self.deps_of(symbol);
            let visibility = if self.public_api.contains(symbol) {
                crate::replen_coverage::hash::ApiVisibility::Public
            } else {
                crate::replen_coverage::hash::ApiVisibility::Private
            };
            let mut fingerprint = file
                .fingerprint(definition.range(), &deps, visibility)
                .map_err(|defect| Failure::Unhashable(unknown_reason(&defect)))?;
            if snippet {
                let (language, text) = Self::fence(note, seed, definition)?;
                let fence_tokens = canonical(language, &text, Rename::None)
                    .map_err(|defect| Failure::Unhashable(unknown_reason(&defect)))?;
                let source_tokens = file
                    .canonical_slice(definition.range())
                    .map_err(|defect| Failure::Unhashable(unknown_reason(&defect)))?;
                snippet_matched = contains(&source_tokens, &fence_tokens);
                fingerprint = fingerprint.with_snippet(canonical_hash(&fence_tokens));
            }
            fingerprints.insert(symbol.clone(), fingerprint);
        }
        Ok(Outcome {
            fingerprint: ClaimFingerprint::of(fingerprints),
            snippet_matched,
        })
    }

    /// The symbols a claim's selector names, before hashing.
    fn resolve_nodes(&self, selector: &Selector) -> Result<Vec<SymbolRef>, Failure> {
        match selector {
            Selector::Symbol(target) => self.symbol_nodes(target).map(|symbol| vec![symbol]),
            Selector::File { path, ast } => {
                if ast.is_some() {
                    return Err(Failure::Unresolved(UnknownReason::AstSelector));
                }
                let nodes = self.nodes_in(|symbol| symbol.file() == path);
                if nodes.is_empty() {
                    return Err(Failure::Unresolved(UnknownReason::NoNodes));
                }
                Ok(nodes)
            }
            Selector::Path(pattern) => {
                let nodes =
                    self.nodes_in(|symbol| crate::replen_plan::matches(pattern, symbol.file()));
                if nodes.is_empty() {
                    return Err(Failure::Unresolved(UnknownReason::NoNodes));
                }
                Ok(nodes)
            }
            Selector::Query(query) => {
                let Some(found) = self.queries.get(query) else {
                    return Err(Failure::Unresolved(UnknownReason::QueryNotResolved));
                };
                let mut nodes: Vec<SymbolRef> = Vec::new();
                for symbol in found {
                    if !self.by_id.contains_key(symbol) {
                        return Err(Failure::Unresolved(UnknownReason::NoSuchSymbol));
                    }
                    nodes.push(symbol.clone());
                }
                nodes.sort();
                nodes.dedup();
                if nodes.is_empty() {
                    return Err(Failure::Unresolved(UnknownReason::NoNodes));
                }
                Ok(nodes)
            }
        }
    }

    /// Every catalog symbol in a file the predicate accepts, in identity order.
    fn nodes_in(&self, predicate: impl Fn(&CodeSymbol) -> bool) -> Vec<SymbolRef> {
        self.catalog
            .iter()
            .filter(|symbol| predicate(symbol))
            .map(|symbol| symbol.id().clone())
            .collect()
    }

    /// The one symbol `target` names.
    fn symbol_nodes(&self, target: &str) -> Result<SymbolRef, Failure> {
        let exact: Vec<&CodeSymbol> = self
            .catalog
            .iter()
            .filter(|symbol| symbol.scip_id() == Some(target))
            .collect();
        if !exact.is_empty() {
            return one(&exact).map(|symbol| symbol.id().clone());
        }
        let mut qualified: Option<Vec<&CodeSymbol>> = None;
        if let Some((root, key)) = target.split_once("::") {
            if self
                .catalog
                .iter()
                .any(|symbol| symbol.id().project().as_str() == root)
            {
                qualified = Some(
                    self.catalog
                        .iter()
                        .filter(|symbol| {
                            symbol.id().project().as_str() == root && symbol.human_key() == key
                        })
                        .collect(),
                );
            } else if matches!(root, "crate" | "self" | "super") {
                qualified = Some(
                    self.catalog
                        .iter()
                        .filter(|symbol| symbol.human_key() == key)
                        .collect(),
                );
            }
        }
        if let Some(candidates) = qualified {
            return one(&candidates).map(|symbol| symbol.id().clone());
        }
        let bare: Vec<&CodeSymbol> = self
            .catalog
            .iter()
            .filter(|symbol| symbol.human_key() == target)
            .collect();
        one(&bare).map(|symbol| symbol.id().clone())
    }

    /// The deps hash of a symbol, from the edges the caller supplied.
    ///
    /// A referenced symbol contributes its signature hash. A reference the
    /// catalog does not hold, or whose file cannot be hashed, contributes its
    /// name: a generated dependency must not make the caller unknown, and its
    /// name is stable until the reference itself is rewritten.
    fn deps_of(&self, symbol: &SymbolRef) -> Hash {
        let Some(edges) = self.dependencies.get(symbol) else {
            return deps_hash(Vec::new());
        };
        let mut entries: Vec<(String, Option<Hash>)> = Vec::new();
        for edge in edges {
            match edge {
                Dependency::Symbol(target) => {
                    let signature = self.by_id.get(target).copied().and_then(|index| {
                        let definition = &self.catalog[index];
                        let file = self.file(definition.file()).ok()?;
                        file.signature(definition.range()).ok()
                    });
                    entries.push((target.to_string(), signature));
                }
                Dependency::Named(name) => entries.push((name.clone(), None)),
            }
        }
        deps_hash(entries)
    }

    /// A file's scanner state, read once per compile.
    fn file(&self, path: &str) -> Result<Rc<SourceFile>, Failure> {
        if let Some(cached) = self.files.borrow().get(path) {
            return cached.clone().map_err(Failure::Unhashable);
        }
        let Some(sources) = &self.sources else {
            return Err(Failure::Unhashable(UnknownReason::MissingSource));
        };
        let state = sources.read(path).map_or_else(
            || Err(UnknownReason::MissingSource),
            |text| {
                SourceFile::parse(path, &text)
                    .map(Rc::new)
                    .map_err(|defect| unknown_reason(&defect))
            },
        );
        self.files
            .borrow_mut()
            .insert(path.to_owned(), state.clone());
        state.map_err(Failure::Unhashable)
    }

    /// The fence's language and text for a snippet claim.
    fn fence(
        note: &NoteDocument,
        seed: &Seed,
        definition: &CodeSymbol,
    ) -> Result<(Language, String), Failure> {
        let Origin::Snippet { fence } = seed.origin else {
            return Err(Failure::Unresolved(UnknownReason::NotASnippet));
        };
        let document = Document::parse(&note.source)
            .map_err(|_| Failure::Unhashable(UnknownReason::Unparsed))?;
        let (info, text) = find_fence(document.blocks(), fence)
            .ok_or(Failure::Unhashable(UnknownReason::Unparsed))?;
        let language = info
            .as_deref()
            .and_then(Language::of_fence)
            .or_else(|| Language::of_path(definition.file()))
            .ok_or(Failure::Unhashable(UnknownReason::UnsupportedLanguage))?;
        Ok((language, text))
    }

    /// Every catalog symbol no reviewed claim names.
    fn uncovered(&self, claims: &[CompiledClaim]) -> Vec<Uncovered> {
        let mut covered: BTreeSet<SymbolRef> = BTreeSet::new();
        for claim in claims {
            if !claim.status.is_covered() {
                continue;
            }
            if let Some(fingerprint) = &claim.fingerprint {
                covered.extend(fingerprint.nodes().keys().cloned());
            }
        }
        let mut uncovered: Vec<Uncovered> = self
            .catalog
            .iter()
            .filter(|symbol| !covered.contains(symbol.id()))
            .map(|symbol| Uncovered {
                symbol: symbol.id().clone(),
                file: symbol.file().to_owned(),
            })
            .collect();
        uncovered.sort_by(|left, right| {
            (left.file.as_str(), &left.symbol).cmp(&(right.file.as_str(), &right.symbol))
        });
        uncovered
    }
}

/// One claim about to be compiled.
#[derive(Clone, Debug)]
struct Seed {
    note: NotePath,
    line: usize,
    selector: Selector,
    origin: Origin,
    id: ClaimId,
    kind: ClaimKind,
}

/// What a resolve produced.
struct Outcome {
    fingerprint: ClaimFingerprint,
    snippet_matched: bool,
}

/// Why a resolve did not produce a fingerprint.
#[derive(Clone, Copy, Debug)]
enum Failure {
    /// Nothing the claim names exists, or the selector is not one this crate
    /// resolves.
    Unresolved(UnknownReason),
    /// Something was found and cannot be hashed.
    Unhashable(UnknownReason),
}

impl Failure {
    const fn reason(self) -> UnknownReason {
        match self {
            Self::Unresolved(reason) | Self::Unhashable(reason) => reason,
        }
    }
}

/// The one element of `candidates`, ambiguous when there are more.
fn one<'a>(candidates: &[&'a CodeSymbol]) -> Result<&'a CodeSymbol, Failure> {
    match candidates.len() {
        0 => Err(Failure::Unresolved(UnknownReason::NoSuchSymbol)),
        1 => candidates
            .first()
            .copied()
            .ok_or(Failure::Unresolved(UnknownReason::NoSuchSymbol)),
        _ => Err(Failure::Unresolved(UnknownReason::Ambiguous)),
    }
}

/// The compiler's reason for a hash the scanner could not take.
const fn unknown_reason(defect: &HashDefect) -> UnknownReason {
    match defect {
        HashDefect::UnsupportedLanguage(_) => UnknownReason::UnsupportedLanguage,
        HashDefect::Generated => UnknownReason::Generated,
        HashDefect::Macro => UnknownReason::Macro,
        HashDefect::Unparsed(_) => UnknownReason::Unparsed,
        HashDefect::Unlocated => UnknownReason::Unlocated,
        HashDefect::Empty | HashDefect::NotAHash(_) => UnknownReason::Empty,
    }
}

/// Compare a reviewed fingerprint with the current one.
fn compare(locked: &ClaimFingerprint, current: &Outcome) -> (Status, Option<Detail>) {
    let now = current.fingerprint.nodes();
    let then = locked.nodes();
    let added: Vec<SymbolRef> = now
        .keys()
        .filter(|symbol| !then.contains_key(*symbol))
        .cloned()
        .collect();
    let removed: Vec<SymbolRef> = then
        .keys()
        .filter(|symbol| !now.contains_key(*symbol))
        .cloned()
        .collect();
    if !added.is_empty() || !removed.is_empty() {
        return (
            Status::Stale(StaleReason::Body),
            Some(Detail::Membership { added, removed }),
        );
    }
    let mut strongest: Option<(StaleReason, SymbolRef)> = None;
    for (symbol, node) in now {
        let Some(reviewed) = then.get(symbol) else {
            continue;
        };
        let moved = if node.signature() != reviewed.signature() {
            Some(StaleReason::Signature)
        } else if node.body() != reviewed.body() {
            Some(StaleReason::Body)
        } else if node.snippet() != reviewed.snippet() {
            Some(StaleReason::Snippet)
        } else if node.deps() != reviewed.deps() {
            Some(StaleReason::Dependency)
        } else {
            None
        };
        if let Some(reason) = moved
            && strongest.as_ref().is_none_or(|(best, _)| reason < *best)
        {
            strongest = Some((reason, symbol.clone()));
        }
    }
    if let Some((reason, symbol)) = strongest {
        return (Status::Stale(reason), Some(Detail::Node { symbol, reason }));
    }
    if !current.snippet_matched {
        return (Status::Stale(StaleReason::Snippet), Some(Detail::Snippet));
    }
    (Status::Fresh, None)
}

/// The key a refusal is sorted by.
fn refusal_key(refusal: &Refusal) -> (&str, usize, String) {
    match refusal {
        Refusal::ThirdPartySymbol {
            note, line, target, ..
        }
        | Refusal::ClaimsTarget {
            note, line, target, ..
        }
        | Refusal::ClaimsConflict {
            note, line, target, ..
        } => (note.as_str(), *line, target.clone()),
        Refusal::Visibility { note, line, .. } | Refusal::Category { note, line, .. } => {
            (note.as_str(), *line, String::new())
        }
        Refusal::Note { note, defect } => (note.as_str(), defect.line(), String::new()),
    }
}

/// Read one note's claims, as the coverage compiler reads them.
///
/// The `ai:` block's claims come first in document order, then the top-level
/// `claims:` list. A target declared with two kinds is a refusal rather than
/// two claims; a section claim declared twice is one claim.
fn read_note(note: &NoteDocument) -> (Vec<Seed>, Vec<Refusal>) {
    let (document, declarations) = match read_declarations(note) {
        Ok(pair) => pair,
        Err(refusals) => return (Vec::new(), refusals),
    };
    let mut refusals = declared_conflicts(note, &document, &declarations);
    let (accepted, mut claim_refusals) = read_claims(note, &document, &declarations);
    refusals.append(&mut claim_refusals);
    (seeds_of(note, accepted), refusals)
}

/// Parse the note and its `ai:` block, or the refusal that stopped it.
///
/// A document that does not parse is still handed to the declarations parser:
/// when both refuse, the `ai:` block's error is the one a reader can act on,
/// and it is the one returned.
fn read_declarations(note: &NoteDocument) -> Result<(Document, AiDeclarations), Vec<Refusal>> {
    let document = Document::parse(&note.source);
    let declarations = AiDeclarations::parse(&note.path, &note.source);
    match (document, declarations) {
        (Ok(document), Ok(declarations)) => Ok((document, declarations)),
        (_, Err(error)) => Err(vec![Refusal::Note {
            note: note.path.clone(),
            defect: Box::new(error),
        }]),
        (Err(_), Ok(_)) => Err(Vec::new()),
    }
}

/// The refusals where the top-level frontmatter disagrees with the `ai:` block.
fn declared_conflicts(
    note: &NoteDocument,
    document: &Document,
    declarations: &AiDeclarations,
) -> Vec<Refusal> {
    let mut refusals: Vec<Refusal> = Vec::new();
    if let Some(frontmatter) = document.frontmatter() {
        let ai_line = frontmatter
            .get("ai")
            .map_or(0, crate::replen_vault::Entry::line);
        if let (Some(top), Some(declared)) =
            (frontmatter.scalar("visibility"), declarations.visibility())
            && top != declared
        {
            refusals.push(Refusal::Visibility {
                note: note.path.clone(),
                line: ai_line,
                top: top.to_owned(),
                declared: declared.to_owned(),
            });
        }
        if let (Some(top), Some(declared)) =
            (frontmatter.scalar("category"), declarations.category())
            && top != declared
        {
            refusals.push(Refusal::Category {
                note: note.path.clone(),
                line: ai_line,
                top: top.to_owned(),
                declared: declared.to_owned(),
            });
        }
    }
    refusals
}

/// Every declaration the note makes, in document order, and its refusals.
type Accepted = Vec<(Selector, Origin, usize, ClaimKind)>;

fn read_claims(
    note: &NoteDocument,
    document: &Document,
    declarations: &AiDeclarations,
) -> (Accepted, Vec<Refusal>) {
    let mut accepted: Accepted = Vec::new();
    let mut kinds: BTreeMap<String, ClaimKind> = BTreeMap::new();
    let mut refusals: Vec<Refusal> = Vec::new();
    for claim in declarations.claims() {
        accept_claim(
            note,
            claim.selector().clone(),
            claim.origin(),
            claim.line(),
            &mut kinds,
            &mut accepted,
            &mut refusals,
        );
    }
    if let Some(frontmatter) = document.frontmatter() {
        let line = frontmatter
            .get("claims")
            .map_or(0, crate::replen_vault::Entry::line);
        for target in frontmatter.list("claims") {
            match infer_selector(target) {
                Ok(selector) => accept_claim(
                    note,
                    selector,
                    Origin::Frontmatter,
                    line,
                    &mut kinds,
                    &mut accepted,
                    &mut refusals,
                ),
                Err(defect) => refusals.push(Refusal::ClaimsTarget {
                    note: note.path.clone(),
                    line,
                    target: target.to_owned(),
                    defect,
                }),
            }
        }
    }
    (accepted, refusals)
}

/// Turn the accepted declarations into seeds, numbered in document order.
fn seeds_of(note: &NoteDocument, accepted: Accepted) -> Vec<Seed> {
    let mut seeds: Vec<Seed> = Vec::new();
    let mut seen: BTreeSet<ClaimId> = BTreeSet::new();
    let mut ordinals: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for (selector, origin, line, kind) in accepted {
        let snippet = matches!(origin, Origin::Snippet { .. });
        let ordinal = if snippet {
            let key = (
                kind.as_str().to_owned(),
                selector.target().to_owned(),
                selector.ast().unwrap_or("").to_owned(),
            );
            let slot = ordinals.entry(key).or_insert(0);
            let value = *slot;
            *slot += 1;
            value
        } else {
            0
        };
        let identity = format!(
            "{}\u{0}{}\u{0}{}\u{0}{}\u{0}{}\u{0}{ordinal}",
            note.path,
            if snippet { "snippet" } else { "section" },
            kind.as_str(),
            selector.target(),
            selector.ast().unwrap_or("")
        );
        let id = ClaimId::of(&identity);
        if !seen.insert(id.clone()) {
            continue;
        }
        seeds.push(Seed {
            note: note.path.clone(),
            line,
            selector,
            origin,
            id,
            kind,
        });
    }
    seeds
}

/// Add one declaration to the note's claim set, or refuse it.
fn accept_claim(
    note: &NoteDocument,
    selector: Selector,
    origin: Origin,
    line: usize,
    kinds: &mut BTreeMap<String, ClaimKind>,
    accepted: &mut Vec<(Selector, Origin, usize, ClaimKind)>,
    refusals: &mut Vec<Refusal>,
) {
    let kind = kind_of(&selector);
    let target = selector.target().to_owned();
    match kinds.get(&target) {
        Some(existing) if *existing != kind => {
            refusals.push(Refusal::ClaimsConflict {
                note: note.path.clone(),
                line,
                target,
                first: existing.as_str(),
                second: kind.as_str(),
            });
            return;
        }
        // A section claim declared twice is one claim; a snippet is one fence
        // and is told apart by its ordinal.
        Some(_) if !matches!(origin, Origin::Snippet { .. }) => return,
        _ => {
            kinds.insert(target, kind);
        }
    }
    accepted.push((selector, origin, line, kind));
}

/// The lockfile kind a selector names.
const fn kind_of(selector: &Selector) -> ClaimKind {
    match selector {
        Selector::Symbol(_) => ClaimKind::Symbol,
        Selector::File { .. } => ClaimKind::File,
        Selector::Path(_) => ClaimKind::Path,
        Selector::Query(_) => ClaimKind::Query,
    }
}

/// Infer a coverage selector from a top-level `claims:` target.
///
/// The vault's own rule: a target with `::` names a symbol, a target with a
/// glob metacharacter names a path, and anything else is a file. The inferred
/// selector goes through the same grammar as `ai.covers:`, so a target the
/// grammar refuses is refused here too instead of becoming a third dialect.
fn infer_selector(target: &str) -> Result<Selector, SelectorDefect> {
    let spelling = if target.contains("::") {
        format!("symbol: {target}")
    } else if target.contains(['*', '?', '[']) {
        format!("path: {target}")
    } else {
        format!("file: {target}")
    };
    Selector::parse_kinded(&spelling)
}

/// Find the fence that opens on `line`, with its info language and body.
fn find_fence(blocks: &[Block], line: usize) -> Option<(Option<String>, String)> {
    for block in blocks {
        match block {
            Block::Fence(fence) if fence.line == line => {
                let text = fence
                    .content
                    .iter()
                    .map(crate::replen_vault::Line::text)
                    .collect::<Vec<_>>()
                    .join("\n");
                return Some((fence.language.clone(), text));
            }
            Block::Callout(callout) => {
                if let Some(found) = find_fence(&callout.children, line) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod support {
    //! The fixture world the resolver and lockfile tests share.

    use std::collections::{BTreeMap, BTreeSet};
    use std::error::Error;
    use std::path::Path as FsPath;

    use crate::replen_graph::{ProjectKey, Range, SymbolRef, local_key};
    use crate::replen_vault::{CodeSymbol, NotePath, Vocabulary};

    use crate::replen_coverage::lock::Lockfile;
    use crate::replen_coverage::resolve::{Compiler, Dependency, MemorySources, NoteDocument};

    /// The fixture tree.
    pub const ROOT: &str = concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"),
        "/../../fixtures/coverage"
    );

    type Fallible<T> = Result<T, Box<dyn Error>>;

    /// One committed fixture.
    pub fn fixture(relative: &str) -> Fallible<String> {
        let path = FsPath::new(ROOT).join(relative);
        std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()).into())
    }

    /// A committed note under `internal/coverage/`.
    pub fn note(name: &str) -> Fallible<NoteDocument> {
        note_in("internal", name)
    }

    /// A committed note under `<folder>/coverage/`.
    pub fn note_in(folder: &str, name: &str) -> Fallible<NoteDocument> {
        let source = fixture(&format!("notes/{name}"))?;
        let path = NotePath::parse(&format!("{folder}/coverage/{name}"))?;
        Ok(NoteDocument::new(path, source))
    }

    /// The fixture sources, with the three variants substituted in.
    pub fn sources(rust: &str, python: &str, cpp: &str) -> Fallible<MemorySources> {
        let mut sources = MemorySources::new();
        sources.insert(
            "sources/rust/lib.rs",
            fixture(&format!("sources/rust/{rust}"))?,
        );
        sources.insert(
            "sources/python/mod.py",
            fixture(&format!("sources/python/{python}"))?,
        );
        sources.insert(
            "sources/cpp/load.cc",
            fixture(&format!("sources/cpp/{cpp}"))?,
        );
        sources.insert(
            "sources/rust/generated.rs",
            fixture("sources/rust/generated.rs")?,
        );
        sources.insert("sources/rust/macros.rs", fixture("sources/rust/macros.rs")?);
        Ok(sources)
    }

    /// A symbol identity as the graph spells it.
    pub fn id(project: &str, file: &str, human: &str) -> Fallible<SymbolRef> {
        let project = ProjectKey::parse(project)?;
        Ok(SymbolRef::new(&project, local_key(file, human))?)
    }

    /// The catalog of the fixture world, over the variant texts.
    pub fn catalog(rust: &str, python: &str, cpp: &str) -> Fallible<Vec<CodeSymbol>> {
        let mut symbols = Vec::new();
        let generated = fixture("sources/rust/generated.rs")?;
        let macros = fixture("sources/rust/macros.rs")?;
        for (project, file, human, span) in [
            (
                "kernel",
                "sources/rust/lib.rs",
                "open",
                brace_span(rust, "pub fn open")?,
            ),
            (
                "kernel",
                "sources/rust/lib.rs",
                "helper",
                brace_span(rust, "pub fn helper")?,
            ),
            (
                "kernel",
                "sources/rust/lib.rs",
                "caller",
                brace_span(rust, "pub fn caller")?,
            ),
            (
                "kernel",
                "sources/rust/generated.rs",
                "generated",
                brace_span(&generated, "pub fn generated")?,
            ),
            (
                "kernel",
                "sources/rust/macros.rs",
                "made",
                brace_span(&macros, "pub fn made")?,
            ),
            (
                "runtime",
                "sources/python/mod.py",
                "open",
                python_span(python, "open")?,
            ),
            (
                "runtime",
                "sources/python/mod.py",
                "helper",
                python_span(python, "helper")?,
            ),
            (
                "net",
                "sources/cpp/load.cc",
                "load",
                brace_span(cpp, "int load")?,
            ),
        ] {
            symbols.push(CodeSymbol::new(
                id(project, file, human)?,
                human,
                file,
                span,
            )?);
        }
        symbols.sort_by(|left, right| left.id().cmp(right.id()));
        Ok(symbols)
    }

    /// The workspace's projects.
    pub fn vocabulary() -> Vocabulary {
        Vocabulary::new().with_projects(["kernel", "runtime", "net"])
    }

    /// `caller` directly references `helper`.
    pub fn dependencies() -> Fallible<BTreeMap<SymbolRef, Vec<Dependency>>> {
        let mut map = BTreeMap::new();
        map.insert(
            id("kernel", "sources/rust/lib.rs", "caller")?,
            vec![Dependency::Symbol(id(
                "kernel",
                "sources/rust/lib.rs",
                "helper",
            )?)],
        );
        Ok(map)
    }

    /// The public-API manifest.
    pub fn public_api() -> Fallible<BTreeSet<SymbolRef>> {
        Ok(BTreeSet::from([
            id("kernel", "sources/rust/lib.rs", "open")?,
            id("net", "sources/cpp/load.cc", "load")?,
        ]))
    }

    /// A compiler over the fixture world.
    pub fn world(rust: &str, python: &str, cpp: &str) -> Fallible<Compiler> {
        world_dropping(rust, python, cpp, None)
    }

    /// A compiler over the fixture world, without one symbol.
    pub fn world_dropping(
        rust: &str,
        python: &str,
        cpp: &str,
        drop: Option<&str>,
    ) -> Fallible<Compiler> {
        let rust_text = fixture(&format!("sources/rust/{rust}"))?;
        let python_text = fixture(&format!("sources/python/{python}"))?;
        let cpp_text = fixture(&format!("sources/cpp/{cpp}"))?;
        let mut catalog = catalog(&rust_text, &python_text, &cpp_text)?;
        if let Some(drop) = drop {
            catalog.retain(|symbol| symbol.human_key() != drop);
        }
        let compiler = Compiler::new(catalog, Box::new(sources(rust, python, cpp)?))
            .with_vocabulary(vocabulary())
            .with_dependencies(dependencies()?)
            .with_public_api(public_api()?);
        Ok(compiler)
    }

    /// Compile and review every claim of `notes`, returning the lockfile.
    pub fn review_all(
        compiler: &Compiler,
        notes: &[NoteDocument],
        commit: &str,
    ) -> Fallible<Lockfile> {
        let mut lock = Lockfile::new();
        let first = compiler.compile(notes, &lock);
        for claim in first.claims() {
            let note = notes
                .iter()
                .find(|note| note.path() == claim.note())
                .ok_or_else(|| format!("{} is not in the note set", claim.note()))?;
            let reviewed = compiler.review(note, claim.id(), commit)?;
            lock.mark_reviewed(&reviewed);
        }
        let second = compiler.compile(notes, &lock);
        lock.apply(&second);
        Ok(lock)
    }

    /// The range of the brace-delimited definition that starts at `marker`.
    fn brace_span(text: &str, marker: &str) -> Fallible<Range> {
        let start = text
            .find(marker)
            .ok_or_else(|| format!("`{marker}` is not in the fixture"))?;
        let tail = &text[start..];
        let stop = tail
            .find("\n}\n")
            .ok_or_else(|| format!("`{marker}` has no closing brace at column zero"))?;
        span(text, start, start + stop + 3)
    }

    /// The range of the Python definition `name`, up to the next definition.
    fn python_span(text: &str, name: &str) -> Fallible<Range> {
        let marker = format!("def {name}");
        let start = text
            .find(&marker)
            .ok_or_else(|| format!("`{marker}` is not in the fixture"))?;
        let tail = &text[start..];
        let mut end = tail[1..]
            .find("\ndef ")
            .map_or(text.len(), |next| start + next + 1);
        while end > start && text.as_bytes()[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        span(text, start, end)
    }

    /// The graph range between two byte offsets.
    fn span(text: &str, start: usize, end: usize) -> Fallible<Range> {
        let position = |offset: usize| -> Fallible<(u32, u32)> {
            let before = &text[..offset];
            let line = u32::try_from(before.matches('\n').count())?;
            let column = offset - before.rfind('\n').map_or(0, |at| at + 1);
            Ok((line, u32::try_from(column)?))
        };
        let (start_line, start_col) = position(start)?;
        let (end_line, end_col) = position(end)?;
        Ok(Range::new(start_line, start_col, end_line, end_col)?)
    }
}

#[cfg(test)]
mod resolve_tests {
    use std::collections::BTreeMap;
    use std::error::Error;

    use crate::replen_graph::SymbolRef;

    use super::support::{self, note};
    use super::*;
    use crate::replen_coverage::lock::Lockfile;

    type Test = Result<(), Box<dyn Error>>;

    /// The claim in `note` whose target is `target`.
    fn claim_in<'a>(
        report: &'a CompileReport,
        note: &str,
        target: &str,
    ) -> Result<&'a CompiledClaim, Box<dyn Error>> {
        report
            .claims()
            .iter()
            .find(|claim| claim.note().as_str().ends_with(note) && claim.target() == target)
            .ok_or_else(|| format!("no claim for `{target}` in {note}").into())
    }

    /// The status of the claim in `note` whose target is `target`.
    fn status_in(
        report: &CompileReport,
        note: &str,
        target: &str,
    ) -> Result<Status, Box<dyn Error>> {
        Ok(claim_in(report, note, target)?.status())
    }

    /// The first claim of a one-claim report.
    fn only(report: &CompileReport) -> Result<&CompiledClaim, Box<dyn Error>> {
        report
            .claims()
            .first()
            .ok_or_else(|| String::from("the report holds no claim").into())
    }

    /// Whether `symbol` is in the report's uncovered list.
    fn uncovered(report: &CompileReport, symbol: &str) -> bool {
        report
            .uncovered()
            .iter()
            .any(|row| row.symbol().to_string() == symbol)
    }

    /// The symbol identity the fixture world uses.
    fn symbol(project: &str, file: &str, human: &str) -> Result<SymbolRef, Box<dyn Error>> {
        support::id(project, file, human)
    }

    #[test]
    fn status_matrix_every_status_has_a_fixture() -> Test {
        let notes = vec![
            note("open.md")?,
            note("caller.md")?,
            note("snippet.md")?,
            note("file.md")?,
            note("path.md")?,
        ];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;

        // fresh
        let report = world.compile(&notes, &lock);
        assert!(report.is_clean(), "refusals: {:?}", report.refusals());
        for claim in report.claims() {
            assert_eq!(
                claim.status(),
                Status::Fresh,
                "{}:{} {} should be fresh",
                claim.note(),
                claim.line(),
                claim.target()
            );
        }

        // draft: the same claim with no reviewed row.
        let draft = world.compile(&[note("open.md")?], &Lockfile::new());
        assert_eq!(only(&draft)?.status(), Status::Draft);

        // stale:signature
        let signature = support::world("signature.rs", "mod.py", "load.cc")?;
        let report = signature.compile(&notes, &lock);
        assert_eq!(
            status_in(&report, "open.md", "kernel::open")?,
            Status::Stale(StaleReason::Signature)
        );

        // stale:body
        let body = support::world("body.rs", "mod.py", "load.cc")?;
        let report = body.compile(&notes, &lock);
        assert_eq!(
            status_in(&report, "open.md", "kernel::open")?,
            Status::Stale(StaleReason::Body)
        );

        // stale:snippet: the fence's own text moved.
        let snippet = note("snippet.md")?;
        let edited = NoteDocument::new(
            snippet.path().clone(),
            snippet.source().replace("attempts += 1;", "attempts += 2;"),
        );
        let report = world.compile(&[edited], &lock);
        assert_eq!(only(&report)?.status(), Status::Stale(StaleReason::Snippet));

        // stale:dependency: the callee's signature moved, the caller did not.
        let dependency = support::world("dep.rs", "mod.py", "load.cc")?;
        let report = dependency.compile(&[note("caller.md")?], &lock);
        assert_eq!(
            only(&report)?.status(),
            Status::Stale(StaleReason::Dependency)
        );

        // orphaned: reviewed when it resolved, then the symbol is gone.
        let orphan_lock = support::review_all(&world, &[note("orphan.md")?], "8f1c2a4")?;
        let without = support::world_dropping("lib.rs", "mod.py", "load.cc", Some("helper"))?;
        let report = without.compile(&[note("orphan.md")?], &orphan_lock);
        assert_eq!(only(&report)?.status(), Status::Orphaned);

        // unknown: one fixture per reason a hash cannot be trusted to a guess.
        for (name, reason) in [
            ("generated.md", UnknownReason::Generated),
            ("macro.md", UnknownReason::Macro),
            ("absent.md", UnknownReason::NoSuchSymbol),
            ("ambiguous.md", UnknownReason::Ambiguous),
        ] {
            let report = world.compile(&[note(name)?], &Lockfile::new());
            assert_eq!(
                only(&report)?.status(),
                Status::Unknown(reason),
                "{name} should be unknown({})",
                reason.as_str()
            );
        }

        // uncovered: an unclaimed symbol, and an unknown claim never covers.
        let report = world.compile(&[note("generated.md")?], &Lockfile::new());
        assert!(uncovered(&report, "kernel:sources/rust/lib.rs#helper"));
        assert!(uncovered(
            &report,
            "kernel:sources/rust/generated.rs#generated"
        ));
        let row = report
            .uncovered()
            .iter()
            .find(|row| row.symbol().to_string() == "kernel:sources/rust/lib.rs#helper")
            .ok_or("the helper is uncovered")?;
        assert_eq!(row.status(), Status::Uncovered);
        assert!(!row.status().is_covered());
        Ok(())
    }

    #[test]
    fn resolve_a_cosmetic_change_keeps_fresh_per_language() -> Test {
        let notes = vec![note("open.md")?, note("python.md")?, note("cpp.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;

        let cosmetic = support::world("cosmetic.rs", "cosmetic.py", "cosmetic.cc")?;
        let report = cosmetic.compile(&notes, &lock);
        assert!(report.is_clean(), "refusals: {:?}", report.refusals());
        for claim in report.claims() {
            assert_eq!(
                claim.status(),
                Status::Fresh,
                "a cosmetic edit should not flip {} in {}",
                claim.target(),
                claim.note()
            );
        }
        Ok(())
    }

    #[test]
    fn resolve_a_rename_keeps_a_symbol_claim_fresh() -> Test {
        let notes = vec![note("open.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;

        let renamed = support::world("cosmetic.rs", "mod.py", "load.cc")?;
        let report = renamed.compile(&notes, &lock);
        assert_eq!(only(&report)?.status(), Status::Fresh);
        Ok(())
    }

    #[test]
    fn resolve_a_rename_makes_a_snippet_stale() -> Test {
        let notes = vec![note("snippet.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;

        // The body hash ignores the rename; the fence is what a reader copies,
        // and it still shows `attempts` while the source says `tries`.
        let renamed = support::world("cosmetic.rs", "mod.py", "load.cc")?;
        let report = renamed.compile(&notes, &lock);
        assert_eq!(only(&report)?.status(), Status::Stale(StaleReason::Snippet));
        assert_eq!(only(&report)?.detail(), Some(&Detail::Snippet));
        Ok(())
    }

    #[test]
    fn resolve_a_snippet_matches_an_excerpt() -> Test {
        let notes = vec![note("snippet.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;
        let report = world.compile(&notes, &lock);
        assert_eq!(only(&report)?.status(), Status::Fresh);
        Ok(())
    }

    #[test]
    fn resolve_third_party_symbol_is_refused_by_name() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("third-party.md")?], &Lockfile::new());
        assert_eq!(report.claims().len(), 0);
        match report.refusals().first() {
            Some(Refusal::ThirdPartySymbol { root, target, .. }) => {
                assert_eq!(root, "nix");
                assert_eq!(target, "nix::sys::signal::kill");
            }
            other => return Err(format!("expected a third-party refusal, got {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn resolve_a_local_wrapper_is_accepted() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("open.md")?], &Lockfile::new());
        assert!(report.is_clean(), "refusals: {:?}", report.refusals());
        assert_eq!(only(&report)?.target(), "kernel::open");
        Ok(())
    }

    #[test]
    fn resolve_visibility_conflict_is_refused() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(
            &[support::note_in("public", "visibility.md")?],
            &Lockfile::new(),
        );
        match report.refusals().first() {
            Some(Refusal::Visibility { top, declared, .. }) => {
                assert_eq!(top, "public");
                assert_eq!(declared, "internal");
            }
            other => return Err(format!("expected a visibility refusal, got {other:?}").into()),
        }
        // The claim is still compiled and visible; the refusal is what fails
        // the compile, not a silently dropped claim.
        assert_eq!(only(&report)?.status(), Status::Draft);
        Ok(())
    }

    #[test]
    fn resolve_category_conflict_is_refused() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("category.md")?], &Lockfile::new());
        match report.refusals().first() {
            Some(Refusal::Category { top, declared, .. }) => {
                assert_eq!(top, "kernel");
                assert_eq!(declared, "other");
            }
            other => return Err(format!("expected a category refusal, got {other:?}").into()),
        }
        assert_eq!(only(&report)?.status(), Status::Draft);
        Ok(())
    }

    #[test]
    fn resolve_an_invalid_claims_target_is_refused() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("invalid-claims.md")?], &Lockfile::new());
        match report.refusals().first() {
            Some(Refusal::ClaimsTarget { target, .. }) => {
                assert_eq!(target, "../../etc/passwd");
            }
            other => return Err(format!("expected a claims target refusal, got {other:?}").into()),
        }
        assert_eq!(report.claims().len(), 0);
        Ok(())
    }

    #[test]
    fn resolve_the_claims_list_is_read_as_coverage() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("claims.md")?], &Lockfile::new());
        let claim = only(&report)?;
        assert_eq!(claim.kind(), ClaimKind::Symbol);
        assert_eq!(claim.target(), "kernel::open");
        assert_eq!(claim.status(), Status::Draft);
        Ok(())
    }

    #[test]
    fn resolve_the_same_target_in_both_vocabularies_is_one_claim() -> Test {
        let source = support::fixture("notes/claims.md")?.replace(
            "claims:\n  - kernel::open",
            "claims:\n  - kernel::open\nai:\n  covers:\n    - symbol: kernel::open",
        );
        let note = NoteDocument::new(NotePath::parse("internal/coverage/claims.md")?, source);
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note], &Lockfile::new());
        assert_eq!(report.claims().len(), 1);
        assert_eq!(only(&report)?.target(), "kernel::open");
        Ok(())
    }

    #[test]
    fn resolve_a_new_claim_is_draft_even_in_a_reviewed_note() -> Test {
        let notes = vec![note("open.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;

        let original = note("open.md")?;
        let reviewed = world.compile(std::slice::from_ref(&original), &lock);
        let edited = NoteDocument::new(
            original.path().clone(),
            original
                .source()
                .replace("symbol: kernel::open", "symbol: kernel::helper"),
        );
        let report = world.compile(&[edited], &lock);
        assert_eq!(only(&report)?.status(), Status::Draft);
        assert_ne!(only(&report)?.id(), only(&reviewed)?.id());
        Ok(())
    }

    #[test]
    fn resolve_a_claims_conflict_is_refused() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("mixed.md")?], &Lockfile::new());
        match report.refusals().first() {
            Some(Refusal::ClaimsConflict {
                target,
                first,
                second,
                ..
            }) => {
                assert_eq!(target, "sources/rust/lib.rs");
                assert_eq!(*first, "path");
                assert_eq!(*second, "file");
            }
            other => return Err(format!("expected a claims conflict, got {other:?}").into()),
        }
        // The `ai.covers` declaration is authoritative; the conflicting
        // `claims` entry is the one refused.
        assert_eq!(report.claims().len(), 1);
        assert_eq!(only(&report)?.kind(), ClaimKind::Path);
        Ok(())
    }

    #[test]
    fn resolve_a_file_claim_aggregates_its_symbols() -> Test {
        let notes = vec![note("file.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;
        let report = world.compile(&notes, &lock);
        let claim = only(&report)?;
        assert_eq!(claim.fingerprint().map_or(0, |f| f.nodes().len()), 3);
        assert_eq!(claim.status(), Status::Fresh);

        let body = support::world("body.rs", "mod.py", "load.cc")?;
        let report = body.compile(&notes, &lock);
        assert_eq!(only(&report)?.status(), Status::Stale(StaleReason::Body));

        let ast = world.compile(&[note("ast.md")?], &Lockfile::new());
        assert_eq!(
            only(&ast)?.status(),
            Status::Unknown(UnknownReason::AstSelector)
        );
        Ok(())
    }

    #[test]
    fn resolve_a_path_claim_globs_the_catalog() -> Test {
        let notes = vec![note("path.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;
        let report = world.compile(&notes, &lock);
        let claim = only(&report)?;
        assert_eq!(claim.fingerprint().map_or(0, |f| f.nodes().len()), 2);
        assert_eq!(claim.status(), Status::Fresh);

        let body = support::world("lib.rs", "body.py", "load.cc")?;
        let report = body.compile(&notes, &lock);
        assert_eq!(only(&report)?.status(), Status::Stale(StaleReason::Body));
        Ok(())
    }

    /// A note whose only claim is `path: <selector>`.
    fn note_with_path(selector: &str) -> Result<NoteDocument, Box<dyn Error>> {
        let source = format!("---\ntitle: Selector\nai:\n  covers:\n    - path: {selector}\n---\n");
        Ok(NoteDocument::new(
            NotePath::parse("internal/coverage/selector.md")?,
            source,
        ))
    }

    #[test]
    fn resolve_a_path_selector_answers_with_the_plan_grammar() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        // The shared classes at the selector level, not only in the matcher's
        // table: `**` as zero or more directories, `*` inside one segment, `?`
        // for one character, and a class. These answers are the acceptance set
        // the retired local matcher produced; the route through
        // `crate::replen_plan::matches` keeps every one of them.
        for (selector, expected) in [
            ("sources/**/*.py", 2),
            ("sources/rust/l*.rs", 3),
            ("sources/rust/?ib.rs", 3),
            ("sources/[p]ython/mod.py", 2),
            ("sources/[q-s]ust/lib.rs", 3),
            ("sources/cpp/*.cc", 1),
        ] {
            let note = note_with_path(selector)?;
            let report = world.compile(std::slice::from_ref(&note), &Lockfile::new());
            let nodes = only(&report)?
                .fingerprint()
                .map_or(0, |fingerprint| fingerprint.nodes().len());
            assert_eq!(
                nodes, expected,
                "selector {selector:?} selected {nodes} nodes"
            );
        }
        Ok(())
    }

    #[test]
    fn resolve_a_reversed_class_range_follows_the_one_matcher() -> Test {
        // The one input class where the retired local matcher differed: it read
        // `[t-r]` as an empty range, so nothing matched; the plan reads a
        // reversed range as the ascending one, and its validator admits the
        // spelling. No note in this tree uses one, so this pins the single
        // grammar's answer at the selector level instead of leaving the corner
        // unstated.
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let note = note_with_path("sources/[t-r]ust/l?b.rs")?;
        let report = world.compile(std::slice::from_ref(&note), &Lockfile::new());
        let nodes = only(&report)?
            .fingerprint()
            .map_or(0, |fingerprint| fingerprint.nodes().len());
        assert_eq!(nodes, 3);
        Ok(())
    }

    #[test]
    fn resolve_a_query_needs_the_retrieval_set() -> Test {
        let query = note("query.md")?;
        let bare = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = bare.compile(std::slice::from_ref(&query), &Lockfile::new());
        assert_eq!(
            only(&report)?.status(),
            Status::Unknown(UnknownReason::QueryNotResolved)
        );

        let mut queries: BTreeMap<String, Vec<SymbolRef>> = BTreeMap::new();
        queries.insert(
            String::from("how the gate opens"),
            vec![
                symbol("kernel", "sources/rust/lib.rs", "open")?,
                symbol("kernel", "sources/rust/lib.rs", "helper")?,
            ],
        );
        let world = support::world("lib.rs", "mod.py", "load.cc")?.with_queries(queries);
        let lock = support::review_all(&world, std::slice::from_ref(&query), "8f1c2a4")?;
        let report = world.compile(std::slice::from_ref(&query), &lock);
        assert_eq!(only(&report)?.status(), Status::Fresh);
        assert_eq!(
            only(&report)?.fingerprint().map_or(0, |f| f.nodes().len()),
            2
        );
        Ok(())
    }

    #[test]
    fn resolve_an_ambiguous_bare_key_is_unknown() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("ambiguous.md")?], &Lockfile::new());
        assert_eq!(
            only(&report)?.status(),
            Status::Unknown(UnknownReason::Ambiguous)
        );
        Ok(())
    }

    #[test]
    fn resolve_an_unreviewed_unresolved_claim_stays_unknown() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let absent = note("absent.md")?;
        let mut lock = Lockfile::new();
        let first = world.compile(std::slice::from_ref(&absent), &lock);
        lock.apply(&first);
        // The compile wrote a draft row for the claim. A second compile must
        // not read that row as proof that the claim once resolved.
        let second = world.compile(std::slice::from_ref(&absent), &lock);
        assert_eq!(
            only(&second)?.status(),
            Status::Unknown(UnknownReason::NoSuchSymbol)
        );
        assert_eq!(only(&second)?.reviewed_commit(), None);
        Ok(())
    }

    #[test]
    fn resolve_an_ast_selector_is_unknown() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("ast.md")?], &Lockfile::new());
        assert_eq!(
            only(&report)?.status(),
            Status::Unknown(UnknownReason::AstSelector)
        );
        Ok(())
    }

    #[test]
    fn resolve_a_note_that_does_not_parse_is_refused() -> Test {
        let source =
            String::from("---\ntitle: Broken\nai:\n  covers:\n    - symbol: kernel::open\n");
        let note = NoteDocument::new(NotePath::parse("internal/broken.md")?, source);
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note], &Lockfile::new());
        assert_eq!(report.claims().len(), 0);
        assert!(matches!(
            report.refusals().first(),
            Some(Refusal::Note { .. })
        ));
        let message = report
            .refusals()
            .first()
            .ok_or("the note should be refused")?
            .to_string();
        assert_eq!(
            message.matches("internal/broken.md").count(),
            1,
            "the note path should be printed once: {message}"
        );
        Ok(())
    }

    #[test]
    fn resolve_prose_edits_do_not_change_a_status() -> Test {
        let notes = vec![note("open.md")?];
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let lock = support::review_all(&world, &notes, "8f1c2a4")?;

        let original = note("open.md")?;
        let edited = NoteDocument::new(
            original.path().clone(),
            original.source().replace(
                "The gate opens a path and says whether it succeeded.",
                "Entirely different prose, and a longer sentence about gates.",
            ),
        );
        let report = world.compile(&[edited], &lock);
        assert_eq!(only(&report)?.status(), Status::Fresh);
        Ok(())
    }

    #[test]
    fn resolve_review_needs_a_real_resolve() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;

        // A bad commit is refused before anything is resolved.
        let open = note("open.md")?;
        let report = world.compile(std::slice::from_ref(&open), &Lockfile::new());
        assert!(matches!(
            world.review(&open, only(&report)?.id(), "not-a-commit"),
            Err(ReviewRefusal::BadCommit(_))
        ));

        // A claim that never resolved cannot be marked reviewed.
        let absent = note("absent.md")?;
        let report = world.compile(std::slice::from_ref(&absent), &Lockfile::new());
        assert!(matches!(
            world.review(&absent, only(&report)?.id(), "8f1c2a4"),
            Err(ReviewRefusal::Unresolved(UnknownReason::NoSuchSymbol))
        ));

        // Nor can a generated symbol.
        let generated = note("generated.md")?;
        let report = world.compile(std::slice::from_ref(&generated), &Lockfile::new());
        assert!(matches!(
            world.review(&generated, only(&report)?.id(), "8f1c2a4"),
            Err(ReviewRefusal::Unresolved(UnknownReason::Generated))
        ));

        // Nor can a snippet whose fence no longer occurs in the source: the
        // cosmetic fixture renamed the local the fence still shows.
        let cosmetic = support::world("cosmetic.rs", "mod.py", "load.cc")?;
        let snippet = note("snippet.md")?;
        let report = cosmetic.compile(std::slice::from_ref(&snippet), &Lockfile::new());
        assert!(matches!(
            cosmetic.review(&snippet, only(&report)?.id(), "8f1c2a4"),
            Err(ReviewRefusal::SnippetMismatch)
        ));

        // A third-party claim is refused by name, even for review.
        let third_party = note("third-party.md")?;
        let (seeds, _) = read_note(&third_party);
        assert!(matches!(
            world.review(&third_party, &seeds[0].id, "8f1c2a4"),
            Err(ReviewRefusal::Refused(Refusal::ThirdPartySymbol { .. }))
        ));

        // The claim that resolves is reviewable, and the review records the
        // hash the compiler computed.
        let open_report = world.compile(std::slice::from_ref(&open), &Lockfile::new());
        let reviewed = world.review(&open, only(&open_report)?.id(), "8f1c2a4");
        assert!(
            reviewed.is_ok(),
            "a resolvable claim should review: {reviewed:?}"
        );
        Ok(())
    }

    #[test]
    fn resolve_disk_sources_stay_inside_the_root() -> Test {
        let sources = DiskSources::new(support::ROOT)?;
        assert!(sources.read("sources/rust/lib.rs").is_some());
        assert!(sources.read("../notes/open.md").is_none());
        assert!(sources.read("/etc/passwd").is_none());
        assert!(sources.read("sources/rust/missing.rs").is_none());
        Ok(())
    }

    #[test]
    fn resolve_every_status_maps_to_the_graph_or_says_it_has_none() -> Test {
        use crate::replen_graph::CoverageStatus;
        assert_eq!(Status::Fresh.graph_status(), Some(CoverageStatus::Fresh));
        assert_eq!(
            Status::Stale(StaleReason::Signature).graph_status(),
            Some(CoverageStatus::Stale)
        );
        assert_eq!(
            Status::Orphaned.graph_status(),
            Some(CoverageStatus::Orphaned)
        );
        assert_eq!(
            Status::Unknown(UnknownReason::Macro).graph_status(),
            Some(CoverageStatus::Unknown)
        );
        assert_eq!(Status::Uncovered.graph_status(), None);
        assert_eq!(Status::Draft.graph_status(), None);
        Ok(())
    }

    #[test]
    fn resolve_unknown_never_counts_as_covered() -> Test {
        let world = support::world("lib.rs", "mod.py", "load.cc")?;
        let report = world.compile(&[note("macro.md")?], &Lockfile::new());
        assert_eq!(
            only(&report)?.status(),
            Status::Unknown(UnknownReason::Macro)
        );
        assert!(uncovered(&report, "kernel:sources/rust/macros.rs#made"));
        assert!(!Status::Unknown(UnknownReason::Macro).is_covered());
        Ok(())
    }
}
