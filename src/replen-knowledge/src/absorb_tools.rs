//! The document corpus as capabilities, and the wire shapes as one adapter over
//! them (X7.9e).
//!
//! The reference's `src/tools.rs` is 4,639 lines and is the largest unit in the
//! repository this epic absorbs. Its trap is named in X7.9's own Work: the wire
//! formats were ported *as* the only surface. Every one of its eight tools is an
//! `#[tool]` handler that builds a `Payload` - a wire type, with a tokenizer, a
//! `structuredContent` mirror and an `isError` status - inside the same function
//! that ranks the answer. A capability that exists only there cannot be called by
//! the daemon, tested without a transport, or measured without a client.
//!
//! So the two halves are separated here, and the separation is the item:
//!
//! - [`DocumentTools`] is the capability surface. Six capabilities, each a method
//!   that takes the arguments it needs and returns a typed answer
//!   ([`crate::replen_knowledge::absorb_retrieve::Answer`], [`Related`], [`Subject`], [`Coverage`],
//!   [`DocumentAnswer`], [`Status`]). Nothing here is a `Value`, and nothing here
//!   parses a JSON argument.
//! - [`call`] is the adapter: one door, which parses the arguments a capability
//!   declares, delegates to the method, and renders the typed answer. It ranks
//!   nothing, resolves nothing and cuts nothing - the parity tests in
//!   `tests/absorb_tools.rs` compare each capability's own counts, ids,
//!   provenance, citations and truncation reports against the envelope's, which
//!   is what makes that a fact rather than a claim about how the code reads.
//!
//! The lower layers are unchanged: the corpus (X7.9a), the store (X7.9b), the
//! ranking and its budget (X7.9c) and the document graph (X7.9d) answer; this
//! module is the surface that composes them and the envelope around them.
//!
//! # The envelope: what the API keeps, and what exists only to be serialised
//!
//! A tool result's shape is `content`, `structuredContent` and `isError`, and
//! only the first two carry the answer. The split is not cosmetic, and the rule
//! is one question per field: **does a caller in-process need this fact to decide
//! something, or does it exist so a transport can carry it?**
//!
//! The API **keeps**:
//!
//! - the answer's substance - an excerpt's text, a neighbour's reaches, a
//!   section's body - because that is what was asked for;
//! - the provenance of every item: path, anchor, line and content hash. A caller
//!   that cannot check an answer against the bytes it claims is a caller reading
//!   a rumour, and the daemon has exactly the same need a client does;
//! - the budget accounting ([`Answer::budget`], [`Answer::used`],
//!   [`Answer::total`], [`Answer::dropped`], [`Answer::filtered`],
//!   [`Answer::merged`]). A cut answer must be known to be cut by whoever
//!   receives it, and "in-process" is not a reason to hide a truncation;
//! - [`Truncation`] on both neighbour-returning answers, for the same reason;
//! - [`Freshness`] per item and per edge, and [`crate::replen_knowledge::absorb_graph::Governing`]'s
//!   four values: these are the facts a decision is made on, so they are answers,
//!   not labels added at the edge;
//! - [`Staleness`] in [`Status`]: which documents the store is behind on.
//!
//! The API **does not keep**, because they exist only to be serialised:
//!
//! - `content` and `structuredContent` as two spellings of one answer. A client
//!   that cannot read structured content reads a text mirror; in-process there is
//!   one answer and a mirror of it would be a second copy to keep in agreement;
//! - `isError`. A refusal is `Err` of a [`ToolDefect`] in-process; a transport
//!   has one status field and must fold it into one;
//! - the truncation *sentence* ("raise `budget_tokens` to N to fit one more").
//!   The facts behind it are kept - `used`, `dropped` and the first excerpt's
//!   `tokens` - and the sentence is composed for a reader;
//! - the `format` argument. The reference's wire-format ids (`toon`, `gcf`,
//!   `compact-json`) are a second encoding of the same document, and this tree
//!   has one wire format; the adapter refuses the parameter by name rather than
//!   accepting one it does not honour.
//!
//! The parameter set is narrower than the reference's, and every narrowing is a
//! decision rather than an omission. `recall` does not take `scope`, `filters` or
//! `k`: a corpus declaration has kinds, not statuses or dates, so there is no
//! facet to filter on, and the ranking is one list, so there is no candidate
//! count to choose. `related` does not take `relations`: this tree has one
//! relation vocabulary, so a filter over it would name the only set there is.
//! `subject`'s parameter is `subject` where the reference's is `path_or_symbol`,
//! because the value may be a path, a record id or a symbol and the answer
//! resolves the spelling either way, carrying the caller's word beside the node.
//! Neither `related` nor `subject` takes `budget_tokens`: their bound is the
//! neighbour cap and its [`Truncation`] report, not a token budget.
//!
//! # A cut answer is serialised as the cut it was
//!
//! [`Truncation`] is rendered from the struct, never re-derived from the list it
//! bounds. `found` is the size of the walk **before** the cap, so an adapter that
//! wrote `neighbours.len()` would report a complete answer that was not one: over
//! the truncation fixture, whose walk finds 51 neighbours and returns
//! [`crate::replen_knowledge::absorb_graph::MAX_NEIGHBOURS`] of them, re-deriving answers
//! `found: 40, hidden: 0` where the walk reported `found: 51, hidden: 11` - the
//! exact lie the cap exists to prevent. The same rule holds for
//! [`Subject::truncation`], which is the fold's own report and not a second
//! count.
//!
//! # An answer that cannot be known is named
//!
//! [`DocumentTools::get`] refuses an id the corpus does not hold with
//! [`ToolDefect::NotFound`], naming the id, rather than answering an empty
//! document: "no document with that id" and "a document with nothing in it" are
//! different facts. [`crate::replen_knowledge::absorb_graph::Governing`] is the same rule one level
//! down - `recorded`, `unrecorded`, `broken` and `none` are four answers, and the
//! envelope spells all four rather than folding the two absences together.
//!
//! # The capabilities, and the ones declined
//!
//! Answered: `recall` (ranked excerpts under a budget), `related` (the graph
//! walked from a node), `subject` (one subject, its governing marker and its
//! neighbours), `coverage` (the matrix's rows), `get` (one document or section by
//! stable id) and `index_status` (what the store holds and what it is behind on).
//!
//! Declined, each with its reason rather than a TODO:
//!
//! - `context_for_task` - the name is taken. `replen-knowledge`'s `ai.knowledge`
//!   namespace already answers it over the code graph
//!   ([`crate::replen_knowledge::tools::Knowledge::context_for_task`]), and two capabilities with
//!   one name is the collision this tree refuses. The document half of it is
//!   `recall` composed with `related`, which is a caller's line, not a second
//!   implementation. The reference's version is more than that composition: it
//!   re-ranks the fused candidates by graph proximity to the task and folds a
//!   bounded synonym expansion into the answer. Both of those units are on
//!   `crate::replen_knowledge::absorb_retrieve`'s "not taken" list - fusion across signals, the
//!   graph expansion, and the synonym table the expansion reads - so declining
//!   the capability does not leave them unnamed.
//! - `decisions_for` - not a second capability. In the reference it is the
//!   subject payload with the governing marker, and the marker is a field of
//!   [`Subject::governing`], so one answer carries it and a second name would be
//!   a second spelling of one fold.
//! - `constraints_for` - declined: it is "the accepted subset of the decisions",
//!   and acceptance is a record's `status`, which this corpus does not parse.
//!   Answering the unfiltered subset under that name would claim a filter nobody
//!   applied. Named as dropped in X7.9f, with this reason.
//! - `reindex` - declined: this store is written by
//!   [`crate::replen_knowledge::absorb_index::CorpusIndex::store`], the rebuild is
//!   [`crate::replen_knowledge::absorb_index::CorpusIndex::build`] over the whole corpus, and the
//!   reference's incremental pass narrowed by `paths` is one of the units X7.9b
//!   recorded as not taken. A `reindex` here would be a second indexing rule.
//!
//! # Two properties this module keeps
//!
//! **No second position.** Nothing here stores a line: an excerpt's and a
//! citation's line are read from the corpus the question names, at query time,
//! because the anchor belongs to the document that wrote it (X7.9d).
//!
//! **No clock, no path, no network.** [`DocumentTools`] holds three values and
//! every method is a function of them, so two calls over one corpus answer the
//! same bytes - the determinism this crate's tests assert, and the reason nothing
//! here reads a revision from git.

use std::fmt;
use std::path::Path;

use serde_json::{Value, json};

use crate::replen_knowledge::absorb_corpus::{
    Corpus, CorpusDeclaration, CorpusDefect, CorpusDocument, DocKind, DocumentProvenance, Section,
};
use crate::replen_knowledge::absorb_graph::{
    Citation, Coverage, Direction, DocumentGraph, Freshness, GraphDefect, Neighbour, Related,
    Relation, Subject, Truncation,
};
use crate::replen_knowledge::absorb_index::{CorpusIndex, DocumentChange, IndexDefect, Staleness};
use crate::replen_knowledge::absorb_retrieve::{Answer, Excerpt};
use crate::replen_knowledge::context::Budget;

/// The depth `related` walks when a caller does not choose one.
///
/// The reference's default, and its reason: one hop answers "what does this
/// document name, and what names it", which is the question a caller reads a
/// document to ask. A deeper walk is a caller saying so.
pub const DEFAULT_DEPTH: u8 = 1;

/// One capability of this surface.
///
/// An enum rather than a table of names, so [`call`]'s dispatch is exhaustive: a
/// seventh capability added here without an arm there is a compile error, not a
/// name that silently answers `index_status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Ranked excerpts for a query, cut at a budget.
    Recall,
    /// The document graph walked from a node.
    Related,
    /// One subject, its governing marker and its neighbours.
    Subject,
    /// The coverage matrix's rows.
    Coverage,
    /// One document or section, by stable id.
    Get,
    /// What the store holds and what it is behind on.
    IndexStatus,
}

impl Capability {
    /// Every capability, in the order a listing renders them.
    pub const ALL: [Self; 6] = [
        Self::Recall,
        Self::Related,
        Self::Subject,
        Self::Coverage,
        Self::Get,
        Self::IndexStatus,
    ];

    /// The stable machine-readable name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recall => "recall",
            Self::Related => "related",
            Self::Subject => "subject",
            Self::Coverage => "coverage",
            Self::Get => "get",
            Self::IndexStatus => "index_status",
        }
    }

    /// The parameters [`call`] reads for this capability, and refuses every
    /// other name against.
    ///
    /// This is the adapter's own table, not a capability schema: the six are not
    /// on `replen-bridge` yet, so there is no declaration for a `tools/list` to
    /// render. When they are declared, that declaration is the one a client
    /// reads and this table is what the adapter has to agree with - which is a
    /// test to write then, not a second schema to keep now.
    ///
    /// Every reference parameter this table omits is named with its reason in
    /// the module documentation, beside the `format` argument: `recall`'s
    /// `scope`, `filters` and `k`, `related`'s `relations`, and the two
    /// `budget_tokens` the neighbour cap replaces. The table and that paragraph
    /// are one decision.
    #[must_use]
    pub const fn parameters(self) -> &'static [&'static str] {
        match self {
            Self::Recall => &["query", "budget_tokens"],
            Self::Related => &["id", "depth"],
            Self::Subject => &["subject"],
            Self::Coverage | Self::IndexStatus => &[],
            Self::Get => &["id"],
        }
    }

    /// Parses a capability name, or `None` when it names none here.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|capability| capability.as_str() == value)
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The document corpus, assembled: what a capability is asked of.
///
/// The three values are the three layers below, held together because a question
/// about the corpus needs more than one of them: `recall` ranks the corpus
/// against the store, `related` walks the graph over the corpus, and
/// `index_status` compares the store with the corpus. Holding them rather than
/// reopening them is also what makes a capability a pure function of its
/// arguments: nothing here reads a file.
#[derive(Clone, Debug)]
pub struct DocumentTools {
    corpus: Corpus,
    index: CorpusIndex,
    graph: DocumentGraph,
}

impl DocumentTools {
    /// Loads the store, reads the corpus and builds the graph.
    ///
    /// The store is loaded first, so a workspace with no store, a store built at
    /// another revision or a store reached through a link is refused before the
    /// corpus is read - the refusal is about the index, and a caller that has not
    /// built one is told so rather than answered from a corpus the index never
    /// saw.
    ///
    /// # Errors
    ///
    /// [`ToolDefect::Index`] for whatever [`CorpusIndex::load`] refuses,
    /// [`ToolDefect::Corpus`] for whatever [`Corpus::read`] refuses, and
    /// [`ToolDefect::Graph`] for whatever [`DocumentGraph::build`] refuses.
    pub fn open(
        root: &Path,
        declaration: &CorpusDeclaration,
        revision: &str,
    ) -> Result<Self, ToolDefect> {
        let index = CorpusIndex::load(root, declaration, revision)?;
        let corpus = Corpus::read(root, declaration)?;
        let graph = DocumentGraph::build(&corpus)?;
        Ok(Self::of(corpus, index, graph))
    }

    /// The same surface over three values a caller already holds.
    ///
    /// This is the seam a daemon uses when it has read the corpus for another
    /// reason, and the seam a test uses when it has a corpus and a store in
    /// memory: the capabilities are the same functions either way, because they
    /// read only what is held.
    #[must_use]
    pub const fn of(corpus: Corpus, index: CorpusIndex, graph: DocumentGraph) -> Self {
        Self {
            corpus,
            index,
            graph,
        }
    }

    /// The corpus the questions are asked of.
    #[must_use]
    pub const fn corpus(&self) -> &Corpus {
        &self.corpus
    }

    /// The store the answers are ranked against.
    #[must_use]
    pub const fn index(&self) -> &CorpusIndex {
        &self.index
    }

    /// The document graph the answers are walked in.
    #[must_use]
    pub const fn graph(&self) -> &DocumentGraph {
        &self.graph
    }

    /// Ranked excerpts for `query`, cut at `budget`.
    ///
    /// The answer is [`crate::replen_knowledge::absorb_retrieve::search`] over the corpus and the
    /// store this surface holds: the ranking, the coverage tier, the per-document
    /// section cap and the budget are X7.9c's, and this method adds nothing to
    /// them.
    #[must_use]
    pub fn recall(&self, query: &str, budget: Budget) -> Answer {
        crate::replen_knowledge::absorb_retrieve::search(&self.corpus, &self.index, query, budget)
    }

    /// The graph walked from `node`, to `depth` hops.
    ///
    /// `node` may be a document id, a record id or a `symbol:`/`crate:` node;
    /// [`DocumentGraph::related`] resolves the alias, clamps the depth and caps
    /// the answer, and its [`Truncation`] says what the cap hid.
    #[must_use]
    pub fn related(&self, node: &str, depth: u8) -> Related {
        self.graph.related(&self.corpus, node, depth)
    }

    /// What the graph knows about `subject`, including whether a decision
    /// governs it.
    ///
    /// [`Subject::subject`] is the caller's spelling and [`Subject::node`] is
    /// what it resolved to, kept apart because a caller that asked about
    /// `ADR-0006` and was answered about a path needs to know which one the
    /// neighbours are about.
    #[must_use]
    pub fn subject(&self, subject: &str) -> Subject {
        self.graph.subject(&self.corpus, subject)
    }

    /// The coverage matrix's rows, with their citations and freshness.
    #[must_use]
    pub fn coverage(&self) -> Coverage {
        self.graph.coverage(&self.corpus)
    }

    /// One document, or one of its sections, by stable id.
    ///
    /// Three id forms are accepted, in this order of specificity:
    /// `<path>#<anchor>` is one section, `<path>` is the whole document, and a
    /// record id (`ADR-0006`) is resolved to the document that declares it. The
    /// sections come back in document order, each with its provenance, so a
    /// caller reading a document reads the order the file has.
    ///
    /// # Errors
    ///
    /// [`ToolDefect::NotFound`] naming the id when the corpus holds no such
    /// document, and [`ToolDefect::UnknownSection`] naming both when the document
    /// is there and the anchor is not: a section that does not exist is not an
    /// empty section.
    pub fn get(&self, id: &str) -> Result<DocumentAnswer, ToolDefect> {
        let (path, anchor) = split_id(id);
        let document = self
            .corpus
            .document(self.graph.document_for(path))
            .ok_or_else(|| ToolDefect::NotFound {
                capability: Capability::Get.as_str(),
                id: id.to_owned(),
            })?;
        let sections = match anchor {
            None => document.sections.iter().collect(),
            Some(anchor) => {
                vec![
                    document
                        .section(anchor)
                        .ok_or_else(|| ToolDefect::UnknownSection {
                            id: document.id.clone(),
                            anchor: anchor.to_owned(),
                        })?,
                ]
            }
        };
        Ok(DocumentAnswer {
            id: document.id.clone(),
            kind: document.kind,
            content_hash: document.content_hash.clone(),
            sections: sections
                .into_iter()
                .map(|section| section_answer(document, section))
                .collect(),
        })
    }

    /// What the store holds, and what it is behind on.
    ///
    /// Two document counts, because they answer different questions:
    /// [`Status::documents`] is the store's entries, one per content hash, and
    /// [`Status::corpus_documents`] is the corpus's documents, one per id - a file
    /// reached through two roots is one entry and two documents (X7.9b).
    #[must_use]
    pub fn index_status(&self) -> Status {
        Status {
            revision: self.index.revision().to_owned(),
            documents: self.index.len(),
            corpus_documents: self.corpus.documents().len(),
            sections: self
                .index
                .documents()
                .iter()
                .map(|document| document.sections.len())
                .sum(),
            edges: self.graph.edges().len(),
            broken: self.graph.broken().len(),
            fingerprint: self.index.fingerprint(),
            staleness: self.index.staleness(&self.corpus),
        }
    }
}

/// One document or one section, as [`DocumentTools::get`] answers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentAnswer {
    /// The document's id: the path, after any record alias was resolved.
    pub id: String,
    /// The kind the root that declared the document gave it.
    pub kind: DocKind,
    /// The content hash of the bytes the sections were read from.
    pub content_hash: String,
    /// The sections, in document order.
    pub sections: Vec<SectionAnswer>,
}

/// One section of a [`DocumentAnswer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionAnswer {
    /// Where the section is: the path, its anchor, its line and the document's
    /// hash. A citation without the line is a pointer to a file; the line is the
    /// one the section owns.
    pub provenance: DocumentProvenance,
    /// The heading text, empty for a preamble.
    pub heading: String,
    /// The heading level, 0 for a preamble.
    pub level: u8,
    /// The 1-based line of the section's last body line.
    pub end_line: u32,
    /// The body, heading excluded.
    pub text: String,
}

/// What the store holds and what it is behind on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// The revision the store was built at.
    pub revision: String,
    /// The store's entries: one per content hash.
    pub documents: usize,
    /// The corpus's documents: one per id, so a file reached through two roots
    /// counts twice here and once in [`Self::documents`].
    pub corpus_documents: usize,
    /// The sections the store holds, over every entry.
    pub sections: usize,
    /// The edges the document graph holds.
    pub edges: usize,
    /// The record references that resolve to no document.
    pub broken: usize,
    /// The store's fingerprint: the hash of its canonical rendering.
    pub fingerprint: String,
    /// What the store and the corpus disagree about.
    pub staleness: Staleness,
}

/// Why a capability could not answer.
///
/// The argument variants are the adapter's, the three layer variants are the
/// layers' own refusals carried unwrapped, and every code comes from the closed
/// set in `docs/errors.md` rather than from a spelling invented here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolDefect {
    /// The adapter was asked for a capability this surface does not answer.
    UnknownCapability {
        /// The name the caller used.
        name: String,
    },
    /// A parameter the capability declares was not supplied.
    MissingArgument {
        /// The capability.
        capability: &'static str,
        /// The parameter.
        parameter: &'static str,
    },
    /// A declared parameter carried a value the capability cannot read.
    InvalidArgument {
        /// The capability.
        capability: &'static str,
        /// The parameter.
        parameter: &'static str,
        /// What was wrong with it.
        detail: String,
    },
    /// The call named a parameter the capability does not declare.
    ///
    /// Separate from [`Self::InvalidArgument`] because the name is the caller's,
    /// and an adapter that refused it as an unknown value would be hiding which
    /// of the two it was: `format` is not a bad value for a declared parameter,
    /// it is a parameter this surface does not have.
    UndeclaredParameter {
        /// The capability.
        capability: &'static str,
        /// The parameter, as the caller spelled it.
        parameter: String,
    },
    /// No document the corpus holds has this id.
    NotFound {
        /// The capability that was asked.
        capability: &'static str,
        /// The id, as the caller wrote it.
        id: String,
    },
    /// The document is there and the anchor is not one of its sections.
    UnknownSection {
        /// The document's id.
        id: String,
        /// The anchor, as the caller wrote it.
        anchor: String,
    },
    /// The store refused to be loaded.
    Index(IndexDefect),
    /// The corpus refused to be read.
    Corpus(CorpusDefect),
    /// The graph refused to be built.
    Graph(GraphDefect),
}

impl ToolDefect {
    /// The code this refusal carries, from the closed set in `docs/errors.md`.
    ///
    /// Borrowed from the layer that refused wherever a layer refused, so a
    /// surface cannot invent a code of its own for a condition that already has
    /// one.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownCapability { .. } => "tool.unknown",
            Self::MissingArgument { .. }
            | Self::InvalidArgument { .. }
            | Self::UndeclaredParameter { .. }
            | Self::UnknownSection { .. } => "tool.invalid_argument",
            Self::NotFound { .. } => "path.not_found",
            Self::Index(defect) => defect.code(),
            Self::Corpus(defect) => defect.code(),
            Self::Graph(defect) => defect.code(),
        }
    }
}

impl From<IndexDefect> for ToolDefect {
    fn from(defect: IndexDefect) -> Self {
        Self::Index(defect)
    }
}

impl From<CorpusDefect> for ToolDefect {
    fn from(defect: CorpusDefect) -> Self {
        Self::Corpus(defect)
    }
}

impl From<GraphDefect> for ToolDefect {
    fn from(defect: GraphDefect) -> Self {
        Self::Graph(defect)
    }
}

impl fmt::Display for ToolDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCapability { name } => {
                let known: Vec<&str> = Capability::ALL
                    .into_iter()
                    .map(Capability::as_str)
                    .collect();
                write!(
                    formatter,
                    "`{name}` is not a capability of this surface; it answers {}",
                    known.join(", ")
                )
            }
            Self::MissingArgument {
                capability,
                parameter,
            } => write!(
                formatter,
                "`{capability}` requires `{parameter}`, and the call named no value for it"
            ),
            Self::InvalidArgument {
                capability,
                parameter,
                detail,
            } => write!(
                formatter,
                "`{capability}` cannot read `{parameter}`: {detail}"
            ),
            Self::UndeclaredParameter {
                capability,
                parameter,
            } => write!(formatter, "`{capability}` takes no `{parameter}` parameter"),
            Self::NotFound { capability, id } => write!(
                formatter,
                "`{capability}` was asked for `{id}`, which names no document in this corpus"
            ),
            Self::UnknownSection { id, anchor } => {
                write!(formatter, "`{id}` holds no section anchored `{anchor}`")
            }
            Self::Index(defect) => defect.fmt(formatter),
            Self::Corpus(defect) => defect.fmt(formatter),
            Self::Graph(defect) => defect.fmt(formatter),
        }
    }
}

impl std::error::Error for ToolDefect {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Index(defect) => Some(defect),
            Self::Corpus(defect) => Some(defect),
            Self::Graph(defect) => Some(defect),
            Self::UnknownCapability { .. }
            | Self::MissingArgument { .. }
            | Self::InvalidArgument { .. }
            | Self::UndeclaredParameter { .. }
            | Self::NotFound { .. }
            | Self::UnknownSection { .. } => None,
        }
    }
}

// ---------------------------------------------------------------- the adapter

/// One capability, called the way a transport calls it.
///
/// This is the whole adapter: it resolves the name, refuses the parameters the
/// capability does not declare, parses the ones it does, delegates to
/// [`DocumentTools`], and renders the typed answer. It performs no ranking, no
/// resolution and no cut of its own - the parity test in `tests/absorb_tools.rs`
/// compares every field of what this returns against the field of the answer it
/// came from, which is what makes "the adapter adds nothing" a fact rather than
/// a claim about how the code reads.
///
/// An undeclared parameter is refused rather than ignored, and that is the one
/// place this adapter is stricter than the reference: `format: "yaml"` there
/// selected a second encoding of the same document, and this tree has one wire
/// format. A caller that asks for a format is told it is not a parameter here
/// rather than handed a document in a format it did not get.
///
/// # Errors
///
/// [`ToolDefect::UnknownCapability`] for a name this surface does not answer,
/// [`ToolDefect::MissingArgument`], [`ToolDefect::InvalidArgument`] and
/// [`ToolDefect::UndeclaredParameter`] for an argument that is absent, of the
/// wrong JSON type, or not one the capability declares,
/// [`ToolDefect::NotFound`] and [`ToolDefect::UnknownSection`] from
/// [`DocumentTools::get`], and the layer's own refusal otherwise.
pub fn call(tools: &DocumentTools, name: &str, arguments: &Value) -> Result<Value, ToolDefect> {
    let capability = Capability::parse(name).ok_or_else(|| ToolDefect::UnknownCapability {
        name: name.to_owned(),
    })?;
    only(capability, arguments)?;
    match capability {
        Capability::Recall => {
            let query = text(capability, arguments, "query")?;
            let budget = match integer(capability, arguments, "budget_tokens")? {
                None => crate::replen_knowledge::absorb_retrieve::DEFAULT_BUDGET,
                Some(tokens) => {
                    usize::try_from(tokens).map_err(|_| ToolDefect::InvalidArgument {
                        capability: capability.as_str(),
                        parameter: "budget_tokens",
                        detail: format!("{tokens} tokens does not fit this platform's `usize`"),
                    })?
                }
            };
            Ok(recall_wire(&tools.recall(query, Budget::new(budget))))
        }
        Capability::Related => {
            let id = text(capability, arguments, "id")?;
            let depth = match integer(capability, arguments, "depth")? {
                None => DEFAULT_DEPTH,
                Some(depth) => u8::try_from(depth).map_err(|_| ToolDefect::InvalidArgument {
                    capability: capability.as_str(),
                    parameter: "depth",
                    detail: format!(
                        "{depth} hops is not a depth; the graph walks at most {}",
                        crate::replen_knowledge::absorb_graph::MAX_DEPTH
                    ),
                })?,
            };
            Ok(related_wire(&tools.related(id, depth)))
        }
        Capability::Subject => {
            let subject = text(capability, arguments, "subject")?;
            Ok(subject_wire(&tools.subject(subject)))
        }
        Capability::Coverage => Ok(coverage_wire(&tools.coverage())),
        Capability::Get => {
            let id = text(capability, arguments, "id")?;
            Ok(get_wire(&tools.get(id)?))
        }
        Capability::IndexStatus => Ok(status_wire(&tools.index_status())),
    }
}

/// Refuses a parameter the capability does not declare, naming it.
fn only(capability: Capability, arguments: &Value) -> Result<(), ToolDefect> {
    let Value::Object(object) = arguments else {
        return Err(ToolDefect::InvalidArgument {
            capability: capability.as_str(),
            parameter: "arguments",
            detail: String::from("the arguments must be a JSON object"),
        });
    };
    let declared = capability.parameters();
    for parameter in object.keys() {
        if !declared.contains(&parameter.as_str()) {
            return Err(ToolDefect::UndeclaredParameter {
                capability: capability.as_str(),
                parameter: parameter.clone(),
            });
        }
    }
    Ok(())
}

/// A required string parameter.
fn text<'a>(
    capability: Capability,
    arguments: &'a Value,
    parameter: &'static str,
) -> Result<&'a str, ToolDefect> {
    match arguments.get(parameter) {
        None => Err(ToolDefect::MissingArgument {
            capability: capability.as_str(),
            parameter,
        }),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(value),
        Some(Value::String(_)) => Err(ToolDefect::InvalidArgument {
            capability: capability.as_str(),
            parameter,
            detail: String::from("it is empty"),
        }),
        Some(_) => Err(ToolDefect::InvalidArgument {
            capability: capability.as_str(),
            parameter,
            detail: String::from("it is not a string"),
        }),
    }
}

/// An optional non-negative integer parameter.
fn integer(
    capability: Capability,
    arguments: &Value,
    parameter: &'static str,
) -> Result<Option<u64>, ToolDefect> {
    match arguments.get(parameter) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| ToolDefect::InvalidArgument {
                capability: capability.as_str(),
                parameter,
                detail: String::from("it is not a non-negative integer"),
            }),
    }
}

/// The `path` and `anchor` halves of an id, the anchor only when one is written.
fn split_id(id: &str) -> (&str, Option<&str>) {
    match id.split_once('#') {
        Some((path, anchor)) => (path, Some(anchor)),
        None => (id, None),
    }
}

/// One section of a document, with the provenance the document gives it.
fn section_answer(document: &CorpusDocument, section: &Section) -> SectionAnswer {
    SectionAnswer {
        provenance: document.provenance(section),
        heading: section.heading.clone(),
        level: section.level,
        end_line: section.end_line,
        text: section.text.clone(),
    }
}

// ------------------------------------------------------------ the wire shapes
//
// Every function below is a rendering and nothing else: it reads fields of a
// typed answer and writes the JSON a transport carries. Nothing here decides an
// answer, cuts one, or counts what a cut removed - the counts come from the
// struct that already made the decision.

/// A recall answer, with its budget accounting and its provenance.
fn recall_wire(answer: &Answer) -> Value {
    json!({
        "query": answer.query,
        "revision": answer.revision,
        "items": answer.excerpts.iter().map(excerpt_wire).collect::<Vec<Value>>(),
        "budget": answer.budget,
        "used": answer.used,
        "total": answer.total,
        "filtered": answer.filtered,
        "merged": answer.merged,
        "truncated": answer.truncated(),
        "dropped": answer.dropped,
    })
}

/// One excerpt: its text, its rank and where it came from.
fn excerpt_wire(excerpt: &Excerpt) -> Value {
    json!({
        "id": excerpt.id,
        "kind": excerpt.kind.as_str(),
        "heading": excerpt.heading,
        "provenance": provenance_wire(&excerpt.provenance),
        "rank": excerpt.rank,
        "score": excerpt.score,
        "tokens": excerpt.tokens,
        "stale": excerpt.stale,
        "text": excerpt.text,
    })
}

/// Where in the corpus an answer came from.
fn provenance_wire(provenance: &DocumentProvenance) -> Value {
    json!({
        "id": provenance.id(),
        "path": provenance.path,
        "anchor": provenance.anchor,
        "line": provenance.line,
        "content_hash": provenance.content_hash,
    })
}

/// A related answer: the resolved node, the neighbours and the walk's own report.
fn related_wire(related: &Related) -> Value {
    json!({
        "id": related.node,
        "neighbours": related.neighbours.iter().map(neighbour_wire).collect::<Vec<Value>>(),
        "truncation": truncation_wire(related.truncation),
    })
}

/// One neighbour: the relations that reach it, where the strongest was asserted,
/// and the worst freshness over those edges.
fn neighbour_wire(neighbour: &Neighbour) -> Value {
    json!({
        "node": neighbour.node,
        "depth": neighbour.depth,
        "reaches": neighbour.reaches.iter().map(|reach| json!({
            "relation": reach.relation.as_str(),
            "direction": reach.direction.as_str(),
        })).collect::<Vec<Value>>(),
        "relation": neighbour.relation().map(Relation::as_str),
        "direction": neighbour.direction().map(Direction::as_str),
        "cited": neighbour.cited.as_ref().map(citation_wire),
        "freshness": freshness_wire(&neighbour.freshness),
    })
}

/// Where a relation was asserted: the document, the anchor and the anchor's line.
fn citation_wire(citation: &Citation) -> Value {
    json!({
        "document": citation.document,
        "anchor": citation.anchor,
        "line": citation.line,
    })
}

/// How far an answer's recorded hashes agree with the corpus.
///
/// The three states are kept apart in the wire too: `unknown` is not `fresh`, and
/// a `stale` carries both hashes so a caller can see which bytes moved.
fn freshness_wire(freshness: &Freshness) -> Value {
    match freshness {
        Freshness::Stale { recorded, current } => json!({
            "state": freshness.as_str(),
            "recorded": recorded,
            "current": current,
        }),
        Freshness::Fresh | Freshness::Unknown => json!({
            "state": freshness.as_str(),
            "recorded": Value::Null,
            "current": Value::Null,
        }),
    }
}

/// What a cap hid, read from the [`Truncation`] the walk reported.
///
/// `found` is the size of the walk **before** the cap. It is read from the struct
/// and never counted from the list it bounds: a list of `cap` items cannot say
/// whether it was the whole answer, and re-deriving `found` from it would report
/// a cut answer as complete.
fn truncation_wire(truncation: Truncation) -> Value {
    json!({
        "cap": truncation.cap,
        "found": truncation.found,
        "truncated": truncation.truncated(),
        "hidden": truncation.hidden(),
    })
}

/// A subject: the caller's spelling, the node it resolved to, the governing
/// marker and the hits.
///
/// `subject` is what was asked and `node` is what was answered about, and both
/// are carried because a caller that asked about `ADR-0006` and was answered
/// about a path has to be able to see that. `governing` has four spellings -
/// `recorded`, `unrecorded`, `broken` and `none` - and the last two are different
/// facts: no row names the subject, against a row that names a decision which
/// resolves to no record.
fn subject_wire(subject: &Subject) -> Value {
    json!({
        "subject": subject.subject,
        "node": subject.node,
        "governing": subject.governing.as_str(),
        "hits": subject.hits.iter().map(neighbour_wire).collect::<Vec<Value>>(),
        "truncation": truncation_wire(subject.truncation),
    })
}

/// The coverage matrix's rows.
fn coverage_wire(coverage: &Coverage) -> Value {
    json!({
        "rows": coverage.rows.iter().map(|row| json!({
            "area": row.area,
            "crates": row.crates,
            "decisions": row.decisions,
            "status": row.status,
            "cited": row.cited.as_ref().map(citation_wire),
            "freshness": freshness_wire(&row.freshness),
        })).collect::<Vec<Value>>(),
        "unrecorded": coverage.unrecorded().len(),
    })
}

/// One document or section, with every section's provenance.
fn get_wire(answer: &DocumentAnswer) -> Value {
    json!({
        "id": answer.id,
        "kind": answer.kind.as_str(),
        "content_hash": answer.content_hash,
        "sections": answer.sections.iter().map(|section| json!({
            "id": section.provenance.id(),
            "anchor": section.provenance.anchor,
            "heading": section.heading,
            "level": section.level,
            "line": section.provenance.line,
            "end_line": section.end_line,
            "content_hash": section.provenance.content_hash,
            "text": section.text,
        })).collect::<Vec<Value>>(),
    })
}

/// What the store holds and what it is behind on.
fn status_wire(status: &Status) -> Value {
    json!({
        "revision": status.revision,
        "documents": status.documents,
        "corpus_documents": status.corpus_documents,
        "sections": status.sections,
        "edges": status.edges,
        "broken": status.broken,
        "fingerprint": status.fingerprint,
        "staleness": {
            "stale": status.staleness.stale.iter().map(change_wire).collect::<Vec<Value>>(),
            "added": status.staleness.added.iter().map(change_wire).collect::<Vec<Value>>(),
            "unchanged": status.staleness.unchanged,
            "current": status.staleness.is_current(),
        },
    })
}

/// One document the store and the corpus disagree about.
fn change_wire(change: &DocumentChange) -> Value {
    json!({"content_hash": change.content_hash, "ids": change.ids})
}
