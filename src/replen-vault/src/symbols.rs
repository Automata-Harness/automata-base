//! Symbol-note mapping: which note describes which symbol, in both
//! directions, with anchors and orphans.
//!
//! # The two directions, and one link list
//!
//! A note says which code it describes; a symbol needs to know which note
//! describes it. [`SymbolMap`] answers both from one resolved link list, so a
//! link visible from one side is visible from the other:
//!
//! - [`SymbolMap::symbols_for_note`] is the note's side: the links that
//!   resolved, the claims that did not, and whether the note claims no code at
//!   all.
//! - [`SymbolMap::notes_for_symbol`] is the code's side: the notes that
//!   describe one symbol, or a typed [`UnmappedReason`] when none does.
//!
//! # Resolution, in order
//!
//! 1. exact SCIP identity: the claim text equals a symbol's `scip_id`;
//! 2. human key plus project: `alpha::Thing::run`, when `alpha` is a project
//!    the catalog holds;
//! 3. bare human key: `Thing::run`, when the first segment is not a project;
//! 4. a target with no `::` is a file path or glob, matched against the files
//!    the catalog declares; when no declared file matches, it is tried as a
//!    bare human key, because a free function (`load`) has no container to
//!    qualify it with.
//!
//! A step that matches more than one symbol is not resolved to the first:
//! without an anchor it is [`SymbolProblem::Ambiguous`] with the candidates,
//! in identity order. A catalog that declares one SCIP identity twice is
//! refused by the graph's UNIQUE index, but this module does not rely on it:
//! such a target is ambiguous without an anchor, and with one the anchor's own
//! identity wins among the candidates, exactly as for a human-key ambiguity.
//!
//! The confidence follows the step: [`Confidence::Exact`] for a SCIP identity,
//! [`Confidence::Resolved`] for a project-qualified human key or a file match
//! (both are deterministic), and [`Confidence::Heuristic`] for a bare human key
//! or a shape match, which are name matches and can be wrong. An identity
//! match takes the confidence of the identity it matched: exact for a SCIP
//! identity, resolved for a graph row.
//!
//! # The note is the source of truth; the anchor is the fallback
//!
//! ADR-0006 makes the note the source of truth. So a claim whose text resolves
//! is resolved to that symbol; an anchor never reinterprets the text as a
//! different claim. The anchor's only power over a resolving text is to record
//! that the resolution now names a different identity than the one it recorded,
//! and to refuse the link when the shape does not confirm the change. The
//! anchor answers in full when the text resolves to nothing: the symbol the
//! note described is no longer reachable under the name the note wrote.
//!
//! An anchor is what a previous build leaves for the next one: the note, the
//! claim text it came from, the symbol's identity (its `scip_id` when it has
//! one, else the graph's `(project, key)`), the symbol's human key, signature
//! and last known range. This module takes the previous anchors as an input and
//! returns the ones the next build should use; nothing is stored here and
//! nothing is written to a note. Losing the anchors costs one rebuild that
//! relinks by claim text.
//!
//! # An anchor is the identity, never the range
//!
//! Matching uses the identity and the claim text. It never uses the range or
//! the file: both move on an edit the note has nothing to do with, so an
//! anchor keyed on a line would orphan a correct note the first time a line was
//! added above the definition. The range is carried so a reader can see where
//! the symbol was. A link's range is always the catalog's current range, and so
//! is the anchor a link leaves; an orphaned anchor keeps its last known range,
//! because there is no current symbol to refresh it from.
//!
//! `rename_orphans_a_moved_symbol_by_identity_and_refreshes_its_range` pins
//! both halves: a symbol that kept its identity and changed its range stays
//! linked, and the link carries the new range. Change the anchor to match on
//! the range and that test fails.
//!
//! # What a rename does, and what the reader sees
//!
//! | Change | What happens | What the note shows |
//! |---|---|---|
//! | moved, SCIP identity survived | relinked by identity, range refreshed | a link, [`ResolutionMethod::Identity`], [`Confidence::Exact`] (or `Resolved` for a graph-row identity) |
//! | identity changed, signature and short name survived (a container rename, a module move) | relinked by shape | a link, [`ResolutionMethod::Signature`], [`Confidence::Heuristic`], with [`IdentityChange`] recorded |
//! | the symbol itself was renamed | no shape match | an orphaned claim naming the previous identity |
//! | a stranger took the name | attached only when the signature matches, always with [`IdentityChange`] | a link that says the identity changed, or an orphan naming the candidate |
//!
//! A symbol that is renamed rather than moved therefore leaves a visible
//! orphan rather than a wrong link. That is a decision, not a limit to be
//! fixed later: two symbols with different names are different definitions,
//! and no rule over text can prove they are the same one. The reader sees the
//! claim as dangling with [`SymbolProblem::Orphaned`], naming the identity the
//! note used to describe, until a human edits the note or the symbol returns.
//!
//! The last row is [`SymbolMap::build`]'s rule against silent reattachment: a
//! same-named symbol is linked only when its signature also matches, and such
//! a link always carries [`IdentityChange`]. A same-named symbol with a
//! different signature is refused, with the candidate named.
//!
//! # Two kinds of orphan
//!
//! An **orphan note** claims no code at all: no symbol reference and no file.
//! It is a note nobody can reach from the code, and [`SymbolMap::orphan_notes`]
//! lists it for vault hygiene.
//!
//! An **orphaned claim** did name code, and it no longer resolves. The note is
//! not an orphan - it made a claim - and [`SymbolMap::dangling_claims`] says
//! which claim and why. A claim that never resolved has
//! [`SymbolProblem::NoSuchSymbol`]; one whose anchored identity is gone has
//! [`SymbolProblem::Orphaned`]. Collapsing the two would hide a broken
//! reference behind a missing one.
//!
//! # Totality, or an honest absence
//!
//! Every symbol in the catalog answers [`SymbolMap::notes_for_symbol`] with
//! either the links that describe it or a [`UnmappedReason`]. A symbol with no
//! note says so; it is not an empty list that could also mean "not asked" or
//! "the query is broken". [`SymbolMap::unmapped_symbols`] is the same answer
//! as a list. The reason this map can give is [`UnmappedReason::NoClaim`], and
//! it is the only one it knows: whether a private helper or a generated
//! symbol *ought* to have a note is a coverage policy, not a mapping fact, and
//! this module refuses to guess it.
//!
//! A symbol the map was not built with is [`UnmappedReason::UnknownSymbol`],
//! which is a different answer from "known and unclaimed".
//!
//! # What this module does not do
//!
//! It does not read the vault, the graph or a file. It takes the claims and
//! the symbols as values, like [`crate::replen_vault::links::LinkGraph`], so an incremental
//! build can answer from rows it already holds and a test can state a catalog
//! exactly. It does not resolve a file claim to file content: a path or glob
//! resolves to the symbols whose declared file matches it, and hashing what the
//! file contains is the coverage compiler's work (V4.7).

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_graph::{Confidence, GraphError, Range, SymbolRef};

use crate::replen_vault::note::NotePath;

/// One claim a note makes about code, as this module reads it.
///
/// A claim target is the text the note wrote: a human key, a SCIP identity, or
/// a path glob. Classifying it needs the catalog (a target with no `::` may
/// still be an exact SCIP identity), so the classification happens during
/// [`SymbolMap::build`], not here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolClaim {
    target: String,
    line: usize,
}

impl SymbolClaim {
    /// A claim naming `target`, written on `line` (1-based).
    #[must_use]
    pub fn new(target: impl Into<String>, line: usize) -> Self {
        Self {
            target: target.into(),
            line,
        }
    }

    /// What the claim names.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The line the claim is written on, 1-based.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }
}

/// One note, as this module reads it: its path and the claims it makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolNote {
    path: NotePath,
    claims: Vec<SymbolClaim>,
}

impl SymbolNote {
    /// A note with no claims yet.
    #[must_use]
    pub const fn new(path: NotePath) -> Self {
        Self {
            path,
            claims: Vec::new(),
        }
    }

    /// The same note, with one more claim.
    #[must_use]
    pub fn with_claim(mut self, claim: SymbolClaim) -> Self {
        self.claims.push(claim);
        self
    }

    /// The same note, with `claims` appended in order.
    #[must_use]
    pub fn with_claims<I>(mut self, claims: I) -> Self
    where
        I: IntoIterator<Item = SymbolClaim>,
    {
        self.claims.extend(claims);
        self
    }

    /// The note's path.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// The claims, in declaration order.
    #[must_use]
    pub fn claims(&self) -> &[SymbolClaim] {
        &self.claims
    }
}

impl From<&crate::replen_vault::index::IndexedNote> for SymbolNote {
    /// The index's note, as the mapping reads it: the path and the claims the
    /// note declared, in declaration order.
    ///
    /// This is the bridge from a vault a user wrote to the map: [`NoteIndex`]
    /// holds an [`IndexedNote`] per note and its [`Claim`]s, and nothing in the
    /// index turns one into a [`SymbolNote`] on its own.
    ///
    /// [`NoteIndex`]: crate::replen_vault::NoteIndex
    /// [`IndexedNote`]: crate::replen_vault::IndexedNote
    /// [`Claim`]: crate::replen_vault::Claim
    fn from(note: &crate::replen_vault::index::IndexedNote) -> Self {
        Self {
            path: note.path().clone(),
            claims: note
                .claims()
                .iter()
                .map(|claim| SymbolClaim::new(claim.target(), claim.line()))
                .collect(),
        }
    }
}

/// A symbol as the code graph knows it, which is what the mapping matches
/// against.
///
/// The identity is the graph's [`SymbolRef`] (`project`, `key`); the precise
/// identity is the SCIP string when a precise indexer saw the definition. Both
/// are carried because a rename is only visible against the precise one: the
/// graph key contains the qualified name, but a symbol can keep its graph row
/// and change its SCIP identity, and that is exactly the event the anchor has
/// to describe.
///
/// This is an input type rather than [`crate::replen_graph::SymbolRecord`] because the
/// record `replen-graph` reads back has no `scip_id` field: the precise identity is
/// written once by the importer and is the one fact an anchor cannot do
/// without. A caller builds these rows from the graph, and a test builds them
/// from a literal catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSymbol {
    id: SymbolRef,
    scip_id: Option<String>,
    human_key: String,
    signature: Option<String>,
    file: String,
    range: Range,
}

impl CodeSymbol {
    /// A symbol at `file` and `range`.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Empty`] when the human key or the file path is
    /// empty, because a symbol that names no file cannot be matched by a path
    /// claim and a symbol with no human key cannot be named by a note.
    pub fn new(
        id: SymbolRef,
        human_key: impl Into<String>,
        file: impl Into<String>,
        range: Range,
    ) -> Result<Self, GraphError> {
        let human_key = human_key.into();
        let file = file.into();
        for (field, value) in [
            ("human key", human_key.as_str()),
            ("file path", file.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(GraphError::Empty { field });
            }
        }
        Ok(Self {
            id,
            scip_id: None,
            human_key,
            signature: None,
            file,
            range,
        })
    }

    /// The same symbol, carrying the precise identity a SCIP index gave it.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Empty`] when `scip_id` is empty: an empty precise
    /// identity would match every other empty one, which is the opposite of an
    /// identity.
    pub fn precise(mut self, scip_id: impl Into<String>) -> Result<Self, GraphError> {
        let scip_id = scip_id.into();
        if scip_id.trim().is_empty() {
            return Err(GraphError::Empty {
                field: "SCIP identity",
            });
        }
        self.scip_id = Some(scip_id);
        Ok(self)
    }

    /// The same symbol, carrying its declaration text.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Empty`] when `signature` is empty: an empty
    /// signature would match another empty one, which is not a shape.
    pub fn signed(mut self, signature: impl Into<String>) -> Result<Self, GraphError> {
        let signature = signature.into();
        if signature.trim().is_empty() {
            return Err(GraphError::Empty { field: "signature" });
        }
        self.signature = Some(signature);
        Ok(self)
    }

    /// The graph identity.
    #[must_use]
    pub const fn id(&self) -> &SymbolRef {
        &self.id
    }

    /// The precise SCIP identity, when a precise indexer saw the definition.
    #[must_use]
    pub fn scip_id(&self) -> Option<&str> {
        self.scip_id.as_deref()
    }

    /// The name a human searches for, `Type::method` within its project.
    #[must_use]
    pub fn human_key(&self) -> &str {
        &self.human_key
    }

    /// The declaration text, when the producer recorded one.
    #[must_use]
    pub fn signature(&self) -> Option<&str> {
        self.signature.as_deref()
    }

    /// The project-relative file the symbol is defined in.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The definition's range in the file.
    #[must_use]
    pub const fn range(&self) -> Range {
        self.range
    }
}

/// How a claim was resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResolutionMethod {
    /// The claim text was the symbol's SCIP identity.
    Scip,
    /// The claim named `project::human_key`.
    Qualified,
    /// The claim named a bare `human_key`, unique across the projects.
    HumanKey,
    /// A path or glob matched the file the symbol is declared in.
    PathGlob,
    /// The anchored identity survived the code change; the range was
    /// refreshed.
    Identity,
    /// The identity the anchor recorded did not answer the claim text, and
    /// exactly one symbol answered to the same signature and short name.
    Signature,
}

impl ResolutionMethod {
    /// The word the method prints and a report records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scip => "scip",
            Self::Qualified => "qualified",
            Self::HumanKey => "human-key",
            Self::PathGlob => "path-glob",
            Self::Identity => "identity",
            Self::Signature => "signature",
        }
    }

    /// How strongly the method supports the link.
    ///
    /// Used only to keep one link per `(note, symbol)` pair when a note names
    /// the same symbol twice: a direct symbol resolution wins over a file
    /// claim that happens to cover the same symbol, because the note said the
    /// symbol's name, not just its file's.
    const fn rank(self) -> u8 {
        match self {
            Self::Scip => 6,
            Self::Qualified => 5,
            Self::HumanKey => 4,
            Self::Identity => 3,
            Self::Signature => 2,
            Self::PathGlob => 1,
        }
    }
}

impl core::fmt::Display for ResolutionMethod {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The identity a link moved from, when it moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityChange {
    previous: SymbolRef,
    previous_scip: Option<String>,
    current: SymbolRef,
}

impl IdentityChange {
    /// The identity the anchor recorded.
    #[must_use]
    pub const fn previous(&self) -> &SymbolRef {
        &self.previous
    }

    /// The precise identity the anchor recorded, when it had one.
    #[must_use]
    pub fn previous_scip(&self) -> Option<&str> {
        self.previous_scip.as_deref()
    }

    /// The identity the link records now. Its precise half is on the
    /// [`SymbolLink`].
    #[must_use]
    pub const fn current(&self) -> &SymbolRef {
        &self.current
    }
}

/// A note's resolved link to one symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolLink {
    note: NotePath,
    target: String,
    line: usize,
    symbol: SymbolRef,
    scip_id: Option<String>,
    human_key: String,
    signature: Option<String>,
    method: ResolutionMethod,
    confidence: Confidence,
    identity_changed: Option<IdentityChange>,
    range: Range,
}

impl SymbolLink {
    /// The note the link is written in.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The claim text the link was resolved from.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The line in the note, 1-based.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// The symbol's graph identity.
    #[must_use]
    pub const fn symbol(&self) -> &SymbolRef {
        &self.symbol
    }

    /// The symbol's precise identity, when it has one.
    #[must_use]
    pub fn scip_id(&self) -> Option<&str> {
        self.scip_id.as_deref()
    }

    /// The symbol's human key.
    #[must_use]
    pub fn human_key(&self) -> &str {
        &self.human_key
    }

    /// The symbol's declaration text, when the producer recorded one.
    #[must_use]
    pub fn signature(&self) -> Option<&str> {
        self.signature.as_deref()
    }

    /// How the link was resolved.
    #[must_use]
    pub const fn method(&self) -> ResolutionMethod {
        self.method
    }

    /// How far the resolution can be trusted.
    #[must_use]
    pub const fn confidence(&self) -> Confidence {
        self.confidence
    }

    /// The identity the link moved from, when it moved.
    #[must_use]
    pub const fn identity_changed(&self) -> Option<&IdentityChange> {
        self.identity_changed.as_ref()
    }

    /// The symbol's current range.
    #[must_use]
    pub const fn range(&self) -> Range {
        self.range
    }
}

impl core::fmt::Display for SymbolLink {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "{}:{} {} ({}, {})",
            self.note,
            self.line,
            self.symbol,
            self.method,
            self.confidence.tag()
        )?;
        if let Some(change) = &self.identity_changed {
            write!(
                formatter,
                " (identity changed from {} to {})",
                change.previous, change.current
            )?;
        }
        Ok(())
    }
}

/// A note's resolved link to one symbol, as a previous build left it.
///
/// The range, human key and signature are carried for the reader and for the
/// shape fallback. Matching uses the note, the claim text and the identity;
/// it never uses the range or the file. See the module documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolAnchor {
    note: NotePath,
    target: String,
    symbol: SymbolRef,
    scip_id: Option<String>,
    human_key: String,
    signature: Option<String>,
    range: Range,
}

impl SymbolAnchor {
    /// The anchor a link leaves for the next build.
    #[must_use]
    pub fn of_link(link: &SymbolLink) -> Self {
        Self {
            note: link.note.clone(),
            target: link.target.clone(),
            symbol: link.symbol.clone(),
            scip_id: link.scip_id.clone(),
            human_key: link.human_key.clone(),
            signature: link.signature.clone(),
            range: link.range,
        }
    }

    /// The note the anchor belongs to.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The claim text the anchor was resolved from.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The symbol's graph identity.
    #[must_use]
    pub const fn symbol(&self) -> &SymbolRef {
        &self.symbol
    }

    /// The symbol's precise identity, when it had one.
    #[must_use]
    pub fn scip_id(&self) -> Option<&str> {
        self.scip_id.as_deref()
    }

    /// The symbol's human key at the time of the link.
    #[must_use]
    pub fn human_key(&self) -> &str {
        &self.human_key
    }

    /// The declaration text at the time of the link, when it was known.
    #[must_use]
    pub fn signature(&self) -> Option<&str> {
        self.signature.as_deref()
    }

    /// The symbol's range at the time of the link.
    #[must_use]
    pub const fn range(&self) -> Range {
        self.range
    }
}

/// Why a claim did not resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolProblem {
    /// Nothing in the catalog answers to the target.
    NoSuchSymbol,
    /// More than one symbol answers to the target.
    Ambiguous {
        /// The symbols that answer to it, in identity order.
        candidates: Vec<SymbolRef>,
    },
    /// The target is a path or glob, and no declared file matches it; the same
    /// target was tried as a bare human key and nothing answered to that
    /// either. It is reported as a file problem because a target with no `::`
    /// is tried as a path first.
    NoSuchFile,
    /// The target no longer resolves to the identity the anchor recorded, and
    /// no safe relink exists: the anchored identity is gone with no unique
    /// shape match, or the name now belongs to a symbol whose signature does
    /// not confirm the change.
    Orphaned {
        /// The identity the anchor recorded.
        anchored: SymbolRef,
        /// Same-named symbols that were not attached: their signature does not
        /// confirm the anchor, or more than one of them does. In identity
        /// order.
        candidates: Vec<SymbolRef>,
    },
}

impl SymbolProblem {
    /// Whether this problem is an anchor the map could not reconcile.
    #[must_use]
    pub const fn is_orphaned(&self) -> bool {
        matches!(self, Self::Orphaned { .. })
    }
}

impl core::fmt::Display for SymbolProblem {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoSuchSymbol => formatter.write_str("nothing in the code graph answers to it"),
            Self::Ambiguous { candidates } => {
                let names: Vec<String> = candidates.iter().map(ToString::to_string).collect();
                write!(formatter, "more than one symbol does: {}", names.join(", "))
            }
            Self::NoSuchFile => write!(formatter, "no declared file matches that glob"),
            Self::Orphaned {
                anchored,
                candidates,
            } => {
                write!(formatter, "the identity it described is gone ({anchored})")?;
                if !candidates.is_empty() {
                    let names: Vec<String> = candidates.iter().map(ToString::to_string).collect();
                    write!(
                        formatter,
                        "; same-named candidates refused: {}",
                        names.join(", ")
                    )?;
                }
                Ok(())
            }
        }
    }
}

/// A claim that named code and did not resolve, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingClaim {
    note: NotePath,
    line: usize,
    target: String,
    problem: SymbolProblem,
}

impl DanglingClaim {
    /// The note the claim is written in.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The line in the note, 1-based.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// The claim text as written.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Why it did not resolve.
    #[must_use]
    pub const fn problem(&self) -> &SymbolProblem {
        &self.problem
    }
}

impl core::fmt::Display for DanglingClaim {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "{}:{} {}: {}",
            self.note, self.line, self.target, self.problem
        )
    }
}

/// Why a catalog symbol has no note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnmappedReason {
    /// The map was not built with this symbol, so it cannot answer.
    UnknownSymbol,
    /// The symbol is in the catalog and no note claims it.
    NoClaim,
}

impl UnmappedReason {
    /// The word the reason prints.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownSymbol => "unknown-symbol",
            Self::NoClaim => "no-claim",
        }
    }
}

impl core::fmt::Display for UnmappedReason {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// What the code side knows about one symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolNotes<'a> {
    /// The notes that describe it, in note and line order.
    Mapped(Vec<&'a SymbolLink>),
    /// Why no note does.
    Unmapped(UnmappedReason),
}

impl<'a> SymbolNotes<'a> {
    /// Whether at least one note describes the symbol.
    #[must_use]
    pub const fn is_mapped(&self) -> bool {
        matches!(self, Self::Mapped(_))
    }

    /// The links, or an empty slice when the symbol is unmapped.
    #[must_use]
    pub fn links(&self) -> &[&'a SymbolLink] {
        match self {
            Self::Mapped(links) => links,
            Self::Unmapped(_) => &[],
        }
    }

    /// The reason, when the symbol is unmapped.
    #[must_use]
    pub const fn reason(&self) -> Option<UnmappedReason> {
        match self {
            Self::Mapped(_) => None,
            Self::Unmapped(reason) => Some(*reason),
        }
    }
}

/// What the note side knows about one note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteSymbols<'a> {
    links: Vec<&'a SymbolLink>,
    dangling: Vec<&'a DanglingClaim>,
}

impl<'a> NoteSymbols<'a> {
    /// The links the note resolved, in line order.
    #[must_use]
    pub fn links(&self) -> &[&'a SymbolLink] {
        &self.links
    }

    /// The claims that did not resolve, in line order.
    #[must_use]
    pub fn dangling(&self) -> &[&'a DanglingClaim] {
        &self.dangling
    }

    /// Whether the note claims no code at all.
    ///
    /// Not the same as "no link resolved": a note whose only claim is broken
    /// made a claim, and it is reported as dangling rather than erased into an
    /// orphan.
    #[must_use]
    pub const fn is_orphan(&self) -> bool {
        self.links.is_empty() && self.dangling.is_empty()
    }

    /// Whether at least one claim resolved.
    #[must_use]
    pub const fn is_resolved(&self) -> bool {
        !self.links.is_empty()
    }
}

/// Every note of a vault mapped to the code it claims, and back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolMap {
    notes: Vec<NotePath>,
    links: Vec<SymbolLink>,
    dangling: Vec<DanglingClaim>,
    anchors: Vec<SymbolAnchor>,
    symbols: Vec<CodeSymbol>,
    catalog_ids: BTreeSet<SymbolRef>,
    by_symbol: BTreeMap<SymbolRef, Vec<usize>>,
    by_note: BTreeMap<NotePath, Vec<usize>>,
    dangling_by_note: BTreeMap<NotePath, Vec<usize>>,
    orphans: Vec<NotePath>,
    unmapped: Vec<SymbolRef>,
}

impl SymbolMap {
    /// Resolve every claim of `notes` against `symbols`, with the previous
    /// build's `anchors`.
    ///
    /// The anchors are consulted only where the claim text cannot answer, or
    /// where it answers with a different identity than the anchor recorded;
    /// see the module documentation. The map returned carries the anchors the
    /// next build should use, including the anchors of claims that are now
    /// orphaned, so the finding survives a rebuild.
    ///
    /// A note path that appears twice is one note: its claims are the union,
    /// and a claim written twice at the same line is one claim.
    #[must_use]
    pub fn build(notes: &[SymbolNote], symbols: &[CodeSymbol], anchors: &[SymbolAnchor]) -> Self {
        let mut claims_by_note: BTreeMap<NotePath, BTreeSet<(usize, String)>> = BTreeMap::new();
        for note in notes {
            let claims = claims_by_note.entry(note.path.clone()).or_default();
            for claim in &note.claims {
                claims.insert((claim.line, claim.target.clone()));
            }
        }

        let mut catalog_symbols: Vec<CodeSymbol> = symbols.to_vec();
        catalog_symbols.sort_by(|left, right| left.id.cmp(&right.id));
        let catalog = Catalog::new(&catalog_symbols);

        let mut previous: BTreeMap<(&NotePath, &str), &SymbolAnchor> = BTreeMap::new();
        for anchor in anchors {
            previous
                .entry((anchor.note(), anchor.target()))
                .or_insert(anchor);
        }

        let mut links: Vec<SymbolLink> = Vec::new();
        let mut dangling: Vec<DanglingClaim> = Vec::new();
        let mut live_anchors: Vec<SymbolAnchor> = Vec::new();

        for (path, claims) in &claims_by_note {
            for (line, target) in claims {
                let anchor = previous.get(&(path, target.as_str())).copied();
                match link_claim(path, *line, target, anchor, &catalog) {
                    Outcome::Links(made) => {
                        for link in &made {
                            if link.method != ResolutionMethod::PathGlob {
                                live_anchors.push(SymbolAnchor::of_link(link));
                            }
                        }
                        links.extend(made);
                    }
                    Outcome::Dangling(problem) => {
                        if problem.is_orphaned()
                            && let Some(anchor) = anchor
                        {
                            live_anchors.push(anchor.clone());
                        }
                        dangling.push(DanglingClaim {
                            note: path.clone(),
                            line: *line,
                            target: target.clone(),
                            problem,
                        });
                    }
                }
            }
        }

        dedup_links(&mut links);
        dedup_anchors(&mut live_anchors);
        dangling.sort_by(|left, right| {
            (left.note.as_str(), left.line).cmp(&(right.note.as_str(), right.line))
        });

        let mut by_symbol: BTreeMap<SymbolRef, Vec<usize>> = BTreeMap::new();
        let mut by_note: BTreeMap<NotePath, Vec<usize>> = BTreeMap::new();
        for (position, link) in links.iter().enumerate() {
            by_symbol
                .entry(link.symbol.clone())
                .or_default()
                .push(position);
            by_note.entry(link.note.clone()).or_default().push(position);
        }
        let mut dangling_by_note: BTreeMap<NotePath, Vec<usize>> = BTreeMap::new();
        for (position, claim) in dangling.iter().enumerate() {
            dangling_by_note
                .entry(claim.note.clone())
                .or_default()
                .push(position);
        }

        let note_paths: Vec<NotePath> = claims_by_note.keys().cloned().collect();
        let orphans: Vec<NotePath> = note_paths
            .iter()
            .filter(|path| !by_note.contains_key(*path) && !dangling_by_note.contains_key(*path))
            .cloned()
            .collect();

        let catalog_ids: BTreeSet<SymbolRef> = catalog_symbols
            .iter()
            .map(|symbol| symbol.id.clone())
            .collect();
        let unmapped: Vec<SymbolRef> = catalog_ids
            .iter()
            .filter(|identity| !by_symbol.contains_key(*identity))
            .cloned()
            .collect();

        Self {
            notes: note_paths,
            links,
            dangling,
            anchors: live_anchors,
            symbols: catalog_symbols,
            catalog_ids,
            by_symbol,
            by_note,
            dangling_by_note,
            orphans,
            unmapped,
        }
    }

    /// Every note the map was built from, in path order.
    #[must_use]
    pub fn notes(&self) -> &[NotePath] {
        &self.notes
    }

    /// Every resolved link, in note, line and symbol order.
    #[must_use]
    pub fn links(&self) -> &[SymbolLink] {
        &self.links
    }

    /// Every claim that did not resolve, in note and line order.
    #[must_use]
    pub fn dangling_claims(&self) -> &[DanglingClaim] {
        &self.dangling
    }

    /// The anchors the next build should use.
    ///
    /// One per distinct `(note, claim text, symbol)`: the resolved ones, and
    /// the orphaned ones, whose anchor is kept so the finding survives a
    /// rebuild. A file claim leaves no anchor: it names files, not an identity.
    #[must_use]
    pub fn anchors(&self) -> &[SymbolAnchor] {
        &self.anchors
    }

    /// The notes that claim no code at all, in path order.
    #[must_use]
    pub fn orphan_notes(&self) -> &[NotePath] {
        &self.orphans
    }

    /// The catalog symbols no note describes, in identity order.
    #[must_use]
    pub fn unmapped_symbols(&self) -> &[SymbolRef] {
        &self.unmapped
    }

    /// The catalog the map was built against, in identity order.
    #[must_use]
    pub fn symbols(&self) -> &[CodeSymbol] {
        &self.symbols
    }

    /// What the note side knows about `path`.
    ///
    /// `None` means the map was not built with this note, which is a different
    /// answer from a note with no claims ([`NoteSymbols::is_orphan`]).
    #[must_use]
    pub fn symbols_for_note(&self, path: &NotePath) -> Option<NoteSymbols<'_>> {
        if self.notes.binary_search(path).is_err() {
            return None;
        }
        let links = self.by_note.get(path).map_or_default(|positions| {
            positions
                .iter()
                .map(|position| &self.links[*position])
                .collect()
        });
        let dangling = self.dangling_by_note.get(path).map_or_default(|positions| {
            positions
                .iter()
                .map(|position| &self.dangling[*position])
                .collect()
        });
        Some(NoteSymbols { links, dangling })
    }

    /// What the code side knows about `id`.
    ///
    /// Every symbol in the catalog gets a [`SymbolNotes`]: [`Mapped`] when a
    /// note describes it, [`Unmapped`] with a reason otherwise. An identity the
    /// map was not built with is [`UnmappedReason::UnknownSymbol`], never a
    /// silent "no notes".
    ///
    /// [`Mapped`]: SymbolNotes::Mapped
    /// [`Unmapped`]: SymbolNotes::Unmapped
    #[must_use]
    pub fn notes_for_symbol(&self, id: &SymbolRef) -> SymbolNotes<'_> {
        if !self.catalog_ids.contains(id) {
            return SymbolNotes::Unmapped(UnmappedReason::UnknownSymbol);
        }
        match self.by_symbol.get(id) {
            Some(positions) if !positions.is_empty() => SymbolNotes::Mapped(
                positions
                    .iter()
                    .map(|position| &self.links[*position])
                    .collect(),
            ),
            _ => SymbolNotes::Unmapped(UnmappedReason::NoClaim),
        }
    }

    /// Whether `path` is one of the notes the map was built from.
    #[must_use]
    pub fn knows_note(&self, path: &NotePath) -> bool {
        self.notes.binary_search(path).is_ok()
    }
}

/// What resolving one claim produced.
enum Outcome {
    Links(Vec<SymbolLink>),
    Dangling(SymbolProblem),
}

/// What the fresh resolution of a claim found, before the anchor is consulted.
enum Fresh<'a> {
    Found {
        symbol: &'a CodeSymbol,
        method: ResolutionMethod,
        confidence: Confidence,
    },
    Missing,
    Ambiguous {
        candidates: Vec<&'a CodeSymbol>,
    },
}

/// Resolve one claim, with the anchor when the note has one.
fn link_claim(
    path: &NotePath,
    line: usize,
    target: &str,
    anchor: Option<&SymbolAnchor>,
    catalog: &Catalog<'_>,
) -> Outcome {
    if let Some(positions) = catalog.by_scip.get(target) {
        match positions.as_slice() {
            [position] => {
                let symbol = &catalog.symbols[*position];
                return reconcile(
                    path,
                    line,
                    target,
                    Fresh::Found {
                        symbol,
                        method: ResolutionMethod::Scip,
                        confidence: Confidence::Exact,
                    },
                    anchor,
                    catalog,
                );
            }
            positions if !positions.is_empty() => {
                // A duplicated precise identity is unreachable through
                // `replen-graph`'s UNIQUE index, but the map is also built from a
                // test's literal catalog. Resolve it the way a human-key
                // ambiguity is resolved: the anchor's identity wins, or the
                // candidates are reported.
                let mut candidates: Vec<&CodeSymbol> = positions
                    .iter()
                    .map(|position| &catalog.symbols[*position])
                    .collect();
                candidates.sort_by(|left, right| left.id.cmp(&right.id));
                return reconcile(
                    path,
                    line,
                    target,
                    Fresh::Ambiguous { candidates },
                    anchor,
                    catalog,
                );
            }
            _ => {}
        }
    }

    if !target.contains("::") {
        return link_path_or_key(path, line, target, anchor, catalog);
    }

    reconcile(
        path,
        line,
        target,
        catalog.resolve_human(target),
        anchor,
        catalog,
    )
}

/// Resolve a target with no `::` as a file first, then as a bare human key.
///
/// A file is tried first because that is what a target with no `::` looks like,
/// and the item's file claims are paths. A target that matches no declared file
/// is still allowed to name a symbol: a free function has no container to
/// qualify it with, and `replen-extract` spells one `load`. A target that matches
/// neither is [`SymbolProblem::NoSuchFile`], because that is what it was tried
/// as first.
fn link_path_or_key(
    path: &NotePath,
    line: usize,
    target: &str,
    anchor: Option<&SymbolAnchor>,
    catalog: &Catalog<'_>,
) -> Outcome {
    if let Some(outcome) = link_files(path, line, target, catalog) {
        return outcome;
    }
    match catalog.resolve_human(target) {
        Fresh::Missing => Outcome::Dangling(SymbolProblem::NoSuchFile),
        fresh => reconcile(path, line, target, fresh, anchor, catalog),
    }
}

/// Resolve a file claim to the symbols declared in the files it matches.
///
/// `None` when no declared file matches, so the caller can try the text as a
/// bare human key before reporting [`SymbolProblem::NoSuchFile`].
fn link_files(
    path: &NotePath,
    line: usize,
    target: &str,
    catalog: &Catalog<'_>,
) -> Option<Outcome> {
    let files: BTreeSet<&str> = catalog
        .symbols
        .iter()
        .map(|symbol| symbol.file.as_str())
        .filter(|file| glob_matches(target, file))
        .collect();
    if files.is_empty() {
        return None;
    }
    Some(Outcome::Links(
        catalog
            .symbols
            .iter()
            .filter(|symbol| files.contains(symbol.file.as_str()))
            .map(|symbol| {
                make_link(
                    path,
                    line,
                    target,
                    symbol,
                    ResolutionMethod::PathGlob,
                    Confidence::Resolved,
                    None,
                )
            })
            .collect(),
    ))
}

/// Apply the anchor to a fresh resolution.
fn reconcile(
    path: &NotePath,
    line: usize,
    target: &str,
    fresh: Fresh<'_>,
    anchor: Option<&SymbolAnchor>,
    catalog: &Catalog<'_>,
) -> Outcome {
    let Some(anchor) = anchor else {
        return unanchored(path, line, target, fresh);
    };

    match fresh {
        Fresh::Found {
            symbol,
            method,
            confidence,
        } => anchored_found(path, line, target, symbol, method, confidence, anchor),
        Fresh::Missing => catalog.survivor(anchor).map_or_else(
            || {
                let candidates = catalog.shape_candidates(anchor);
                shape_or_orphaned(path, line, target, anchor, &candidates, &candidates)
            },
            |(survivor, confidence)| identity_link(path, line, target, survivor, confidence),
        ),
        Fresh::Ambiguous { candidates } => {
            if let Some((survivor, confidence)) = candidates
                .iter()
                .find_map(|symbol| identity_match(anchor, symbol).map(|earned| (*symbol, earned)))
            {
                identity_link(path, line, target, survivor, confidence)
            } else if let Some((survivor, confidence)) = catalog.survivor(anchor) {
                identity_link(path, line, target, survivor, confidence)
            } else {
                let shaped: Vec<&CodeSymbol> = candidates
                    .iter()
                    .copied()
                    .filter(|symbol| shape_matches(anchor, symbol))
                    .collect();
                shape_or_orphaned(path, line, target, anchor, &shaped, &candidates)
            }
        }
    }
}

/// Resolve a claim that carries no anchor.
fn unanchored(path: &NotePath, line: usize, target: &str, fresh: Fresh<'_>) -> Outcome {
    match fresh {
        Fresh::Found {
            symbol,
            method,
            confidence,
        } => Outcome::Links(vec![make_link(
            path, line, target, symbol, method, confidence, None,
        )]),
        Fresh::Missing => Outcome::Dangling(SymbolProblem::NoSuchSymbol),
        Fresh::Ambiguous { candidates } => Outcome::Dangling(SymbolProblem::Ambiguous {
            candidates: candidates.iter().map(|symbol| symbol.id.clone()).collect(),
        }),
    }
}

/// Resolve a fresh match against the identity and shape the anchor recorded.
fn anchored_found(
    path: &NotePath,
    line: usize,
    target: &str,
    symbol: &CodeSymbol,
    method: ResolutionMethod,
    confidence: Confidence,
    anchor: &SymbolAnchor,
) -> Outcome {
    if identity_match(anchor, symbol).is_some() {
        Outcome::Links(vec![make_link(
            path, line, target, symbol, method, confidence, None,
        )])
    } else if shape_matches(anchor, symbol) {
        Outcome::Links(vec![make_link(
            path,
            line,
            target,
            symbol,
            ResolutionMethod::Signature,
            Confidence::Heuristic,
            Some(identity_change(anchor, symbol)),
        )])
    } else {
        Outcome::Dangling(SymbolProblem::Orphaned {
            anchored: anchor.symbol.clone(),
            candidates: vec![symbol.id.clone()],
        })
    }
}

/// Link to the one shape candidate, or report every candidate as orphaned.
fn shape_or_orphaned(
    path: &NotePath,
    line: usize,
    target: &str,
    anchor: &SymbolAnchor,
    shaped: &[&CodeSymbol],
    all: &[&CodeSymbol],
) -> Outcome {
    match shaped {
        [only] => Outcome::Links(vec![make_link(
            path,
            line,
            target,
            only,
            ResolutionMethod::Signature,
            Confidence::Heuristic,
            Some(identity_change(anchor, only)),
        )]),
        _ => Outcome::Dangling(SymbolProblem::Orphaned {
            anchored: anchor.symbol.clone(),
            candidates: all.iter().map(|symbol| symbol.id.clone()).collect(),
        }),
    }
}

/// Link a claim to the symbol an anchor's identity matched.
fn identity_link(
    path: &NotePath,
    line: usize,
    target: &str,
    symbol: &CodeSymbol,
    confidence: Confidence,
) -> Outcome {
    Outcome::Links(vec![make_link(
        path,
        line,
        target,
        symbol,
        ResolutionMethod::Identity,
        confidence,
        None,
    )])
}

/// Build one link.
fn make_link(
    path: &NotePath,
    line: usize,
    target: &str,
    symbol: &CodeSymbol,
    method: ResolutionMethod,
    confidence: Confidence,
    identity_changed: Option<IdentityChange>,
) -> SymbolLink {
    SymbolLink {
        note: path.clone(),
        target: target.to_owned(),
        line,
        symbol: symbol.id.clone(),
        scip_id: symbol.scip_id.clone(),
        human_key: symbol.human_key.clone(),
        signature: symbol.signature.clone(),
        method,
        confidence,
        identity_changed,
        range: symbol.range,
    }
}

/// The confidence of the identity an anchor and a symbol share, or `None` when
/// they share none.
///
/// The precise identity wins whenever both sides have one: two symbols can
/// share a graph row across an index pass, but a different SCIP string is a
/// different definition. When only one side has a SCIP, the graph row is the
/// identity that is left, and a row match earns [`Confidence::Resolved`] even
/// when the anchor carries a precise identity. The confidence follows the
/// identity that actually matched, never the strongest one the anchor happens
/// to hold: a rebuild that lost the precise pass would otherwise report an
/// exact match the graph cannot support.
fn identity_match(anchor: &SymbolAnchor, symbol: &CodeSymbol) -> Option<Confidence> {
    match (anchor.scip_id(), symbol.scip_id()) {
        (Some(left), Some(right)) => (left == right).then_some(Confidence::Exact),
        _ if anchor.symbol() == symbol.id() => Some(Confidence::Resolved),
        _ => None,
    }
}

/// Whether the symbol has the anchor's signature and short name.
///
/// The short name is the last `::` segment: a container rename keeps it, a
/// rename of the symbol itself does not. Both halves are required - a name
/// alone is the silent reattachment the module refuses, and a signature alone
/// matches unrelated functions that happen to take the same arguments.
fn shape_matches(anchor: &SymbolAnchor, symbol: &CodeSymbol) -> bool {
    let Some(signature) = anchor.signature() else {
        return false;
    };
    symbol.signature() == Some(signature)
        && short_name(symbol.human_key()) == short_name(anchor.human_key())
}

/// The last `::` segment of a human key.
fn short_name(human_key: &str) -> &str {
    human_key.rsplit("::").next().unwrap_or(human_key)
}

/// The change record a relink leaves.
fn identity_change(anchor: &SymbolAnchor, symbol: &CodeSymbol) -> IdentityChange {
    IdentityChange {
        previous: anchor.symbol.clone(),
        previous_scip: anchor.scip_id.clone(),
        current: symbol.id.clone(),
    }
}

/// Keep one link per `(note, symbol)`, with the strongest method.
///
/// A note can name the same symbol twice - directly and through a file glob,
/// or through two spellings of the same key. The mapping is note-to-symbol, so
/// one link is the fact; the method records the strongest reason the link
/// exists. An identity change recorded by any of them survives, because
/// dropping it would be the silent reattachment the module refuses.
fn dedup_links(links: &mut Vec<SymbolLink>) {
    links.sort_by(|left, right| {
        left.note
            .cmp(&right.note)
            .then_with(|| left.symbol.cmp(&right.symbol))
            .then_with(|| right.method.rank().cmp(&left.method.rank()))
            .then_with(|| left.line.cmp(&right.line))
    });
    let mut merged: Vec<SymbolLink> = Vec::with_capacity(links.len());
    for link in links.drain(..) {
        match merged.last_mut() {
            Some(previous) if previous.note == link.note && previous.symbol == link.symbol => {
                if previous.identity_changed.is_none() {
                    previous.identity_changed = link.identity_changed;
                }
            }
            _ => merged.push(link),
        }
    }
    merged.sort_by(|left, right| {
        left.note
            .cmp(&right.note)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.symbol.cmp(&right.symbol))
    });
    *links = merged;
}

/// Sort the anchors and keep one per `(note, target, symbol)`.
fn dedup_anchors(anchors: &mut Vec<SymbolAnchor>) {
    anchors.sort_by(|left, right| {
        left.note
            .cmp(&right.note)
            .then_with(|| left.target.cmp(&right.target))
            .then_with(|| left.symbol.cmp(&right.symbol))
    });
    anchors.dedup_by(|left, right| {
        left.note == right.note && left.target == right.target && left.symbol == right.symbol
    });
}

/// The lookups a claim is resolved against.
struct Catalog<'a> {
    symbols: &'a [CodeSymbol],
    projects: BTreeSet<&'a str>,
    by_scip: BTreeMap<&'a str, Vec<usize>>,
    by_id: BTreeMap<&'a SymbolRef, Vec<usize>>,
}

impl<'a> Catalog<'a> {
    fn new(symbols: &'a [CodeSymbol]) -> Self {
        let mut projects = BTreeSet::new();
        let mut by_scip: BTreeMap<&'a str, Vec<usize>> = BTreeMap::new();
        let mut by_id: BTreeMap<&'a SymbolRef, Vec<usize>> = BTreeMap::new();
        for (position, symbol) in symbols.iter().enumerate() {
            projects.insert(symbol.id.project().as_str());
            if let Some(scip) = symbol.scip_id.as_deref() {
                by_scip.entry(scip).or_default().push(position);
            }
            by_id.entry(&symbol.id).or_default().push(position);
        }
        Self {
            symbols,
            projects,
            by_scip,
            by_id,
        }
    }

    /// Resolve a human key, project-qualified when its root is a project.
    fn resolve_human(&self, target: &str) -> Fresh<'_> {
        if let Some((root, key)) = target.split_once("::")
            && self.projects.contains(root)
        {
            let found: Vec<&CodeSymbol> = self
                .symbols
                .iter()
                .filter(|symbol| symbol.id.project().as_str() == root && symbol.human_key == key)
                .collect();
            return fresh(found, ResolutionMethod::Qualified, Confidence::Resolved);
        }
        let found: Vec<&CodeSymbol> = self
            .symbols
            .iter()
            .filter(|symbol| symbol.human_key == target)
            .collect();
        fresh(found, ResolutionMethod::HumanKey, Confidence::Heuristic)
    }

    /// The symbol whose identity the anchor recorded, and the confidence that
    /// match earns, when exactly one does.
    ///
    /// The SCIP lookup is the precise identity and the fast path. When no
    /// symbol carries that SCIP - or more than one does, which the graph's
    /// UNIQUE index refuses but a literal catalog can still spell - the graph
    /// row is the identity that is left, the same fallback [`identity_match`]
    /// applies. A row match earns `resolved`, not `exact`, because the row is
    /// what matched.
    fn survivor(&self, anchor: &SymbolAnchor) -> Option<(&'a CodeSymbol, Confidence)> {
        if let Some(scip) = anchor.scip_id()
            && let Some([position]) = self.by_scip.get(scip).map(Vec::as_slice)
        {
            return self
                .symbols
                .get(*position)
                .map(|symbol| (symbol, Confidence::Exact));
        }
        match self.by_id.get(anchor.symbol())?.as_slice() {
            [position] => {
                let symbol = self.symbols.get(*position)?;
                identity_match(anchor, symbol).map(|confidence| (symbol, confidence))
            }
            _ => None,
        }
    }

    /// Every symbol that answers to the anchor's signature and short name.
    fn shape_candidates(&self, anchor: &SymbolAnchor) -> Vec<&'a CodeSymbol> {
        self.symbols
            .iter()
            .filter(|symbol| shape_matches(anchor, symbol))
            .collect()
    }
}

/// A fresh resolution from the matches of one step.
fn fresh(
    mut found: Vec<&CodeSymbol>,
    method: ResolutionMethod,
    confidence: Confidence,
) -> Fresh<'_> {
    match found.len() {
        0 => Fresh::Missing,
        1 => Fresh::Found {
            symbol: found[0],
            method,
            confidence,
        },
        _ => {
            found.sort_by(|left, right| left.id.cmp(&right.id));
            Fresh::Ambiguous { candidates: found }
        }
    }
}

/// Whether `path` matches `pattern`.
///
/// The glob language is the one a claim needs and no more: `*` matches any run
/// of characters inside one path component, `?` matches one character inside
/// one component, `**` as a whole component matches any run of components
/// including none, and everything else is literal. `/` separates components
/// and is never matched by `*` or `?`, so `src/*.rs` does not cover
/// `src/deep/a.rs` - a claim that wants the subtree says `src/**/*.rs`.
#[must_use]
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    match_components(&pattern, &path)
}

/// Match the remaining pattern components against the remaining path.
fn match_components(pattern: &[&str], path: &[&str]) -> bool {
    let Some((part, rest)) = pattern.split_first() else {
        return path.is_empty();
    };
    if *part == "**" {
        return (0..=path.len()).any(|skip| match_components(rest, &path[skip..]));
    }
    let Some((component, path_rest)) = path.split_first() else {
        return false;
    };
    match_component(part, component) && match_components(rest, path_rest)
}

/// Match one pattern component against one path component, `*` and `?` only.
fn match_component(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut pattern_at = 0;
    let mut text_at = 0;
    let mut star: Option<(usize, usize)> = None;
    while text_at < text.len() {
        if pattern_at < pattern.len()
            && (pattern[pattern_at] == '?' || pattern[pattern_at] == text[text_at])
        {
            pattern_at += 1;
            text_at += 1;
        } else if pattern_at < pattern.len() && pattern[pattern_at] == '*' {
            star = Some((pattern_at, text_at));
            pattern_at += 1;
        } else if let Some((star_at, star_text)) = star {
            pattern_at = star_at + 1;
            text_at = star_text + 1;
            star = Some((star_at, star_text + 1));
        } else {
            return false;
        }
    }
    while pattern_at < pattern.len() && pattern[pattern_at] == '*' {
        pattern_at += 1;
    }
    pattern_at == pattern.len()
}

#[cfg(test)]
mod tests {
    use crate::replen_graph::ProjectKey;

    use super::*;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn id(project: &str, key: &str) -> Fallible<SymbolRef> {
        let project = ProjectKey::parse(project)?;
        Ok(SymbolRef::new(&project, key)?)
    }

    fn symbol(
        project: &str,
        key: &str,
        human: &str,
        file: &str,
        lines: (u32, u32),
    ) -> Fallible<CodeSymbol> {
        let range = Range::new(lines.0, 0, lines.1, 0)?;
        Ok(CodeSymbol::new(id(project, key)?, human, file, range)?)
    }

    fn precise(symbol: CodeSymbol, scip: &str) -> Fallible<CodeSymbol> {
        Ok(symbol.precise(scip)?)
    }

    fn signed(symbol: CodeSymbol, signature: &str) -> Fallible<CodeSymbol> {
        Ok(symbol.signed(signature)?)
    }

    fn note(path: &str, claims: &[(&str, usize)]) -> Fallible<SymbolNote> {
        let mut note = SymbolNote::new(NotePath::parse(path)?);
        for (target, line) in claims {
            note = note.with_claim(SymbolClaim::new(*target, *line));
        }
        Ok(note)
    }

    fn note_path(path: &str) -> NotePath {
        match NotePath::parse(path) {
            Ok(path) => path,
            Err(error) => panic!("the fixture path {path:?} is not a note path: {error}"),
        }
    }

    #[test]
    fn symbol_mapping_answers_both_directions_from_one_link_list() -> Fallible<()> {
        let run = precise(
            symbol(
                "alpha",
                "src/a.rs#Thing::run",
                "Thing::run",
                "src/a.rs",
                (3, 4),
            )?,
            "rust-analyzer cargo alpha 0.1.0 Thing#run().",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 7)])?];
        let map = SymbolMap::build(&notes, std::slice::from_ref(&run), &[]);
        let path = note_path("public/a.md");

        let from_note = map
            .symbols_for_note(&path)
            .ok_or("the note was not indexed")?;
        assert_eq!(from_note.links().len(), 1);
        let link = from_note.links()[0];
        assert_eq!(link.note(), &path);
        assert_eq!(link.symbol(), run.id());
        assert_eq!(link.method(), ResolutionMethod::Qualified);
        assert_eq!(link.confidence(), Confidence::Resolved);
        assert_eq!(link.line(), 7);
        assert_eq!(link.range(), run.range());
        assert_eq!(
            link.scip_id(),
            Some("rust-analyzer cargo alpha 0.1.0 Thing#run().")
        );
        assert!(link.identity_changed().is_none());

        match map.notes_for_symbol(run.id()) {
            SymbolNotes::Mapped(links) => {
                assert_eq!(links.len(), 1);
                assert_eq!(links[0].note(), &path);
                assert_eq!(links[0], link, "both directions are the same link");
            }
            other @ SymbolNotes::Unmapped(_) => {
                return Err(format!("expected a mapped symbol, got {other:?}").into());
            }
        }
        assert_eq!(map.links().len(), 1);
        assert_eq!(map.symbols(), &[run]);
        assert!(matches!(
            map.notes_for_symbol(&id("beta", "elsewhere")?),
            SymbolNotes::Unmapped(UnmappedReason::UnknownSymbol)
        ));
        assert!(
            map.symbols_for_note(&note_path("public/absent.md"))
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn symbol_mapping_separates_an_orphan_note_from_a_dangling_claim() -> Fallible<()> {
        let run = symbol(
            "alpha",
            "src/a.rs#Thing::run",
            "Thing::run",
            "src/a.rs",
            (3, 4),
        )?;
        let notes = vec![
            note("public/mapped.md", &[("alpha::Thing::run", 2)])?,
            note("public/prose.md", &[])?,
            note("public/broken.md", &[("alpha::Thing::gone", 4)])?,
        ];
        let map = SymbolMap::build(&notes, &[run], &[]);
        let mapped = note_path("public/mapped.md");
        let prose = note_path("public/prose.md");
        let broken = note_path("public/broken.md");

        assert_eq!(map.orphan_notes().to_vec(), vec![prose.clone()]);
        assert!(!map.orphan_notes().contains(&mapped));
        assert!(
            !map.orphan_notes().contains(&broken),
            "a note with a broken claim made a claim; it is dangling, not an orphan"
        );

        let prose_view = map
            .symbols_for_note(&prose)
            .ok_or("the prose note was not indexed")?;
        assert!(prose_view.is_orphan());
        assert!(!prose_view.is_resolved());
        assert_eq!(prose_view.links().len(), 0);
        assert_eq!(prose_view.dangling().len(), 0);
        assert!(!map.symbols_for_note(&mapped).ok_or("mapped")?.is_orphan());

        let broken_view = map
            .symbols_for_note(&broken)
            .ok_or("the broken note was not indexed")?;
        assert!(!broken_view.is_orphan());
        assert_eq!(broken_view.links().len(), 0);
        assert_eq!(broken_view.dangling().len(), 1);
        assert_eq!(broken_view.dangling()[0].line(), 4);
        assert_eq!(broken_view.dangling()[0].target(), "alpha::Thing::gone");
        assert!(matches!(
            broken_view.dangling()[0].problem(),
            SymbolProblem::NoSuchSymbol
        ));
        Ok(())
    }

    #[test]
    fn symbol_mapping_records_an_ambiguity_as_candidates_and_never_picks_one() -> Fallible<()> {
        let alpha = symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?;
        let beta = symbol("beta", "b#Thing::run", "Thing::run", "src/b.rs", (1, 2))?;
        let notes = vec![
            note("public/bare.md", &[("Thing::run", 3)])?,
            note("public/qualified.md", &[("beta::Thing::run", 3)])?,
        ];
        let map = SymbolMap::build(&notes, &[alpha.clone(), beta.clone()], &[]);

        let bare = map
            .symbols_for_note(&note_path("public/bare.md"))
            .ok_or("the bare note was not indexed")?;
        assert!(
            bare.links().is_empty(),
            "an ambiguous target resolves to nothing"
        );
        assert_eq!(bare.dangling().len(), 1);
        match bare.dangling()[0].problem() {
            SymbolProblem::Ambiguous { candidates } => {
                assert_eq!(candidates, &vec![alpha.id().clone(), beta.id().clone()]);
                assert_eq!(
                    bare.dangling()[0].problem().to_string(),
                    "more than one symbol does: alpha:a#Thing::run, beta:b#Thing::run"
                );
            }
            other => return Err(format!("expected ambiguity, got {other:?}").into()),
        }

        let qualified = map
            .symbols_for_note(&note_path("public/qualified.md"))
            .ok_or("the qualified note was not indexed")?;
        assert_eq!(qualified.links().len(), 1);
        assert_eq!(qualified.links()[0].symbol(), beta.id());
        assert_eq!(qualified.links()[0].method(), ResolutionMethod::Qualified);
        Ok(())
    }

    #[test]
    fn symbol_mapping_tries_the_scip_identity_before_a_human_key() -> Fallible<()> {
        let exact = precise(
            symbol(
                "alpha",
                "src/a.rs#Elsewhere",
                "Elsewhere",
                "src/a.rs",
                (1, 2),
            )?,
            "alpha::Thing::run",
        )?;
        let named = symbol(
            "alpha",
            "src/b.rs#Thing::run",
            "Thing::run",
            "src/b.rs",
            (1, 2),
        )?;
        let notes = vec![
            note("public/order.md", &[("alpha::Thing::run", 1)])?,
            note("public/bare.md", &[("Thing::run", 5)])?,
        ];
        let map = SymbolMap::build(&notes, &[exact.clone(), named.clone()], &[]);

        let order = map
            .symbols_for_note(&note_path("public/order.md"))
            .ok_or("the order note was not indexed")?;
        assert_eq!(order.links().len(), 1);
        assert_eq!(order.links()[0].symbol(), exact.id());
        assert_eq!(order.links()[0].method(), ResolutionMethod::Scip);
        assert_eq!(order.links()[0].confidence(), Confidence::Exact);

        let bare = map
            .symbols_for_note(&note_path("public/bare.md"))
            .ok_or("the bare note was not indexed")?;
        assert_eq!(bare.links().len(), 1);
        assert_eq!(bare.links()[0].symbol(), named.id());
        assert_eq!(bare.links()[0].method(), ResolutionMethod::HumanKey);
        assert_eq!(bare.links()[0].confidence(), Confidence::Heuristic);
        Ok(())
    }

    #[test]
    fn symbol_mapping_matches_a_file_claim_to_the_symbols_it_covers() -> Fallible<()> {
        let one = symbol("alpha", "src/a.rs#A::a", "A::a", "src/one/a.rs", (1, 2))?;
        let two = symbol("alpha", "src/b.rs#B::b", "B::b", "src/one/b.rs", (1, 2))?;
        let deep = symbol(
            "alpha",
            "src/c.rs#C::c",
            "C::c",
            "src/one/deep/c.rs",
            (1, 2),
        )?;
        let other = symbol("alpha", "src/d.rs#D::d", "D::d", "tests/d.rs", (1, 2))?;
        let notes = vec![
            note("public/glob.md", &[("src/one/*.rs", 2)])?,
            note("public/deep.md", &[("src/**/*.rs", 3)])?,
            note("public/exact.md", &[("tests/d.rs", 2)])?,
            note("public/none.md", &[("src/none/*.rs", 2)])?,
        ];
        let map = SymbolMap::build(
            &notes,
            &[one.clone(), two.clone(), deep.clone(), other.clone()],
            &[],
        );
        assert!(
            map.anchors().is_empty(),
            "a file claim names files, not an identity, so it leaves no anchor"
        );

        let glob = map
            .symbols_for_note(&note_path("public/glob.md"))
            .ok_or("the glob note was not indexed")?;
        assert_eq!(
            glob.links().len(),
            2,
            "a single star does not cross a separator"
        );
        assert_eq!(glob.links()[0].symbol(), one.id());
        assert_eq!(glob.links()[1].symbol(), two.id());
        for link in glob.links() {
            assert_eq!(link.method(), ResolutionMethod::PathGlob);
            assert_eq!(link.confidence(), Confidence::Resolved);
        }

        let deep_view = map
            .symbols_for_note(&note_path("public/deep.md"))
            .ok_or("the deep note was not indexed")?;
        assert_eq!(
            deep_view.links().len(),
            3,
            "a double star crosses a separator"
        );
        assert_eq!(deep_view.links()[2].symbol(), deep.id());
        assert!(
            map.unmapped_symbols().is_empty(),
            "a file claim maps the symbols it covers"
        );
        match map.notes_for_symbol(deep.id()) {
            SymbolNotes::Mapped(links) => {
                assert_eq!(links.len(), 1);
                assert_eq!(links[0].method(), ResolutionMethod::PathGlob);
            }
            other @ SymbolNotes::Unmapped(_) => {
                return Err(format!("a glob-covered symbol must be mapped: {other:?}").into());
            }
        }

        let exact = map
            .symbols_for_note(&note_path("public/exact.md"))
            .ok_or("the exact note was not indexed")?;
        assert_eq!(exact.links().len(), 1);
        assert_eq!(exact.links()[0].symbol(), other.id());

        let none = map
            .symbols_for_note(&note_path("public/none.md"))
            .ok_or("the none note was not indexed")?;
        assert_eq!(none.dangling().len(), 1);
        assert!(matches!(
            none.dangling()[0].problem(),
            SymbolProblem::NoSuchFile
        ));
        Ok(())
    }

    #[test]
    fn symbol_mapping_reads_a_target_without_a_separator_as_a_file_then_a_key() -> Fallible<()> {
        let load = symbol("alpha", "src/io.rs#load", "load", "src/io.rs", (1, 2))?;
        let notes = vec![
            note("public/free.md", &[("load", 3)])?,
            note("public/path.md", &[("src/io.rs", 3)])?,
            note("public/none.md", &[("src/absent.rs", 3)])?,
        ];
        let map = SymbolMap::build(&notes, std::slice::from_ref(&load), &[]);

        // A file step that matches nothing falls through to the human key: a
        // free function has no container to qualify it with.
        let free = map
            .symbols_for_note(&note_path("public/free.md"))
            .ok_or("the free-function note was not indexed")?;
        assert_eq!(free.links().len(), 1);
        assert_eq!(free.links()[0].symbol(), load.id());
        assert_eq!(free.links()[0].method(), ResolutionMethod::HumanKey);
        assert_eq!(free.links()[0].confidence(), Confidence::Heuristic);

        // A target that does name a declared file is still a file claim, and
        // the path step answers first.
        let path = map
            .symbols_for_note(&note_path("public/path.md"))
            .ok_or("the path note was not indexed")?;
        assert_eq!(path.links().len(), 1);
        assert_eq!(path.links()[0].method(), ResolutionMethod::PathGlob);

        // A target that matches neither is a file problem, because a target
        // with no `::` is tried as a path first.
        let none = map
            .symbols_for_note(&note_path("public/none.md"))
            .ok_or("the missing-file note was not indexed")?;
        assert_eq!(none.dangling().len(), 1);
        assert!(matches!(
            none.dangling()[0].problem(),
            SymbolProblem::NoSuchFile
        ));
        Ok(())
    }

    #[test]
    fn symbol_mapping_a_star_stays_inside_a_component_and_a_double_star_crosses() {
        assert!(glob_matches("src/*.rs", "src/a.rs"));
        assert!(!glob_matches("src/*.rs", "src/deep/a.rs"));
        assert!(glob_matches("src/**/*.rs", "src/deep/a.rs"));
        assert!(glob_matches("**/*.rs", "a.rs"));
        assert!(glob_matches("**/*.rs", "src/deep/a.rs"));
        assert!(glob_matches("src/?.rs", "src/a.rs"));
        assert!(!glob_matches("src/?.rs", "src/ab.rs"));
        assert!(glob_matches("src/a.rs", "src/a.rs"));
        assert!(!glob_matches("src/a.rs", "src/b.rs"));
        assert!(!glob_matches("src/a.rs", "src/a.rs.bak"));
    }

    #[test]
    fn symbol_mapping_records_a_method_and_a_confidence_on_every_link() -> Fallible<()> {
        let exact = precise(
            symbol("alpha", "a#Exact", "Elsewhere", "src/a.rs", (1, 2))?,
            "scip::exact",
        )?;
        let qualified = symbol("alpha", "b#Thing::run", "Thing::run", "src/b.rs", (1, 2))?;
        let bare = symbol("alpha", "c#Solo::go", "Solo::go", "src/c.rs", (1, 2))?;
        let file = symbol("alpha", "d#File", "File::only", "src/d.rs", (1, 2))?;
        let notes = vec![
            note("public/scip.md", &[("scip::exact", 1)])?,
            note("public/qualified.md", &[("alpha::Thing::run", 1)])?,
            note("public/bare.md", &[("Solo::go", 1)])?,
            note("public/file.md", &[("src/d.rs", 1)])?,
        ];
        let map = SymbolMap::build(&notes, &[exact, qualified, bare, file], &[]);
        let expected = [
            ("public/scip.md", ResolutionMethod::Scip, Confidence::Exact),
            (
                "public/qualified.md",
                ResolutionMethod::Qualified,
                Confidence::Resolved,
            ),
            (
                "public/bare.md",
                ResolutionMethod::HumanKey,
                Confidence::Heuristic,
            ),
            (
                "public/file.md",
                ResolutionMethod::PathGlob,
                Confidence::Resolved,
            ),
        ];
        assert_eq!(map.links().len(), expected.len());
        for (path, method, confidence) in expected {
            let view = map
                .symbols_for_note(&note_path(path))
                .ok_or("a fixture note was not indexed")?;
            assert_eq!(view.links().len(), 1);
            assert_eq!(view.links()[0].method(), method, "{path}");
            assert_eq!(view.links()[0].confidence(), confidence, "{path}");
            assert_eq!(view.links()[0].method().to_string(), method.as_str());
        }
        Ok(())
    }

    #[test]
    fn symbol_mapping_names_every_symbol_it_does_not_map() -> Fallible<()> {
        let mapped = symbol("alpha", "a#Mapped::run", "Mapped::run", "src/a.rs", (1, 2))?;
        let unclaimed = symbol("alpha", "b#Unclaimed", "Unclaimed", "src/b.rs", (1, 2))?;
        let private = symbol("alpha", "c#Private", "Private", "src/c.rs", (1, 2))?;
        let notes = vec![note("public/a.md", &[("alpha::Mapped::run", 1)])?];
        let map = SymbolMap::build(
            &notes,
            &[mapped.clone(), unclaimed.clone(), private.clone()],
            &[],
        );

        assert_eq!(
            map.unmapped_symbols().to_vec(),
            vec![unclaimed.id().clone(), private.id().clone()]
        );
        assert_eq!(map.notes_for_symbol(unclaimed.id()).links().len(), 0);
        match map.notes_for_symbol(mapped.id()) {
            SymbolNotes::Mapped(links) => assert_eq!(links.len(), 1),
            other @ SymbolNotes::Unmapped(_) => {
                return Err(format!("expected a mapped symbol, got {other:?}").into());
            }
        }
        assert!(matches!(
            map.notes_for_symbol(unclaimed.id()),
            SymbolNotes::Unmapped(UnmappedReason::NoClaim)
        ));
        assert_eq!(
            map.notes_for_symbol(unclaimed.id()).reason(),
            Some(UnmappedReason::NoClaim)
        );
        assert_eq!(UnmappedReason::NoClaim.to_string(), "no-claim");

        for symbol in [&mapped, &unclaimed, &private] {
            let answered = map.notes_for_symbol(symbol.id()).is_mapped();
            let listed = map.unmapped_symbols().contains(symbol.id());
            assert_ne!(
                answered, listed,
                "a catalog symbol is either mapped or named as unmapped, never both or neither"
            );
        }
        Ok(())
    }

    #[test]
    fn symbol_mapping_partitions_the_notes_it_was_built_from() -> Fallible<()> {
        let run = symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?;
        let notes = vec![
            note("public/mapped.md", &[("alpha::Thing::run", 2)])?,
            note("public/dangling.md", &[("alpha::Thing::gone", 2)])?,
            note("public/orphan.md", &[])?,
            note(
                "public/mixed.md",
                &[("alpha::Thing::run", 2), ("alpha::Thing::gone", 8)],
            )?,
            note("public/mapped.md", &[("src/a.rs", 9)])?,
        ];
        let map = SymbolMap::build(&notes, &[run], &[]);

        assert_eq!(map.notes().len(), 4, "a duplicate path is one note");
        let mut resolved = 0;
        let mut dangling = 0;
        let mut orphans = 0;
        for path in map.notes() {
            assert!(map.knows_note(path));
            let view = map
                .symbols_for_note(path)
                .ok_or("an indexed note lost its row")?;
            if view.is_orphan() {
                orphans += 1;
            }
            if view.is_resolved() {
                resolved += 1;
            }
            if !view.dangling().is_empty() {
                dangling += 1;
            }
            if !view.is_orphan() {
                assert!(
                    view.links().len() <= 1,
                    "{path}: one link per (note, symbol), the strongest method"
                );
            }
        }
        assert_eq!((resolved, dangling, orphans), (2, 2, 1));
        assert_eq!(map.orphan_notes(), &[note_path("public/orphan.md")]);

        let mixed = map
            .symbols_for_note(&note_path("public/mixed.md"))
            .ok_or("the mixed note was not indexed")?;
        assert!(mixed.is_resolved());
        assert_eq!(
            mixed.dangling().len(),
            1,
            "a note can be mapped and dangling"
        );

        // One link per (note, symbol): the qualified key wins over the file
        // glob that also covers the symbol, because the note said its name and
        // not only its file's.
        let mapped = map
            .symbols_for_note(&note_path("public/mapped.md"))
            .ok_or("the mapped note was not indexed")?;
        assert_eq!(mapped.links().len(), 1);
        assert_eq!(
            mapped.links()[0].method(),
            ResolutionMethod::Qualified,
            "dedup keeps the strongest method"
        );
        assert_eq!(
            mapped.links()[0].line(),
            2,
            "the kept link is the strongest method's claim"
        );

        assert!(
            map.symbols_for_note(&note_path("public/absent.md"))
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn rename_orphans_a_moved_symbol_by_identity_and_refreshes_its_range() -> Fallible<()> {
        let before = precise(
            symbol(
                "alpha",
                "src/a.rs#Thing::run",
                "Thing::run",
                "src/a.rs",
                (3, 4),
            )?,
            "scip-run",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 7)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);
        assert_eq!(first.anchors().len(), 1);
        assert_eq!(first.anchors()[0].range(), before.range());

        // The symbol kept its SCIP identity, but its spelling changed and its
        // range moved to another file. The claim text no longer resolves; the
        // anchor must, and the link must carry the new range.
        let after = precise(
            symbol(
                "alpha",
                "src/b.rs#Thing::run",
                "module_b::Thing::run",
                "src/b.rs",
                (90, 92),
            )?,
            "scip-run",
        )?;
        let second = SymbolMap::build(&notes, std::slice::from_ref(&after), first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the moved note was not indexed")?;
        assert_eq!(view.links().len(), 1, "a moved symbol must keep its link");
        let link = view.links()[0];
        assert_eq!(link.symbol(), after.id());
        assert_eq!(link.method(), ResolutionMethod::Identity);
        assert_eq!(link.confidence(), Confidence::Exact);
        assert_eq!(
            link.range(),
            after.range(),
            "the link carries the current range"
        );
        assert_eq!(link.human_key(), "module_b::Thing::run");
        assert!(
            link.identity_changed().is_none(),
            "the identity did not change, so no change is recorded"
        );
        assert_eq!(second.anchors().len(), 1);
        assert_eq!(
            second.anchors()[0].range(),
            after.range(),
            "the next build's anchor carries the new range"
        );
        Ok(())
    }

    #[test]
    fn rename_orphans_a_container_rename_and_records_the_identity_change() -> Fallible<()> {
        let before = signed(
            precise(
                symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?,
                "scip-1",
            )?,
            "fn run(&self) -> u8",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 4)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);

        let after = signed(
            precise(
                symbol("alpha", "a#Other::run", "Other::run", "src/a.rs", (5, 6))?,
                "scip-2",
            )?,
            "fn run(&self) -> u8",
        )?;
        let second = SymbolMap::build(&notes, std::slice::from_ref(&after), first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the renamed note was not indexed")?;
        assert_eq!(view.links().len(), 1);
        let link = view.links()[0];
        assert_eq!(link.symbol(), after.id());
        assert_eq!(link.method(), ResolutionMethod::Signature);
        assert_eq!(link.confidence(), Confidence::Heuristic);
        let change = link
            .identity_changed()
            .ok_or("a relink after an identity change must record it")?;
        assert_eq!(change.previous(), before.id());
        assert_eq!(change.previous_scip(), Some("scip-1"));
        assert_eq!(change.current(), after.id());
        Ok(())
    }

    #[test]
    fn rename_orphans_a_renamed_symbol_and_surfaces_the_finding() -> Fallible<()> {
        let before = signed(
            precise(
                symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?,
                "scip-1",
            )?,
            "fn run(&self) -> u8",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 4)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);

        let after = signed(
            precise(
                symbol(
                    "alpha",
                    "a#Thing::execute",
                    "Thing::execute",
                    "src/a.rs",
                    (1, 2),
                )?,
                "scip-2",
            )?,
            "fn run(&self) -> u8",
        )?;
        let second = SymbolMap::build(&notes, std::slice::from_ref(&after), first.anchors());
        let path = note_path("public/a.md");
        let view = second
            .symbols_for_note(&path)
            .ok_or("the renamed note was not indexed")?;
        assert!(
            view.links().is_empty(),
            "a renamed symbol must not be silently reattached"
        );
        assert_eq!(view.dangling().len(), 1);
        match view.dangling()[0].problem() {
            SymbolProblem::Orphaned {
                anchored,
                candidates,
            } => {
                assert_eq!(anchored, before.id());
                assert!(candidates.is_empty(), "nothing answers to the old shape");
            }
            other => return Err(format!("expected an orphan, got {other:?}").into()),
        }
        assert!(
            !second.orphan_notes().contains(&path),
            "the note made a claim; its link is orphaned, the note is not"
        );
        assert_eq!(
            second.anchors().len(),
            1,
            "the orphan's anchor survives the rebuild"
        );

        let third = SymbolMap::build(&notes, &[after], second.anchors());
        let third_view = third
            .symbols_for_note(&path)
            .ok_or("the note was not indexed on the third build")?;
        assert_eq!(third_view.dangling().len(), 1);
        assert!(third_view.dangling()[0].problem().is_orphaned());
        Ok(())
    }

    #[test]
    fn rename_orphans_a_stranger_that_occupies_the_old_range() -> Fallible<()> {
        let before = signed(
            precise(
                symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (3, 4))?,
                "scip-1",
            )?,
            "fn run(&self) -> u8",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 1)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);

        // The replacement sits in the same file, at the same range, with the
        // same human key - and a different signature. A range-keyed anchor
        // would attach it; identity and shape refuse.
        let after = signed(
            precise(
                symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (3, 4))?,
                "scip-2",
            )?,
            "fn run(&self) -> String",
        )?;
        let second = SymbolMap::build(&notes, std::slice::from_ref(&after), first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.links().len(), 0);
        match view.dangling()[0].problem() {
            SymbolProblem::Orphaned {
                anchored,
                candidates,
            } => {
                assert_eq!(anchored, before.id());
                assert_eq!(candidates, &vec![after.id().clone()]);
            }
            other => return Err(format!("expected an orphan, got {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn rename_orphans_names_the_anchored_identity_and_the_candidates_it_refused() -> Fallible<()> {
        let before = signed(
            precise(
                symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?,
                "scip-1",
            )?,
            "fn run(&self) -> u8",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 4)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);

        // The name now resolves to a different row whose signature does not
        // confirm the change. The reader must be told both what was lost and
        // what was refused.
        let after = signed(
            precise(
                symbol("alpha", "b#Thing::run", "Thing::run", "src/b.rs", (1, 2))?,
                "scip-2",
            )?,
            "fn run(&self) -> String",
        )?;
        let second = SymbolMap::build(&notes, std::slice::from_ref(&after), first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.dangling().len(), 1);
        assert_eq!(
            view.dangling()[0].problem().to_string(),
            "the identity it described is gone (alpha:a#Thing::run); \
             same-named candidates refused: alpha:b#Thing::run"
        );
        assert_eq!(
            view.dangling()[0].to_string(),
            "public/a.md:4 alpha::Thing::run: the identity it described is gone \
             (alpha:a#Thing::run); same-named candidates refused: alpha:b#Thing::run"
        );
        Ok(())
    }

    #[test]
    fn rename_orphans_a_catalog_that_repeats_a_scip_identity() -> Fallible<()> {
        let alpha = precise(symbol("alpha", "a#A", "A", "src/a.rs", (1, 2))?, "dup")?;
        let note = note("public/a.md", &[("dup", 4)])?;
        let first = SymbolMap::build(
            std::slice::from_ref(&note),
            std::slice::from_ref(&alpha),
            &[],
        );
        assert_eq!(first.links().len(), 1);
        assert_eq!(first.anchors().len(), 1);

        // `replen-graph`'s UNIQUE index makes a duplicated SCIP identity
        // unreachable in production, but the map is also built from a literal
        // catalog. Without an anchor the duplicated identity is ambiguous.
        let beta = precise(symbol("beta", "b#B", "B", "src/b.rs", (1, 2))?, "dup")?;
        let bare = SymbolMap::build(
            std::slice::from_ref(&note),
            &[alpha.clone(), beta.clone()],
            &[],
        );
        let bare_view = bare
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(bare_view.links().len(), 0);
        match bare_view.dangling()[0].problem() {
            SymbolProblem::Ambiguous { candidates } => {
                assert_eq!(candidates, &vec![alpha.id().clone(), beta.id().clone()]);
            }
            other => return Err(format!("expected ambiguity, got {other:?}").into()),
        }

        // With the anchor, the note's own identity wins among the candidates,
        // exactly as it does for a human-key ambiguity.
        let anchored = SymbolMap::build(&[note], &[alpha.clone(), beta], first.anchors());
        let view = anchored
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.dangling().len(), 0);
        assert_eq!(view.links().len(), 1);
        assert_eq!(view.links()[0].symbol(), alpha.id());
        assert_eq!(view.links()[0].method(), ResolutionMethod::Identity);
        assert_eq!(view.links()[0].confidence(), Confidence::Exact);
        Ok(())
    }

    #[test]
    fn rename_orphans_a_name_taken_by_a_lookalike_and_records_the_change() -> Fallible<()> {
        let before = signed(
            precise(
                symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?,
                "scip-1",
            )?,
            "fn run(&self) -> u8",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 1)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);

        let after = signed(
            precise(
                symbol("alpha", "b#Thing::run", "Thing::run", "src/b.rs", (1, 2))?,
                "scip-2",
            )?,
            "fn run(&self) -> u8",
        )?;
        let second = SymbolMap::build(&notes, std::slice::from_ref(&after), first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.links().len(), 1);
        let link = view.links()[0];
        assert_eq!(link.symbol(), after.id());
        assert_eq!(link.method(), ResolutionMethod::Signature);
        assert_eq!(link.confidence(), Confidence::Heuristic);
        let change = link
            .identity_changed()
            .ok_or("reattaching a lookalike must record the identity change")?;
        assert_eq!(change.previous(), before.id());
        assert_eq!(change.current(), after.id());
        assert_eq!(
            link.to_string(),
            "public/a.md:1 alpha:b#Thing::run (signature, heuristic) (identity changed from alpha:a#Thing::run to alpha:b#Thing::run)"
        );
        Ok(())
    }

    #[test]
    fn rename_orphans_keeps_an_anchor_only_while_the_note_claims_it() -> Fallible<()> {
        let run = precise(
            symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?,
            "scip-run",
        )?;
        let first = SymbolMap::build(
            &[note("public/a.md", &[("alpha::Thing::run", 3)])?],
            std::slice::from_ref(&run),
            &[],
        );
        assert_eq!(first.anchors().len(), 1);

        let second = SymbolMap::build(&[note("public/a.md", &[])?], &[run], first.anchors());
        assert!(
            second.anchors().is_empty(),
            "a claim the note no longer writes leaves no anchor"
        );
        assert_eq!(second.orphan_notes(), &[note_path("public/a.md")]);
        Ok(())
    }

    #[test]
    fn rename_orphans_keeps_a_link_whose_identity_is_one_ambiguity_candidate() -> Fallible<()> {
        let run = symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?;
        let notes = vec![note("public/a.md", &[("Thing::run", 4)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&run), &[]);
        let before = first
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed on the first build")?;
        assert_eq!(before.links()[0].method(), ResolutionMethod::HumanKey);

        // A second project makes the bare name ambiguous. The anchor says
        // which symbol the note meant, so the existing link survives.
        let rival = symbol("beta", "b#Thing::run", "Thing::run", "src/b.rs", (1, 2))?;
        let second = SymbolMap::build(&notes, &[run.clone(), rival], first.anchors());
        let after = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed on the second build")?;
        assert_eq!(after.links().len(), 1);
        assert_eq!(after.links()[0].symbol(), run.id());
        assert_eq!(after.links()[0].method(), ResolutionMethod::Identity);
        assert_eq!(after.links()[0].confidence(), Confidence::Resolved);
        assert!(
            after.dangling().is_empty(),
            "a known identity resolves an ambiguity the anchor can answer"
        );
        Ok(())
    }

    #[test]
    fn rename_orphans_a_graph_row_without_a_scip_identity() -> Fallible<()> {
        // An approximate-only symbol is identified by its graph row. The row
        // survived while its display name changed, so the claim text stops
        // resolving and the identity has to answer.
        let before = symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 6)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);

        let after = symbol(
            "alpha",
            "a#Thing::run",
            "renamed::Thing::run",
            "src/b.rs",
            (9, 10),
        )?;
        let second = SymbolMap::build(&notes, std::slice::from_ref(&after), first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.links().len(), 1);
        assert_eq!(view.links()[0].symbol(), after.id());
        assert_eq!(view.links()[0].method(), ResolutionMethod::Identity);
        assert_eq!(view.links()[0].confidence(), Confidence::Resolved);
        assert_eq!(view.links()[0].range(), after.range());
        assert!(view.links()[0].identity_changed().is_none());
        Ok(())
    }

    #[test]
    fn rename_orphans_reports_a_row_match_as_resolved_when_one_side_lost_its_scip() -> Fallible<()>
    {
        // First build: the precise pass saw the definition, so the anchor
        // carries both the SCIP identity and the graph row.
        let before = precise(
            symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?,
            "scip-run",
        )?;
        let notes = vec![note("public/a.md", &[("Thing::run", 3)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&before), &[]);
        assert_eq!(first.anchors()[0].scip_id(), Some("scip-run"));

        // Next build: the precise pass did not run. The same row is there
        // without a SCIP identity, and a second project's symbol makes the bare
        // key ambiguous. The anchor resolves the ambiguity by the row it
        // recorded, and a row match earns `resolved`, not `exact`.
        let kept = symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?;
        let rival = symbol("beta", "b#Thing::run", "Thing::run", "src/b.rs", (1, 2))?;
        let second = SymbolMap::build(&notes, &[kept.clone(), rival], first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.dangling().len(), 0);
        assert_eq!(view.links().len(), 1);
        assert_eq!(view.links()[0].symbol(), kept.id());
        assert_eq!(view.links()[0].method(), ResolutionMethod::Identity);
        assert_eq!(
            view.links()[0].confidence(),
            Confidence::Resolved,
            "the identity that matched is the graph row, and a row match is resolved"
        );
        assert!(view.links()[0].scip_id().is_none());

        // The other direction: the anchor has no SCIP and the symbol does. The
        // row is still the identity that matched, so it is still `resolved`.
        let approximate = symbol("gamma", "c#Solo::go", "Solo::go", "src/c.rs", (1, 2))?;
        let notes = vec![note("public/c.md", &[("Solo::go", 5)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&approximate), &[]);
        assert_eq!(first.anchors()[0].scip_id(), None);
        let precise_after = precise(
            symbol("gamma", "c#Solo::go", "Solo::go", "src/c.rs", (7, 8))?,
            "scip-new",
        )?;
        let other = symbol("delta", "d#Solo::go", "Solo::go", "src/d.rs", (1, 2))?;
        let second = SymbolMap::build(&notes, &[precise_after.clone(), other], first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/c.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.dangling().len(), 0);
        assert_eq!(view.links().len(), 1);
        assert_eq!(view.links()[0].symbol(), precise_after.id());
        assert_eq!(view.links()[0].method(), ResolutionMethod::Identity);
        assert_eq!(
            view.links()[0].confidence(),
            Confidence::Resolved,
            "the anchor only recorded the row, so the row is what matched"
        );
        Ok(())
    }

    #[test]
    fn symbol_mapping_records_no_change_when_the_identity_did_not_move() -> Fallible<()> {
        let run = precise(
            symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", (1, 2))?,
            "scip-run",
        )?;
        let notes = vec![note("public/a.md", &[("alpha::Thing::run", 3)])?];
        let first = SymbolMap::build(&notes, std::slice::from_ref(&run), &[]);
        let second = SymbolMap::build(&notes, std::slice::from_ref(&run), first.anchors());
        let view = second
            .symbols_for_note(&note_path("public/a.md"))
            .ok_or("the note was not indexed")?;
        assert_eq!(view.links().len(), 1);
        assert_eq!(
            view.links()[0].method(),
            ResolutionMethod::Qualified,
            "the text still answers, so the anchor does not relink"
        );
        assert!(
            view.links()[0].identity_changed().is_none(),
            "an unchanged identity records no change"
        );
        assert_eq!(second.anchors(), first.anchors());
        Ok(())
    }
}
