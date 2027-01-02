//! The document graph: what links to what, and why (X7.9d).
//!
//! # What this is
//!
//! [`DocumentGraph::build`] reads the documents [`crate::replen_knowledge::absorb_corpus`] parsed
//! and records one [`Edge`] for every relation a document asserts: a record that
//! supersedes another, a section that names a document, a document that names a
//! crate, a section that claims something about a symbol, and the coverage
//! matrix's row that says which decision governs an area. [`DocumentGraph::related`]
//! answers the neighbours of a node with the relation, the direction, the citing
//! section and the freshness, within [`MAX_DEPTH`] hops and [`MAX_NEIGHBOURS`]
//! items, and says what the cap hid; [`DocumentGraph::subject`] answers the same
//! question anchored on a subject node; [`DocumentGraph::coverage`] answers the
//! matrix's rows.
//!
//! # The six relations, and the question each answers
//!
//! | Relation | Asserted by | Answers |
//! |---|---|---|
//! | [`Relation::GovernedBy`] | a coverage row | which decision governs this area |
//! | [`Relation::Supersedes`] | a record's frontmatter | which decision this one replaces |
//! | [`Relation::SupersededBy`] | a record's frontmatter | which decision replaces this one |
//! | [`Relation::Links`] | a section's prose | which document this sentence names |
//! | [`Relation::ClaimsAbout`] | a section's code span | which symbol this section asserts something about |
//! | [`Relation::SharesSubject`] | a document's prose | which crate this document is about |
//!
//! The variants are declared strongest first, and that declaration order is the
//! order a neighbour's [`Reach`]es are listed in: a decision that governs an area
//! outranks a decision that supersedes it, which outranks a sentence that names
//! it, which outranks a claim about a symbol, which outranks a crate two
//! documents happen to mention. A new relation is placed where it ranks.
//!
//! # A node is a path, a symbol or a crate
//!
//! A document's node id is its corpus id - the repository-relative path - because
//! that is the address a caller opens. A symbol and a crate carry a prefix
//! ([`SYMBOL_PREFIX`], [`CRATE_PREFIX`]) because they are not files: `symbol:` is
//! a name the prose asserted, and `crate:` is a subject the prose and the matrix
//! share. A record's id (`ADR-0006`) is an **alias**, not a node:
//! [`DocumentGraph::document_for`] resolves it to the document that declares it,
//! so `related("ADR-0006")` and a path under the marker to the record are the
//! same question. The alias exists because the prose writes `ADR-0006` and the
//! path is what a result has to carry.
//!
//! # Where a relation comes from, and where it stops
//!
//! A section's prose is read for the documents it names and the symbols it
//! claims about, and a record's frontmatter for the decisions it replaces. The
//! frontmatter is **not** prose: it is the preamble's first lines, its fields are
//! read once by `fields_of`, and the prose scan starts after it, so a
//! `supersedes: [ADR-0002]` is one edge and not a second one from a scan that saw
//! the same id again. What is left of the preamble - a page's introduction before
//! its first heading - is prose and is read.
//!
//! A record id that resolves to no document is a [`BrokenLink`], not an edge: an
//! id names a record, so an id that names none is a fact the graph reports rather
//! than a node it invents. One link is one document, section and target: a row's
//! decision cell and the section's prose both name the same missing record, and a
//! row that names N crates used to report it N times besides, so the report is
//! sorted and deduplicated by what it says. The unit is not the sentence - two
//! sentences in one section naming the same missing record are one link, because
//! [`BrokenLink`] carries nothing that could tell them apart, while two sections
//! are two links, because the anchor is what says where. A path that is not a
//! corpus document is not broken - a corpus declaration decides what it indexes,
//! so `crates/replen-graph/src/lib.rs` is a path outside the corpus and not a missing
//! document.
//!
//! # A derived edge is not a second position
//!
//! An edge records the **anchor** of the section that asserted it, never a line.
//! The line belongs to the section that wrote it, and [`Citation`] is read from
//! the corpus the question is asked of, through
//! [`CorpusDocument::section`](crate::replen_knowledge::absorb_corpus::CorpusDocument::section), at
//! query time. Two consequences, both tested: a heading that moves moves its
//! citation without a rebuild, and a link written `docs/errors.md:42` carries no
//! `42` anywhere - the number is a position in a document this graph did not
//! write, and storing it would be a second line number competing with the one the
//! target's own section reports.
//!
//! The anchor a link names (`docs/errors.md#schema-invalid`) is dropped for the
//! same reason: it is the target's address, and the target is where it is
//! resolved. What the edge keeps is the citing side - which document, which
//! section - because that is the only side this graph owns.
//!
//! # Every edge is stale-aware, by `replen-graph`'s rule
//!
//! [`Freshness`] is `replen-graph`'s `freshness` rule applied to a document instead
//! of a repository: a build records the hash it read, the question names the
//! corpus it is asked of, and the two are compared. They agree, the edge is
//! [`Freshness::Fresh`]; they disagree, it is [`Freshness::Stale`] naming both
//! hashes; a side that names none is [`Freshness::Unknown`] rather than fresh,
//! exactly as an unstamped graph is, because the guard cannot disagree with a
//! fact nobody stated. A document the corpus no longer holds is stale rather than
//! unknown - the hash names nothing now, which is a disagreement the corpus
//! stated, and it is the same reading
//! [`CorpusIndex::staleness`](crate::replen_knowledge::absorb_index::CorpusIndex::staleness) takes
//! of a document that disappeared.
//!
//! An edge is checked on every end that is a document: the document that asserted
//! it (always) and the target when the target is a corpus document. A `symbol:`
//! or `crate:` target is not a document and is not a side the guard can check, so
//! it does not make the edge unknown: the guard's question is about documents,
//! and a symbol has no bytes here to disagree about.
//!
//! # What the reference's units do, and what changed
//!
//! `knowledge-mcp`'s `src/graph.rs` is 1,243 lines of edges between documents, and
//! the six suites that pin them are `tests/related.rs`, `tests/subject.rs`,
//! `tests/subject_queries.rs`, `tests/scope.rs`, `tests/coverage.rs` and
//! `tests/discovery.rs`. Four of the six are answered here and two are not:
//! `tests/scope.rs` and `tests/discovery.rs` ask the index a question rather than
//! the edges - what a kind of document is in scope for, and what the corpus holds
//! that the store has not seen - so neither is delivered by this slice, and both
//! are named as dropped, with that reason, in X7.9f, which is still open. What
//! each edge means there:
//!
//! - `depends-on`, `supersedes`, `amends`, `superseded-by` are an ADR's
//!   frontmatter, read from the metadata block: the record states its relation to
//!   another record. **Taken** as [`Relation::Supersedes`] and
//!   [`Relation::SupersededBy`], the two this tree's records declare; `depends-on`
//!   and `amends` are not, because no record here carries those fields and a
//!   relation nothing can assert is a vocabulary, not an edge.
//! - `reports-on` is a report file's name naming the decision it reports on: a
//!   file under `.opencode/decisions/reports/` whose name carries that
//!   decision's number. **Not taken**: this tree has no reports tree - an item's
//!   report is the board's row (ADR-0013) - so the edge would be a node kind with
//!   no documents under it.
//! - `documents` is a page documenting a decision, emitted by a kind-specific
//!   branch (a wiki page that names an ADR), and `mentions-symbol` is a body
//!   reference, emitted by the body branch. A wiki page that names an ADR gets
//!   **both** for one sentence, which is why the reference's `related` answers
//!   `documents (in)` and `mentions-symbol (in)` for one page. **Taken** as one
//!   relation, [`Relation::Links`]: the relation says what the sentence did, not
//!   which branch saw it, so one sentence is one edge. The reference's
//!   `mentions-symbol` also covers symbols, and that half is
//!   [`Relation::ClaimsAbout`].
//! - `same-corpus` is two documents sharing a module or library token, chained in
//!   path order (`A—B—C`) so the edge count stays linear instead of quadratic.
//!   **Taken** as [`Relation::SharesSubject`], with the node rather than the
//!   chain: every document that names a crate links to `crate:<name>`. That is
//!   linear in the same way and it keeps the subject answerable from one node -
//!   and that node is the one the coverage matrix governs, so a document and the
//!   decision that governs what it is about are one hop apart, which the chain
//!   cannot offer from its interior.
//! - `governed-by` is a coverage cell: the matrix records that a library or a
//!   curated symbol is governed by a decision, by the reference's own
//!   coverage-relations decision. **Taken** as
//!   [`Relation::GovernedBy`], from the crate or path the row names to the record
//!   it names. The reference keys the row by library and by symbol; this tree's
//!   matrix has `Area | Crates | Governing decision | Status`, so the subject is
//!   a crate or a path and the symbol channel is [`Relation::ClaimsAbout`].
//! - `cites` is a body path under the curated reference-notes chapter, which the
//!   reference's own reference-notes decision calls a citation rather than a
//!   mention. **Not taken**: this corpus has no
//!   reference-notes chapter, and a relation whose predicate is "the path starts
//!   with a chapter that does not exist here" is a rule about another tree.
//!
//! Three further differences are not in the vocabulary but in the shape:
//!
//! - **The line.** The reference's `Edge.detail` carries "the section anchor, the
//!   shared module token, or the matched line", and its `extract_path_refs`
//!   returns a `path:line` pair that becomes `anchor:line` in the detail. Here the
//!   anchor has its own field, the line is not stored at all, and a `path:line`
//!   reference drops its number (see above).
//! - **The stoplist.** The reference decides what a symbol is with a 200-entry
//!   list of names drawn from the varo tree's dependencies (`glfw`, `entt`,
//!   `glm`) and its command names. This tree's rule is a shape rule - a qualified
//!   name, a `snake_case` name, or a `PascalCase` name that is not an acronym - plus
//!   the four `PascalCase` language keywords that survive it. The cost is stated
//!   rather than hidden: a bare lowercase identifier that is not `snake_case`
//!   (`freshness`) is not read as a symbol, because the rule that would accept it
//!   accepts every English word of the same length, and resolving a bare name is
//!   the code graph's job, not this one's.
//! - **The neighbour cap.** The reference caps `related` at `MAX_NEIGHBOURS` and
//!   reports the truncation. **Taken**, with the cap, the report and the same
//!   number: this corpus's widest node reaches 153 documents in one hop and 682 of
//!   its 687 nodes in four, so an uncapped answer is a list no caller reads, and a
//!   cut answer that did not say it was cut would be worse than the long one. The
//!   budget is a different bound: X7.9c's budget bounds an excerpt's tokens and
//!   `related` never passes through it.
//!
//! # A pure core
//!
//! [`DocumentGraph::build`], [`DocumentGraph::related`],
//! [`DocumentGraph::subject`], [`DocumentGraph::coverage`] and
//! [`DocumentGraph::freshness`] touch nothing: a corpus is a value, and the
//! corpus a question is asked of is an argument. No function here reads a clock,
//! a file, a network or a model, which is what makes two builds of one corpus the
//! same edges.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_vault::parse::Document;

use crate::replen_knowledge::absorb_corpus::{Corpus, CorpusDocument, DocKind, Section};

/// The prefix of a node that is a symbol the prose asserted.
pub const SYMBOL_PREFIX: &str = "symbol:";

/// The prefix of a node that is a subject a document and the matrix share.
pub const CRATE_PREFIX: &str = "crate:";

/// The most hops [`DocumentGraph::related`] will walk.
///
/// A bound rather than a tuning: every hop is another document's edges, and four
/// is where the walk stops finding new documents - the widest node in this corpus
/// reaches 682 of its 687 nodes within four hops, so a fifth hop re-finds the
/// corpus rather than its neighbours. The bound is the depth's; the size of the
/// answer is [`MAX_NEIGHBOURS`]'s, and the two are separate because one hop can
/// already reach 153 documents.
pub const MAX_DEPTH: u8 = 4;

/// The most neighbours [`DocumentGraph::related`] returns.
///
/// A bound rather than a tuning, and the reference's number: this corpus's widest
/// node reaches 153 documents in one hop, and 682 of its 687 nodes in four, which
/// is a list no caller reads and an answer that is the corpus. The cap keeps the
/// shallowest and strongest neighbours - the order the list is already in - and
/// [`Truncation`] says how many it hid, so a cut answer is reported as cut and
/// never returned as the whole walk.
pub const MAX_NEIGHBOURS: usize = 40;

/// The repository roots a bare token must start with to be read as a path.
///
/// A path in this tree's prose is written either with a known root
/// (`crates/replen-graph/src/lib.rs`) or with a `.md` ending (`docs/errors.md`), and
/// the two rules together are what keeps `and/or` and `some/word` out of the
/// graph. The list is this tree's top-level directories, read from the layout;
/// the reference's list named varo's (`libs/`, `mcps/`, `third_parties/`).
const ROOTS: &[&str] = &[
    ".opencode/",
    "addons/",
    "crates/",
    "docs/",
    "evals/",
    "fixtures/",
    "integration/",
    "prompts/",
    "python/",
    "scripts/",
    "wit/",
];

/// The `PascalCase` language keywords that survive the shape rule for a symbol.
///
/// The shape rule already rejects every bare lowercase keyword (a lowercase name
/// needs an `_`), so what is left is the handful of capitalised ones a sentence
/// uses as a word. The reference's list is 200 entries of another tree's
/// dependencies; a stoplist copied from a project's `Cargo.toml` is a list of
/// words this corpus does not contain.
const KEYWORDS: &[&str] = &["False", "None", "Self", "True"];

/// One relation a document asserts.
///
/// The variants are declared strongest first; see the module documentation for
/// why that order is also the order a neighbour lists its reaches in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Relation {
    /// The coverage matrix records a decision as governing an area.
    GovernedBy,
    /// A record's frontmatter names the decision it replaces.
    Supersedes,
    /// A record's frontmatter names the decision that replaces it.
    SupersededBy,
    /// A section's prose names another document.
    Links,
    /// A section's code span names a symbol.
    ClaimsAbout,
    /// A document's prose names a crate.
    SharesSubject,
}

impl Relation {
    /// The stable machine-readable name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GovernedBy => "governed-by",
            Self::Supersedes => "supersedes",
            Self::SupersededBy => "superseded-by",
            Self::Links => "links",
            Self::ClaimsAbout => "claims-about",
            Self::SharesSubject => "shares-subject",
        }
    }

    /// Parses a relation name, or `None` when it names no relation here.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "governed-by" => Some(Self::GovernedBy),
            "supersedes" => Some(Self::Supersedes),
            "superseded-by" => Some(Self::SupersededBy),
            "links" => Some(Self::Links),
            "claims-about" => Some(Self::ClaimsAbout),
            "shares-subject" => Some(Self::SharesSubject),
            _ => None,
        }
    }
}

impl fmt::Display for Relation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Which way an edge was walked from the node the question named.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Direction {
    /// The origin asserts the relation.
    Out,
    /// The origin is the relation's target.
    In,
}

impl Direction {
    /// The stable machine-readable name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Out => "out",
            Self::In => "in",
        }
    }
}

impl fmt::Display for Direction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One relation a document asserted, at the section that asserted it.
///
/// The edge carries no line: [`Citation`] is read from the section the anchor
/// names, at query time, so the position stays the document's.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edge {
    /// The asserting node.
    pub from: String,
    /// The relation.
    pub relation: Relation,
    /// The related node.
    pub to: String,
    /// The anchor of the citing section, `""` for the preamble.
    pub section: String,
    /// The document that asserted the relation.
    pub document: String,
    /// What the relation is about, when the node id does not say it: the area a
    /// coverage row governs. Empty otherwise.
    pub detail: String,
    /// The content hash of [`Self::document`] when the edge was built.
    pub document_hash: String,
    /// The content hash of [`Self::to`] when it was a corpus document then.
    pub target_hash: Option<String>,
}

impl Edge {
    /// An edge a document asserts about `to`, at `section`.
    fn of(
        document: &CorpusDocument,
        relation: Relation,
        to: &str,
        section: &str,
        target: Option<&str>,
        detail: &str,
    ) -> Self {
        Self {
            from: document.id.clone(),
            relation,
            to: to.to_owned(),
            section: section.to_owned(),
            document: document.id.clone(),
            detail: detail.to_owned(),
            document_hash: document.content_hash.clone(),
            target_hash: target.map(str::to_owned),
        }
    }
}

/// A reference to a record id that names no document.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BrokenLink {
    /// The document that made the reference.
    pub document: String,
    /// The anchor of the citing section.
    pub section: String,
    /// The record id that resolved to nothing.
    pub target: String,
}

impl fmt::Display for BrokenLink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "`{}` names `{}` in its `{}` section, which is no record",
            self.document,
            self.target,
            if self.section.is_empty() {
                "preamble"
            } else {
                self.section.as_str()
            }
        )
    }
}

/// How far an edge's recorded hashes agree with the corpus it is asked about.
///
/// The three states are `replen-graph`'s `freshness` rule: a recorded hash and a
/// current hash that disagree are stale, a side that names none is unknown, and
/// only two agreeing hashes are fresh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Every document the edge was computed against still holds those bytes.
    Fresh,
    /// A document the edge was computed against has other bytes, or is gone.
    Stale {
        /// The content hash the edge recorded.
        recorded: String,
        /// The hash the corpus holds now, `None` when it holds no such document.
        current: Option<String>,
    },
    /// A side named no hash, so the guard cannot prove agreement.
    Unknown,
}

impl Freshness {
    /// Compares what the edge recorded against what the corpus holds.
    ///
    /// `recorded` is the hash the build read and `current` the hash the corpus
    /// the question names holds, both for one document end. The four
    /// combinations are the whole rule, and none of them is "assume fresh".
    #[must_use]
    pub fn of(recorded: Option<&str>, current: Option<&str>) -> Self {
        match (recorded, current) {
            (Some(recorded), Some(current)) if recorded == current => Self::Fresh,
            (Some(recorded), Some(current)) => Self::Stale {
                recorded: recorded.to_owned(),
                current: Some(current.to_owned()),
            },
            (Some(recorded), None) => Self::Stale {
                recorded: recorded.to_owned(),
                current: None,
            },
            (None, _) => Self::Unknown,
        }
    }

    /// The worse of two answers, for an edge with more than one document end.
    ///
    /// Stale outranks unknown, which outranks fresh: an edge is fresh only when
    /// every end it was computed against agrees. The ordering is `replen-graph`'s
    /// decision table - one disagreement is enough, and none of the combinations is
    /// "assume fresh" - but the consequence is not the same. `replen-graph` refuses to
    /// answer from a graph it cannot prove fresh; this annotates the edge and
    /// returns it, because staleness here is per edge and the rest of the answer is
    /// still what the corpus says.
    #[must_use]
    pub fn worst(self, other: Self) -> Self {
        if self.is_stale() {
            return self;
        }
        if other.is_stale() {
            return other;
        }
        if self.is_unknown() {
            return self;
        }
        other
    }

    /// Whether a document the edge was computed against has changed or gone.
    #[must_use]
    pub const fn is_stale(&self) -> bool {
        matches!(self, Self::Stale { .. })
    }

    /// Whether the edge named no hash for a document end.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }

    /// The stable machine-readable name.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale { .. } => "stale",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for Freshness {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fresh => formatter.write_str("fresh"),
            Self::Stale { recorded, current } => match current {
                Some(current) => write!(
                    formatter,
                    "stale: recorded `{recorded}`, the corpus holds `{current}`"
                ),
                None => write!(
                    formatter,
                    "stale: recorded `{recorded}`, and the corpus holds no such document"
                ),
            },
            Self::Unknown => formatter.write_str("unknown: the edge recorded no hash"),
        }
    }
}

/// Where in a document a relation was asserted.
///
/// The line is the section's, read from the corpus the question named, never the
/// edge's: an edge that stored it would be a second position for an anchor
/// another document owns.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Citation {
    /// The document that asserted the relation.
    pub document: String,
    /// The anchor of the citing section, `""` for the preamble.
    pub anchor: String,
    /// The 1-based line the citing section's heading is on.
    pub line: u32,
}

impl fmt::Display for Citation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.anchor.is_empty() {
            write!(formatter, "{}:{}", self.document, self.line)
        } else {
            write!(formatter, "{}#{}:{}", self.document, self.anchor, self.line)
        }
    }
}

/// One way a neighbour is reached, and from which side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Reach {
    /// The relation.
    pub relation: Relation,
    /// Whether the origin asserted it.
    pub direction: Direction,
}

impl fmt::Display for Reach {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ({})", self.relation, self.direction)
    }
}

/// One node related to the node a question named.
///
/// A node reached more than once is one neighbour with every [`Reach`], strongest
/// first: two relations to one document are two facts about one neighbour, and
/// reporting it twice would let one document crowd a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Neighbour {
    /// The neighbouring node.
    pub node: String,
    /// Hops from the origin, at least one.
    pub depth: u8,
    /// Every relation that reaches it, strongest first.
    pub reaches: Vec<Reach>,
    /// Where the strongest relation was asserted.
    pub cited: Option<Citation>,
    /// The worst freshness over the edges that reach it.
    pub freshness: Freshness,
}

impl Neighbour {
    /// The strongest relation that reaches this neighbour.
    #[must_use]
    pub fn relation(&self) -> Option<Relation> {
        self.reaches.first().map(|reach| reach.relation)
    }

    /// The direction of the strongest relation.
    #[must_use]
    pub fn direction(&self) -> Option<Direction> {
        self.reaches.first().map(|reach| reach.direction)
    }
}

/// What [`MAX_NEIGHBOURS`] hid from one answer.
///
/// The reference's truncation envelope, kept to its two facts: the cap that was
/// applied and the size of the answer before it. The hidden nodes are not listed -
/// a list of what the cap exists to shorten would be the answer it shortened - so
/// a caller that needs them asks a narrower question: a shallower depth, or the
/// node the neighbours share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Truncation {
    /// The cap that was applied.
    pub cap: usize,
    /// How many neighbours the walk found before the cap.
    pub found: usize,
}

impl Truncation {
    /// Whether the cap cut anything.
    #[must_use]
    pub const fn truncated(self) -> bool {
        self.found > self.cap
    }

    /// How many neighbours the cap hid.
    #[must_use]
    pub const fn hidden(self) -> usize {
        self.found.saturating_sub(self.cap)
    }
}

impl fmt::Display for Truncation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.truncated() {
            write!(
                formatter,
                "{} of {} neighbours kept, {} hidden by the cap",
                self.cap,
                self.found,
                self.hidden()
            )
        } else {
            write!(formatter, "{} neighbours, none hidden", self.found)
        }
    }
}

/// What is related to a node, best first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    /// The node the question named, after an alias was resolved.
    pub node: String,
    /// The neighbours, by depth and then by the strongest relation.
    pub neighbours: Vec<Neighbour>,
    /// What [`MAX_NEIGHBOURS`] hid, so a cut answer is never read as the whole
    /// walk.
    pub truncation: Truncation,
}

/// Whether a subject has a governing decision on record.
///
/// The states are the reference's marker, and its reason is the one that matters:
/// "no governing decision is recorded" is an answer, and silence is not. This tree
/// splits that answer in two, because a row that named no decision and a row that
/// named a decision which resolves to no record are different facts about the
/// matrix: the first is the matrix saying nothing, the second is the matrix
/// pointing at nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Governing {
    /// A coverage row names a decision for the subject.
    Recorded,
    /// A coverage row names the subject and names no decision.
    Unrecorded,
    /// A coverage row names a decision for the subject, and that decision resolves
    /// to no record, so the row asserts no edge: [`DocumentGraph::broken`] carries
    /// the link that failed.
    Broken,
    /// No coverage row names the subject.
    None,
}

impl Governing {
    /// The stable machine-readable name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "recorded",
            Self::Unrecorded => "unrecorded",
            Self::Broken => "broken",
            Self::None => "none",
        }
    }
}

/// What the graph knows about one subject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    /// The subject, as the caller wrote it.
    pub subject: String,
    /// The node it resolved to, `None` when the graph names no such subject.
    pub node: Option<String>,
    /// Whether a decision governs it.
    pub governing: Governing,
    /// The related nodes, by the same fold [`Related`] applies.
    pub hits: Vec<Neighbour>,
    /// What [`MAX_NEIGHBOURS`] hid from [`Self::hits`].
    pub truncation: Truncation,
}

/// One row of the coverage matrix, as the graph read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageRow {
    /// The area the row names.
    pub area: String,
    /// The crate or path nodes the row's `Crates` cell names.
    pub crates: Vec<String>,
    /// The record ids the row's `Governing decision` cell names, as written.
    pub decisions: Vec<String>,
    /// The status word the row's `Status` cell carries, `""` when it carries none.
    pub status: String,
    /// Where the row is: the matrix section that holds it.
    pub cited: Option<Citation>,
    /// Whether the matrix still holds the bytes the row was read from.
    pub freshness: Freshness,
}

impl CoverageRow {
    /// Whether the row names a governing decision.
    #[must_use]
    pub const fn governed(&self) -> bool {
        !self.decisions.is_empty()
    }
}

/// The coverage matrix's rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    /// The rows, in the matrix's order.
    pub rows: Vec<CoverageRow>,
}

impl Coverage {
    /// The rows that name no governing decision.
    #[must_use]
    pub fn unrecorded(&self) -> Vec<&CoverageRow> {
        self.rows.iter().filter(|row| !row.governed()).collect()
    }
}

/// A row as it was read, before a corpus was named to answer its freshness.
#[derive(Clone, Debug)]
struct RowRecord {
    area: String,
    crates: Vec<String>,
    decisions: Vec<String>,
    status: String,
    section: String,
    document: String,
    document_hash: String,
}

impl RowRecord {
    /// The row, with its citation and freshness read from `corpus`.
    fn resolve(&self, corpus: &Corpus) -> CoverageRow {
        CoverageRow {
            area: self.area.clone(),
            crates: self.crates.clone(),
            decisions: self.decisions.clone(),
            status: self.status.clone(),
            cited: citation(corpus, &self.document, &self.section),
            freshness: Freshness::of(
                Some(&self.document_hash),
                corpus
                    .document(&self.document)
                    .map(|document| document.content_hash.as_str()),
            ),
        }
    }
}

/// Why a graph could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphDefect {
    /// A record's preamble is not the frontmatter this tree's parser reads.
    ///
    /// The preamble is the bytes before the first heading, so for a record it is
    /// the frontmatter block, and the corpus already parsed the document it came
    /// from. A failure here is the parser disagreeing with itself, which is
    /// refused by name rather than read as "this record declares no relation".
    UnreadableFrontmatter {
        /// The document's id.
        id: String,
        /// What the parser objected to.
        detail: String,
    },
}

impl GraphDefect {
    /// The code this refusal carries, from the closed set in `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnreadableFrontmatter { .. } => "schema.invalid",
        }
    }
}

impl fmt::Display for GraphDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnreadableFrontmatter { id, detail } => write!(
                formatter,
                "the record `{id}` declares a frontmatter this tree's parser cannot read \
                 ({detail})"
            ),
        }
    }
}

impl std::error::Error for GraphDefect {}

/// The relations the corpus's documents assert, and the aliases that name them.
#[derive(Clone, Debug, Default)]
pub struct DocumentGraph {
    edges: Vec<Edge>,
    out: BTreeMap<String, Vec<usize>>,
    incoming: BTreeMap<String, Vec<usize>>,
    records: BTreeMap<String, String>,
    rows: Vec<RowRecord>,
    broken: Vec<BrokenLink>,
}

impl DocumentGraph {
    /// Builds the graph from a corpus.
    ///
    /// The edges are sorted and deduplicated by `(from, relation, to, section,
    /// document, detail)`, so two builds of one corpus hold the same edges in the
    /// same order and a diff of two graphs is a diff of their documents.
    ///
    /// # Errors
    ///
    /// Returns [`GraphDefect::UnreadableFrontmatter`] when a record's preamble is
    /// not a frontmatter the vault's parser reads. The bytes already parsed as a
    /// document, so this cannot happen for a corpus [`Corpus::read`] produced; it
    /// is a refusal rather than a silent "no relations", because a record whose
    /// relations were dropped is a graph that answers less than the corpus says.
    pub fn build(corpus: &Corpus) -> Result<Self, GraphDefect> {
        let declared = record_fields(corpus)?;
        let mut records: BTreeMap<String, String> = BTreeMap::new();
        for document in corpus.documents() {
            if let Some(fields) = declared.get(document.id.as_str())
                && !fields.id.is_empty()
            {
                records.insert(fields.id.clone(), document.id.clone());
            }
        }
        let mut edges: BTreeSet<Edge> = BTreeSet::new();
        let mut broken: Vec<BrokenLink> = Vec::new();
        let mut rows: Vec<RowRecord> = Vec::new();
        for document in corpus.documents() {
            let frontmatter = declared
                .get(document.id.as_str())
                .map_or(0, |fields| fields.lines);
            if let Some(fields) = declared.get(document.id.as_str()) {
                record_edges(document, fields, &records, corpus, &mut edges, &mut broken);
            }
            for section in &document.sections {
                let text = prose(section, frontmatter);
                section_edges(
                    document,
                    &section.anchor,
                    &text,
                    &records,
                    corpus,
                    &mut edges,
                    &mut broken,
                );
            }
            if document.kind == DocKind::Coverage {
                coverage_edges(
                    document,
                    &records,
                    corpus,
                    &mut edges,
                    &mut rows,
                    &mut broken,
                );
            }
        }
        subject_edges(corpus, &declared, &mut edges);
        let edges: Vec<Edge> = edges.into_iter().collect();
        // One reference is one fact. A row's decision cell and the section's prose
        // both name the same missing record, and a row with N crates used to report
        // it N times on top of that; the two scans and the N crates are three ways
        // to see one sentence, so the report is deduplicated by what it says.
        broken.sort();
        broken.dedup();
        let (out, incoming) = adjacency(&edges);
        Ok(Self {
            edges,
            out,
            incoming,
            records,
            rows,
            broken,
        })
    }

    /// The edges, in canonical order.
    #[must_use]
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// The record ids that name no document.
    #[must_use]
    pub fn broken(&self) -> &[BrokenLink] {
        &self.broken
    }

    /// The document a node names: an alias is resolved, a path is itself.
    #[must_use]
    pub fn document_for<'a>(&'a self, node: &'a str) -> &'a str {
        self.records.get(node).map_or(node, String::as_str)
    }

    /// How far an edge's recorded hashes agree with `corpus`.
    #[must_use]
    pub fn freshness(&self, corpus: &Corpus, edge: &Edge) -> Freshness {
        let held = |node: &str| {
            corpus
                .document(node)
                .map(|document| document.content_hash.as_str())
        };
        let asserting = Freshness::of(Some(edge.document_hash.as_str()), held(&edge.document));
        if is_node(&edge.to) {
            return asserting;
        }
        asserting.worst(Freshness::of(edge.target_hash.as_deref(), held(&edge.to)))
    }

    /// What is related to `node`, to `depth` hops.
    ///
    /// `node` may be a document id, a record id, or a `symbol:`/`crate:` node. A
    /// depth of zero is read as one, and a depth past [`MAX_DEPTH`] is read as
    /// [`MAX_DEPTH`]: a caller asking what is related to a node is asking for its
    /// neighbours, and an empty answer to that question would be a silent
    /// "nothing" where the graph meant "you asked for nothing".
    ///
    /// The answer is at most [`MAX_NEIGHBOURS`] neighbours, the shallowest and
    /// strongest first, and [`Related::truncation`] says how many the cap hid, so
    /// a cut answer is reported as cut rather than returned as the whole walk.
    ///
    /// Every neighbour carries the worst [`Freshness`] over the edges that reach
    /// it, so a stale edge is reported stale rather than returned as if the
    /// corpus still held the bytes it was computed from.
    #[must_use]
    pub fn related(&self, corpus: &Corpus, node: &str, depth: u8) -> Related {
        let origin = self.document_for(node).to_owned();
        let depth = depth.clamp(1, MAX_DEPTH);
        let mut reached: BTreeMap<String, (u8, Vec<(usize, Direction)>)> = BTreeMap::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<(String, u8)> = VecDeque::new();
        visited.insert(origin.clone());
        queue.push_back((origin.clone(), 0));
        while let Some((current, hops)) = queue.pop_front() {
            if hops >= depth {
                continue;
            }
            let next = hops + 1;
            for (index, direction) in self.leaving(&current).chain(self.entering(&current)) {
                let edge = &self.edges[index];
                let neighbour = match direction {
                    Direction::Out => edge.to.clone(),
                    Direction::In => edge.from.clone(),
                };
                if neighbour == origin {
                    continue;
                }
                reached
                    .entry(neighbour.clone())
                    .or_insert_with(|| (next, Vec::new()))
                    .1
                    .push((index, direction));
                if visited.insert(neighbour.clone()) {
                    queue.push_back((neighbour, next));
                }
            }
        }
        let mut neighbours: Vec<Neighbour> = reached
            .into_iter()
            .map(|(node, (depth, found))| self.neighbour(corpus, node, depth, &found))
            .collect();
        neighbours.sort_by(|left, right| {
            left.depth
                .cmp(&right.depth)
                .then_with(|| left.reaches.first().cmp(&right.reaches.first()))
                .then_with(|| left.node.cmp(&right.node))
        });
        let found = neighbours.len();
        neighbours.truncate(MAX_NEIGHBOURS);
        Related {
            node: origin,
            neighbours,
            truncation: Truncation {
                cap: MAX_NEIGHBOURS,
                found,
            },
        }
    }

    /// What the graph knows about `subject`, and whether a decision governs it.
    ///
    /// The subject is resolved to the node the graph holds for it: a record id to
    /// the document that declares it, then the node of that exact id - a path the
    /// matrix or a document names, or any document the corpus holds, because a
    /// document's node id is its path - then the crate node, then the symbol node.
    /// The answer is [`DocumentGraph::related`] on that node, plus the
    /// marker: `Recorded` when a coverage row names a decision that resolves,
    /// `Unrecorded` when a row names the subject and names no decision, `Broken`
    /// when a row names a decision that resolves to no record, and `None` when no
    /// row names it - which is a different fact from both `Unrecorded` and
    /// `Broken`, and the difference is the whole reason the marker is carried.
    #[must_use]
    pub fn subject(&self, corpus: &Corpus, subject: &str) -> Subject {
        let Some(node) = self.subject_node(corpus, subject) else {
            return Subject {
                subject: subject.to_owned(),
                node: None,
                governing: Governing::None,
                hits: Vec::new(),
                truncation: Truncation {
                    cap: MAX_NEIGHBOURS,
                    found: 0,
                },
            };
        };
        let related = self.related(corpus, &node, 1);
        let governing = self.governing(&node);
        Subject {
            subject: subject.to_owned(),
            node: Some(node),
            governing,
            hits: related.neighbours,
            truncation: related.truncation,
        }
    }

    /// The coverage matrix's rows, with their citations and freshness.
    #[must_use]
    pub fn coverage(&self, corpus: &Corpus) -> Coverage {
        Coverage {
            rows: self.rows.iter().map(|row| row.resolve(corpus)).collect(),
        }
    }

    /// The node `subject` names, when the graph holds one.
    ///
    /// A record id is resolved to the document that declares it, by the same
    /// [`DocumentGraph::document_for`] [`DocumentGraph::related`] uses, so
    /// `subject("ADR-0006")` and `subject("<marker>/records/adr/0006-...md")` answer
    /// about one node rather than one answering and the other answering nothing.
    ///
    /// A subject the graph already holds a node for **is** that node, and it is
    /// looked for before the prefixes are tried: the matrix's `Crates` cell names
    /// a path as a path (`scripts/coord/dispatch.py`), and a document's node id is
    /// that path, so `scripts/coord/dispatch.py` is a node the graph holds and
    /// neither a crate nor a symbol. A document the corpus holds is a node whether
    /// or not an edge touches it, so the path of a page nothing links to resolves
    /// to itself rather than to nothing. A crate and a symbol are nodes only under
    /// their prefix, which is why the exact id is tried first and the two prefixed
    /// forms after it.
    fn subject_node(&self, corpus: &Corpus, subject: &str) -> Option<String> {
        let resolved = self.document_for(subject);
        if self.holds(corpus, resolved) {
            return Some(resolved.to_owned());
        }
        for prefix in [CRATE_PREFIX, SYMBOL_PREFIX] {
            let node = format!("{prefix}{subject}");
            if self.holds(corpus, &node) {
                return Some(node);
            }
        }
        None
    }

    /// Whether the graph holds a node with this exact id.
    ///
    /// A node is held when the corpus holds a document with that id, when an edge
    /// names it on either side, or when a coverage row names it as its subject: a
    /// row whose decision resolves to no record leaves its subject with no edge,
    /// and that subject is still one the matrix named. The corpus is consulted
    /// because a document no relation touches is a node all the same -
    /// [`DocumentGraph::related`] answers it with its own id and no neighbours,
    /// and a `subject` that answered `None` for it would be the disagreement with
    /// [`DocumentGraph::related`] that this resolution exists to prevent.
    fn holds(&self, corpus: &Corpus, node: &str) -> bool {
        corpus.document(node).is_some()
            || self.out.contains_key(node)
            || self.incoming.contains_key(node)
            || self
                .rows
                .iter()
                .any(|row| row.crates.iter().any(|named| named == node))
    }

    /// Whether a coverage row governs `node`, and which fact says so.
    ///
    /// The question is the matrix's, not the node's shape: a row names a crate or
    /// a path, so a symbol answers [`Governing::None`] because no row names it and
    /// not because it is a symbol. A row that names a decision which resolves to no
    /// record answers [`Governing::Broken`] rather than
    /// [`Governing::Unrecorded`]: a decision **was** named, and it is the matrix's
    /// link that failed.
    fn governing(&self, node: &str) -> Governing {
        let rows: Vec<&RowRecord> = self.rows_naming(node).collect();
        if rows.is_empty() {
            return Governing::None;
        }
        if rows.iter().any(|row| {
            row.decisions
                .iter()
                .any(|decision| self.records.contains_key(decision))
        }) {
            Governing::Recorded
        } else if rows.iter().any(|row| !row.decisions.is_empty()) {
            Governing::Broken
        } else {
            Governing::Unrecorded
        }
    }

    /// The coverage rows whose `Crates` cell names `node`.
    fn rows_naming<'a>(&'a self, node: &'a str) -> impl Iterator<Item = &'a RowRecord> + 'a {
        self.rows
            .iter()
            .filter(move |row| row.crates.iter().any(|crate_node| crate_node == node))
    }

    /// The edges that leave `node`, by index and direction.
    fn leaving(&self, node: &str) -> impl Iterator<Item = (usize, Direction)> + '_ {
        self.out
            .get(node)
            .into_iter()
            .flatten()
            .map(|index| (*index, Direction::Out))
    }

    /// The edges that enter `node`, by index and direction.
    fn entering(&self, node: &str) -> impl Iterator<Item = (usize, Direction)> + '_ {
        self.incoming
            .get(node)
            .into_iter()
            .flatten()
            .map(|index| (*index, Direction::In))
    }

    /// Folds the edges that reach one node into a [`Neighbour`].
    fn neighbour(
        &self,
        corpus: &Corpus,
        node: String,
        depth: u8,
        found: &[(usize, Direction)],
    ) -> Neighbour {
        let mut reaches: Vec<Reach> = found
            .iter()
            .map(|(index, direction)| Reach {
                relation: self.edges[*index].relation,
                direction: *direction,
            })
            .collect();
        reaches.sort_unstable();
        reaches.dedup();
        let strongest = found
            .iter()
            .min_by_key(|(index, direction)| (self.edges[*index].relation, *direction));
        let cited = strongest.and_then(|(index, _)| {
            let edge = &self.edges[*index];
            citation(corpus, &edge.document, &edge.section)
        });
        let freshness = found.iter().fold(Freshness::Fresh, |state, (index, _)| {
            state.worst(self.freshness(corpus, &self.edges[*index]))
        });
        Neighbour {
            node,
            depth,
            reaches,
            cited,
            freshness,
        }
    }
}

/// Whether `id` names a node that is not a document.
fn is_node(id: &str) -> bool {
    id.starts_with(SYMBOL_PREFIX) || id.starts_with(CRATE_PREFIX)
}

/// Where a relation was asserted, read from the section that owns the anchor.
fn citation(corpus: &Corpus, document: &str, anchor: &str) -> Option<Citation> {
    let section = corpus.document(document)?.section(anchor)?;
    Some(Citation {
        document: document.to_owned(),
        anchor: section.anchor.clone(),
        line: section.line,
    })
}

/// The edges that leave each node, and the ones that enter it.
fn adjacency(edges: &[Edge]) -> (BTreeMap<String, Vec<usize>>, BTreeMap<String, Vec<usize>>) {
    let mut out: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut incoming: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, edge) in edges.iter().enumerate() {
        out.entry(edge.from.clone()).or_default().push(index);
        incoming.entry(edge.to.clone()).or_default().push(index);
    }
    (out, incoming)
}

/// The record fields a document's frontmatter declares.
#[derive(Clone, Debug, Default)]
struct RecordFields {
    id: String,
    supersedes: Vec<String>,
    superseded_by: Vec<String>,
    /// How many lines of the preamble the frontmatter block occupies, so the
    /// prose scan can start after it.
    lines: usize,
}

/// Every document's record fields, by document id.
fn record_fields(corpus: &Corpus) -> Result<BTreeMap<&str, RecordFields>, GraphDefect> {
    let mut found: BTreeMap<&str, RecordFields> = BTreeMap::new();
    for document in corpus.documents() {
        found.insert(document.id.as_str(), fields_of(document)?);
    }
    Ok(found)
}

/// The record fields of one document, read from its preamble.
///
/// The corpus's document type carries sections, not bytes, and the frontmatter is
/// the bytes before the first heading - which is the preamble section. So the
/// graph re-parses that one slice with the vault's parser rather than reading the
/// file again: the frontmatter is a note's, and the note parser is where a
/// frontmatter is read.
fn fields_of(document: &CorpusDocument) -> Result<RecordFields, GraphDefect> {
    let Some(preamble) = document.section("") else {
        return Ok(RecordFields::default());
    };
    if !preamble.text.starts_with("---") {
        return Ok(RecordFields::default());
    }
    let parsed =
        Document::parse(&preamble.text).map_err(|defect| GraphDefect::UnreadableFrontmatter {
            id: document.id.clone(),
            detail: defect.to_string(),
        })?;
    let Some(frontmatter) = parsed.frontmatter() else {
        return Ok(RecordFields::default());
    };
    let text = |values: Vec<&str>| -> Vec<String> {
        values
            .into_iter()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .collect()
    };
    Ok(RecordFields {
        id: frontmatter
            .scalar("id")
            .unwrap_or_default()
            .trim()
            .to_owned(),
        supersedes: text(frontmatter.list("supersedes")),
        superseded_by: text(frontmatter.list("superseded_by")),
        lines: frontmatter.line_count(),
    })
}

/// A section's prose: its text without the frontmatter block.
///
/// The frontmatter is not prose. Its lines are the record's fields, read once by
/// [`fields_of`], so a `supersedes: [ADR-0002]` is one edge and not a second one
/// from a scan of the preamble that saw the same id again. What is left of the
/// preamble - a page's introduction before its first heading - is prose and is
/// scanned.
fn prose(section: &Section, frontmatter: usize) -> Cow<'_, str> {
    if !section.anchor.is_empty() || frontmatter == 0 {
        return Cow::Borrowed(section.text.as_str());
    }
    let rest: Vec<&str> = section.text.lines().skip(frontmatter).collect();
    Cow::Owned(rest.join("\n"))
}

/// The edges a record's frontmatter asserts.
fn record_edges(
    document: &CorpusDocument,
    fields: &RecordFields,
    records: &BTreeMap<String, String>,
    corpus: &Corpus,
    edges: &mut BTreeSet<Edge>,
    broken: &mut Vec<BrokenLink>,
) {
    for (relation, targets) in [
        (Relation::Supersedes, &fields.supersedes),
        (Relation::SupersededBy, &fields.superseded_by),
    ] {
        for target in targets {
            let Some(path) = records.get(target) else {
                broken.push(BrokenLink {
                    document: document.id.clone(),
                    section: String::new(),
                    target: target.clone(),
                });
                continue;
            };
            if *path == document.id {
                continue;
            }
            let hash = corpus.document(path).map(|held| held.content_hash.as_str());
            edges.insert(Edge::of(document, relation, path, "", hash, ""));
        }
    }
}

/// The edges one section asserts: the documents it names and the symbols it
/// claims something about.
fn section_edges(
    document: &CorpusDocument,
    anchor: &str,
    text: &str,
    records: &BTreeMap<String, String>,
    corpus: &Corpus,
    edges: &mut BTreeSet<Edge>,
    broken: &mut Vec<BrokenLink>,
) {
    for target in link_targets(text) {
        if target == document.id {
            continue;
        }
        let hash = corpus
            .document(&target)
            .map(|held| held.content_hash.as_str());
        edges.insert(Edge::of(
            document,
            Relation::Links,
            &target,
            anchor,
            hash,
            "",
        ));
    }
    for target in record_refs(text) {
        let Some(path) = records.get(&target) else {
            broken.push(BrokenLink {
                document: document.id.clone(),
                section: anchor.to_owned(),
                target,
            });
            continue;
        };
        if *path == document.id {
            continue;
        }
        let hash = corpus.document(path).map(|held| held.content_hash.as_str());
        edges.insert(Edge::of(document, Relation::Links, path, anchor, hash, ""));
    }
    for symbol in symbols(text) {
        let node = format!("{SYMBOL_PREFIX}{symbol}");
        edges.insert(Edge::of(
            document,
            Relation::ClaimsAbout,
            &node,
            anchor,
            None,
            "",
        ));
    }
}

/// The `shares-subject` edges: every document that names a crate links to it.
///
/// The star rather than the reference's chain: the token's own node is what the
/// coverage matrix governs, so a document and the decision that governs what it
/// is about are one hop apart, and the node answers "which documents are about
/// this crate" without walking a chain whose interior is unreachable from either
/// end.
fn subject_edges(
    corpus: &Corpus,
    declared: &BTreeMap<&str, RecordFields>,
    edges: &mut BTreeSet<Edge>,
) {
    for document in corpus.documents() {
        let frontmatter = declared
            .get(document.id.as_str())
            .map_or(0, |fields| fields.lines);
        for (anchor, subject) in subjects_of(document, frontmatter) {
            let node = format!("{CRATE_PREFIX}{subject}");
            edges.insert(Edge::of(
                document,
                Relation::SharesSubject,
                &node,
                &anchor,
                None,
                "",
            ));
        }
    }
}

/// The crates one document names, with the anchor of the first section naming
/// each.
fn subjects_of(document: &CorpusDocument, frontmatter: usize) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for section in &document.sections {
        let text = prose(section, frontmatter);
        for token in tokens(&text) {
            if !is_crate_name(token) {
                continue;
            }
            let name = token.to_owned();
            if found.iter().any(|(_, seen)| *seen == name) {
                continue;
            }
            found.push((section.anchor.clone(), name));
        }
    }
    found
}

/// The coverage matrix's rows and the `governed-by` edges they assert.
fn coverage_edges(
    document: &CorpusDocument,
    records: &BTreeMap<String, String>,
    corpus: &Corpus,
    edges: &mut BTreeSet<Edge>,
    rows: &mut Vec<RowRecord>,
    broken: &mut Vec<BrokenLink>,
) {
    for section in &document.sections {
        for cells in table_rows(&section.text) {
            let crates: Vec<String> = cell_tokens(&cells.crates)
                .into_iter()
                .map(|cell| subject_node(&cell))
                .collect();
            let decisions = record_refs(&cells.decisions);
            // The decisions are resolved once per row, not once per crate it names:
            // a row with three crates that names one missing record has one broken
            // link, and the same sentence pushed three times is a report that
            // overstates the corpus by the width of the row.
            let mut resolved: Vec<&str> = Vec::new();
            for decision in &decisions {
                match records.get(decision) {
                    Some(path) => resolved.push(path.as_str()),
                    None => broken.push(BrokenLink {
                        document: document.id.clone(),
                        section: section.anchor.clone(),
                        target: decision.clone(),
                    }),
                }
            }
            for crate_node in &crates {
                for path in &resolved {
                    edges.insert(Edge {
                        from: crate_node.clone(),
                        relation: Relation::GovernedBy,
                        to: (*path).to_owned(),
                        section: section.anchor.clone(),
                        document: document.id.clone(),
                        detail: cells.area.clone(),
                        document_hash: document.content_hash.clone(),
                        target_hash: corpus_hash(corpus, path),
                    });
                }
            }
            rows.push(RowRecord {
                area: cells.area,
                crates,
                decisions,
                status: status_word(&cells.status),
                section: section.anchor.clone(),
                document: document.id.clone(),
                document_hash: document.content_hash.clone(),
            });
        }
    }
}

/// The content hash of `path` in `corpus`, when the corpus holds it.
fn corpus_hash(corpus: &Corpus, path: &str) -> Option<String> {
    corpus.document(path).map(|held| held.content_hash.clone())
}

/// One table row's cells, by the columns the header named.
#[derive(Clone, Debug, Default)]
struct Cells {
    area: String,
    crates: String,
    decisions: String,
    status: String,
}

/// The data rows of every table in `text`, read by column name.
///
/// A table is a header row, a separator row, and the rows after it. Only a table
/// whose header names both `Crates` and `Governing decision` is the matrix; the
/// status vocabulary table above it names neither and is skipped. `Area` and
/// `Status` are read when the header names them.
fn table_rows(text: &str) -> Vec<Cells> {
    let lines: Vec<&str> = text.lines().collect();
    let mut header: Option<Vec<String>> = None;
    let mut rows: Vec<Cells> = Vec::new();
    for (position, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with('|') {
            header = None;
            continue;
        }
        let cells = split_row(line);
        if is_separator(&cells) {
            header = position
                .checked_sub(1)
                .and_then(|before| lines.get(before))
                .map(|line| split_row(line))
                .filter(|header| {
                    column(header, "crates").is_some()
                        && column(header, "governing decision").is_some()
                });
            continue;
        }
        let Some(header) = &header else {
            continue;
        };
        rows.push(Cells {
            area: column(header, "area")
                .and_then(|index| cells.get(index).cloned())
                .unwrap_or_default(),
            crates: column(header, "crates")
                .and_then(|index| cells.get(index).cloned())
                .unwrap_or_default(),
            decisions: column(header, "governing decision")
                .and_then(|index| cells.get(index).cloned())
                .unwrap_or_default(),
            status: column(header, "status")
                .and_then(|index| cells.get(index).cloned())
                .unwrap_or_default(),
        });
    }
    rows
}

/// The index of the column `name` in `header`, compared without case.
fn column(header: &[String], name: &str) -> Option<usize> {
    header
        .iter()
        .position(|cell| cell.eq_ignore_ascii_case(name))
}

/// One table line's cells, the outer pipes removed.
fn split_row(line: &str) -> Vec<String> {
    line.trim()
        .trim_start_matches('|')
        .trim_end_matches('|')
        .split('|')
        .map(|cell| cell.trim().to_owned())
        .collect()
}

/// Whether a table line is the header's separator.
fn is_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|cell| {
            !cell.is_empty()
                && cell
                    .chars()
                    .all(|character| character == '-' || character == ':')
        })
}

/// The crate or path node a `Crates` cell token names.
///
/// A cell that carries a `/` is a path (`scripts/coord/dispatch.py`) and is its
/// own node; a bare cell is a crate (`replen-vault`) and is keyed by
/// [`CRATE_PREFIX`]. The reference's `canonical_library` makes the same
/// distinction for its `libs/` convention.
fn subject_node(cell: &str) -> String {
    let cell = cell.trim();
    if cell.contains('/') {
        cell.to_owned()
    } else {
        format!("{CRATE_PREFIX}{cell}")
    }
}

/// The tokens of a `Crates` cell: the backticked ones, or the comma-separated
/// ones when the cell carries no backticks.
fn cell_tokens(cell: &str) -> Vec<String> {
    let spans = spans(cell);
    let mut tokens: Vec<String> = if spans.is_empty() {
        cell.split(',')
            .map(str::trim)
            .filter(|token| !token.is_empty() && *token != "-")
            .map(str::to_owned)
            .collect()
    } else {
        spans.into_iter().map(str::to_owned).collect()
    };
    tokens.retain(|token| !token.is_empty() && token != "-");
    tokens
}

/// The status word a `Status` cell carries: its first code span, or its first
/// word.
fn status_word(cell: &str) -> String {
    spans(cell)
        .first()
        .map(|word| (*word).to_owned())
        .or_else(|| cell.split_whitespace().next().map(str::to_owned))
        .unwrap_or_default()
}

/// The document paths a section's prose names.
fn link_targets(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for token in tokens(text) {
        if let Some(path) = looks_like_path(token)
            && !found.contains(&path)
        {
            found.push(path);
        }
    }
    found
}

/// The record ids a section's prose names.
fn record_refs(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for token in tokens(text) {
        if let Some(id) = record_ref(token)
            && !found.contains(&id)
        {
            found.push(id);
        }
    }
    found
}

/// The symbols a section's code spans name, in order, deduplicated.
fn symbols(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for token in spans(text) {
        if is_symbol(token) && !found.iter().any(|seen| seen == token) {
            found.push(token.to_owned());
        }
    }
    found
}

/// Every candidate token of a section: its code spans, then its words.
///
/// The spans come first because a span is what the author marked as a name; the
/// words are what a sentence writes a path as.
fn tokens(text: &str) -> Vec<&str> {
    let mut found: Vec<&str> = spans(text);
    for word in text.split_whitespace() {
        let word = trim_punctuation(word);
        if !word.is_empty() && !found.contains(&word) {
            found.push(word);
        }
    }
    found
}

/// The single-backtick spans of a text, trimmed, in order.
fn spans(text: &str) -> Vec<&str> {
    let mut found: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let token = after[..end].trim();
        if !token.is_empty() && token.len() <= 80 {
            found.push(token);
        }
        rest = &after[end + 1..];
    }
    found
}

/// A word without the punctuation a sentence puts around it.
fn trim_punctuation(word: &str) -> &str {
    word.trim_matches(|character: char| {
        matches!(
            character,
            ')' | '('
                | ','
                | ';'
                | ':'
                | '.'
                | '"'
                | '\''
                | '`'
                | '*'
                | '['
                | ']'
                | '<'
                | '>'
                | '!'
                | '?'
        )
    })
}

/// The document path a token names, when it names one.
///
/// A `#anchor` suffix and a `:line` suffix are dropped: both are the *target's*
/// address, and this graph does not store a position it does not own. The number
/// is why this function answers a path rather than a pair - a `path:42` in a
/// sentence is where the author looked, and an edge that carried it would be a
/// line number competing with the one the target's own section reports.
fn looks_like_path(token: &str) -> Option<String> {
    let token = trim_punctuation(token);
    if token.is_empty() || token.len() > 160 || token.contains(char::is_whitespace) {
        return None;
    }
    let token = token.split('#').next().unwrap_or(token);
    let path = match token.rsplit_once(':') {
        Some((head, digits))
            if !digits.is_empty()
                && digits.len() <= 6
                && digits.chars().all(|character| character.is_ascii_digit()) =>
        {
            head
        }
        _ => token,
    };
    if path.len() < 4
        || path.starts_with('/')
        || path.contains("..")
        || path.contains('*')
        || path.contains('`')
    {
        return None;
    }
    let markdown = std::path::Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"));
    let rooted = path.starts_with(&format!("{WORKSPACE_MARKER}/"))
        || ROOTS.iter().any(|root| path.starts_with(root));
    if !rooted && !markdown {
        return None;
    }
    let path = path.strip_prefix("./").unwrap_or(path);
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return None;
    }
    Some(path.to_owned())
}

/// The record id a token names, when it names one.
///
/// Four digits exactly, which is what this tree's records declare: `ADR-0006`.
fn record_ref(token: &str) -> Option<String> {
    let token = trim_punctuation(token);
    let digits = token.strip_prefix("ADR-")?;
    if digits.len() == 4 && digits.chars().all(|character| character.is_ascii_digit()) {
        Some(token.to_owned())
    } else {
        None
    }
}

/// Whether a token is a crate name this tree declares: `replen-` and lowercase
/// segments.
fn is_crate_name(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("replen-") else {
        return false;
    };
    !rest.is_empty()
        && rest.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        })
}

/// Whether a code span names a symbol.
///
/// Three shapes, and the cost of each is stated in the module documentation: a
/// qualified name (`CorpusIndex::load`), a `snake_case` name (`absorb_graph`), or a
/// `PascalCase` name (`CorpusIndex`) that is not an acronym and not one of the four
/// capitalised keywords.
fn is_symbol(token: &str) -> bool {
    if token.len() < 3 || token.len() > 64 {
        return false;
    }
    if token.contains(char::is_whitespace)
        || token.contains('/')
        || token.contains('.')
        || token.contains('#')
        || token.contains('`')
    {
        return false;
    }
    let parts: Vec<&str> = token.split("::").collect();
    if parts.iter().any(|part| !is_identifier(part)) {
        return false;
    }
    if parts.len() > 1 {
        return true;
    }
    if KEYWORDS.contains(&token) {
        return false;
    }
    let upper = token
        .chars()
        .any(|character| character.is_ascii_uppercase());
    let lower = token
        .chars()
        .any(|character| character.is_ascii_lowercase());
    if upper && !lower {
        // A bare ALL-CAPS token is an acronym, not a symbol name.
        return false;
    }
    token.contains('_') || upper
}

/// Whether a token is an identifier: a letter or `_`, then letters, digits or
/// `_`.
fn is_identifier(token: &str) -> bool {
    let mut characters = token.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relation_names_round_trip() {
        for relation in [
            Relation::GovernedBy,
            Relation::Supersedes,
            Relation::SupersededBy,
            Relation::Links,
            Relation::ClaimsAbout,
            Relation::SharesSubject,
        ] {
            assert_eq!(Relation::parse(relation.as_str()), Some(relation));
        }
        assert_eq!(Relation::parse("not-a-relation"), None);
    }

    #[test]
    fn the_declaration_order_is_the_rank_order() {
        let order = [
            Relation::GovernedBy,
            Relation::Supersedes,
            Relation::SupersededBy,
            Relation::Links,
            Relation::ClaimsAbout,
            Relation::SharesSubject,
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn a_path_needs_a_root_or_a_markdown_ending() {
        assert_eq!(
            looks_like_path("`crates/replen-graph/src/lib.rs`"),
            Some(String::from("crates/replen-graph/src/lib.rs"))
        );
        assert_eq!(
            looks_like_path("docs/errors.md#schema-invalid"),
            Some(String::from("docs/errors.md"))
        );
        assert_eq!(
            looks_like_path("docs/errors.md:42"),
            Some(String::from("docs/errors.md"))
        );
        assert_eq!(looks_like_path("and/or"), None);
        assert_eq!(looks_like_path("some/word"), None);
        assert_eq!(looks_like_path("/abs/path.md"), None);
        // A bare name is a path when it is a Markdown file: `README.md` is a
        // document a sentence may name without a directory.
        assert_eq!(
            looks_like_path("README.md"),
            Some(String::from("README.md"))
        );
    }

    #[test]
    fn a_symbol_is_a_name_shape_and_not_a_word() {
        assert_eq!(
            symbols("`CorpusIndex::load` and `absorb_graph` and `CorpusIndex`"),
            vec!["CorpusIndex::load", "absorb_graph", "CorpusIndex"]
        );
        assert_eq!(
            symbols("`true`, `false`, `auto`, `std::`"),
            Vec::<String>::new()
        );
        assert_eq!(symbols("`GPU`, `API`, `TODO`"), Vec::<String>::new());
        assert_eq!(
            symbols("`replen-knowledge`, `docs/errors.md`, `path#anchor`"),
            Vec::<String>::new()
        );
        assert_eq!(symbols("`Self`, `None`"), Vec::<String>::new());
        // The documented cost: a bare lowercase name that is not snake_case.
        assert_eq!(symbols("`freshness`"), Vec::<String>::new());
    }

    #[test]
    fn a_record_id_is_four_digits() {
        assert_eq!(record_ref("ADR-0006"), Some(String::from("ADR-0006")));
        assert_eq!(record_ref("(ADR-0006),"), Some(String::from("ADR-0006")));
        assert_eq!(record_ref("ADR-00061"), None);
        assert_eq!(record_ref("adr-0006"), None);
    }

    #[test]
    fn a_crate_name_is_this_trees_prefix() {
        assert!(is_crate_name("replen-graph"));
        assert!(is_crate_name("replen-sandbox-exec"));
        assert!(!is_crate_name("replen-"));
        assert!(!is_crate_name("varo_core"));
        assert!(!is_crate_name("crates/replen-graph"));
    }
}
