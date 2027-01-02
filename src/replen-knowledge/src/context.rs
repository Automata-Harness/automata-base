//! The fused answer to "what should I read before touching this".
//!
//! Two questions, one machinery. [`context_for_task`] starts from a task's
//! words; [`context_for_symbol`] starts from a symbol and its neighbourhood.
//! Both fuse the graph's ranked lists into one answer, and both are held to the
//! same four rules.
//!
//! # The ranking rule is reciprocal rank fusion, with no calibration
//!
//! Every signal produces a ranked list. A candidate at rank `r` in a list adds
//! `1 / (60 + r)` to its score, and the score is the sum over the lists that
//! found it. Nothing is normalized: a BM25 rank and a graph-hop rank are not
//! the same quantity, and pretending they can be added after scaling is the
//! mistake RRF exists to avoid. The constant is 60 so the top of a long list
//! and the top of a short one are worth nearly the same, and the sum is what
//! rewards agreement: an item found second by two lists beats an item found
//! first by one. `fuse` is a pure function and its test asserts that property
//! directly, so deleting the sum reddens a test rather than reordering an
//! answer nobody notices.
//!
//! There is no `min_score`. An RRF score is a rank-derived number with no
//! meaning outside the lists it came from, so a threshold on it would drop
//! answers for the size of the pools rather than for their quality. The cut
//! this module *does* make is a tier cut, and it is made before ranking and on
//! a name, not on a score: see the next section.
//!
//! # Names outrank signatures, and only the best tier survives
//!
//! `Graph::search_symbols` searches a symbol's human key *and* its signature,
//! so a query for `Row` finds the interface and also every function whose
//! parameter is a row. Those are different claims and the answer must not mix
//! them. Every symbol a query returns is classified by what the **name** gives:
//!
//! - `Exact` - the query's tokens are exactly the name's tokens, in order, so
//!   `Store::open` for `store open`;
//! - `Qualified` - every query token is in the name, in order, but the name has
//!   more (`Store::open` for `open`);
//! - `Scattered` - every query token is in the name, out of order, so
//!   `open_store` does not answer `store open` as well as `Store::open` does;
//! - `Signature` - the name does not carry every token, so the row matched in
//!   its signature.
//!
//! The best tier present wins and everything below it is dropped. That is the
//! ranking change K3.9b's three `xfail` queries named:
//! `scripts/gates/retrieval.sh` measures the fused answer and all three meet
//! their floors, and `golden_top5_clears_the_three_measured_floors` asserts the
//! same floors in-crate.
//!
//! # Filters run before ranking
//!
//! A filter is a statement about what may answer, not about what ranks well.
//! Core filters - project, audience, document status - are applied to each
//! signal's raw hits, and only what survives is assigned a rank. So a filter
//! that removes a first-place hit promotes the second-place one to rank one and
//! its score is `1/61`, not `1/62`. A test asserts that number, because it is
//! the only observable difference between filtering before and after.
//!
//! # Provenance is per item and per inclusion
//!
//! An item carries its kind ([`ItemKind`] - note, decision, symbol or code) and
//! the graph's evidence about it ([`Confidence`] and [`Provenance`]). It also
//! carries every signal that put it there ([`Inclusion`]), with the rank that
//! signal gave it and, for a graph walk, the node it was reached from. A
//! note's provenance is `resolved`/`vault`; a symbol's is whatever the graph
//! holds for its own definition; an excerpt inherits the symbol's. A model
//! reading the answer can therefore tell a note found by its words from a
//! symbol found by its name from a symbol the walk reached.
//!
//! # The budget is the answer's, not each source's
//!
//! Two lists each inside a budget can exceed it together, which is the fusion
//! bug a single-source test cannot see. So [`Budget`] is applied once, to the
//! fused order: items are taken as a top prefix until the next one does not
//! fit, and [`Envelope`] reports `used`, `total`, `returned` and `truncated`.
//! Nothing is added after the prefix, because a smaller item that did not rank
//! high enough has not earned the space.
//!
//! The estimate is four bytes per token, rounded up, over the text the item
//! spends - its identity, its path, its title and its excerpt. It is an
//! estimate because this crate has no tokenizer and a tokenizer would make the
//! answer depend on a model's vocabulary. It is deterministic and it counts
//! every returned item, so the envelope's `used` is the sum of what the answer
//! carries.
//!
//! # What this module reads, and what it refuses to
//!
//! Reads go through the graph's public surface. The walks are
//! [`queries::neighbourhood`], which is bounded by [`queries::Budget`] and
//! reports its truncation; `Graph::references_to` is unbounded and is named
//! debt in K3.7's header, so nothing here calls it.
//!
//! Several reads have no public accessor in `replen-graph`: a note's labels, a
//! symbol's visibility, the label registry, the nodes a label is attached to,
//! and a project's root. They are the indexed lookups at the bottom of this
//! file, each one a lookup on an identity the schema already indexes and each
//! documented where it is. They are not a second traversal and they do not
//! duplicate a query the graph exposes.
//!
//! Code excerpts are read from the workspace, not from the graph, because the
//! graph holds no source text. A project root and a file path are joined only
//! when every component is a plain name: a graph row is not a trusted path, and
//! `../` in one must not read a file outside the workspace. A file the graph
//! names and the disk no longer has produces no excerpt; a stale index is a
//! rebuild, not an answer.
//!
//! # Determinism
//!
//! Nothing here reads a clock, a random number or a row id. Scores are summed
//! in a fixed signal order, ties break on the item's kind and its logical
//! identity, and a replay test runs a golden query twice.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use crate::replen_graph::queries::{self, Budget as GraphBudget};
use crate::replen_graph::{
    Confidence, Graph, GraphError, ProjectKey, Provenance, Range, SymbolRef, Visibility,
};

/// The reciprocal rank fusion constant, `k`.
///
/// Sixty is the value the literature settled on and the value this tree
/// committed to (K3.8's brief, SPEC's retrieval layer): the difference between
/// rank one and rank two is `1/61` against `1/62`, small enough that a second
/// list agreeing is worth more than a first list alone.
pub const RANK_CONSTANT: u64 = 60;

/// The label a decision record carries as a document kind.
///
/// The vault's index writes `doc_kind/<frontmatter doc_kind>`, and the decision
/// corpus declares its records as ADRs (`corpus.json` under the marker), so this label is
/// how a note says it is a decision rather than a page about one.
pub const DECISION_LABEL: &str = "doc_kind/adr";

/// The value of the registry's `audience` facet that marks a note as public.
///
/// The facet is the registry's and only the registry's; the value is the
/// reader's, and it is the one the vault's index writer projects from a note's
/// `visibility: public` column (K3.12c). It is spelled here because a value is
/// a curator's choice of term, not a name the code can derive.
const PUBLIC_AUDIENCE_VALUE: &str = "public";

/// The label a note carries when another project may depend on it.
///
/// `labels.toml` under the marker declares the term under the registry's `audience` facet,
/// whose key `crate::replen_labels::Facet::Audience` spells, and the vault's index writer
/// projects a note's visibility onto that facet (K3.12c): a public note is
/// labelled `audience/public`.
///
/// The facet half is **derived** from [`crate::replen_labels::Facet::Audience`], not
/// copied. It was a literal until H8.67, and K3.12b's rename from `visibility`
/// to `audience` left that literal behind: a public query refused every note
/// for as long as the copy went unread. The facet has one source now, and
/// `the_public_audience_label_is_spelled_by_the_registry` reds if the registry
/// moves and this reader does not.
///
/// The facet was called `visibility` until K3.12b. A row that still carries the
/// retired spelling can only come from an index built before the rename, and
/// the graph is a derived cache: that row is a rebuild, not a second name this
/// filter should keep reading.
fn public_audience_label() -> String {
    format!(
        "{}/{}",
        crate::replen_labels::Facet::Audience.tag(),
        PUBLIC_AUDIENCE_VALUE
    )
}

/// How many hits each full-text signal may contribute before it is capped.
const POOL: usize = 20;

/// How many of the best direct symbol hits are walked from.
const EXPAND_ANCHORS: usize = 3;

/// How many neighbours one anchor may contribute.
const EXPAND_ROWS: usize = 8;

/// How many labels the registry read may return.
const LABEL_REGISTRY: usize = 512;

/// How many nodes one label may contribute. The statement repeats the number
/// as a literal because it binds a text parameter and SQLite needs the limit
/// to be one too; `context_a_full_label_page_is_reported` plants more than this
/// and asserts the cap.
const LABEL_NODES: usize = 16;

/// How many code excerpts a task answer may carry.
const CODE_EXCERPTS: usize = 6;

/// How many lines before a definition an excerpt starts.
const EXCERPT_BEFORE: u32 = 2;

/// How many lines after a definition an excerpt ends.
const EXCERPT_AFTER: u32 = 6;

// ---------------------------------------------------------------- the budget

/// The token budget of one answer.
///
/// A budget is the whole answer's, never a source's. Zero is a legal budget and
/// buys an empty answer with a truthful envelope; it is not raised, because
/// "answer nothing" is a thing a caller may ask for and a silent minimum would
/// spend a budget the caller did not give.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Budget {
    tokens: usize,
}

impl Budget {
    /// A budget of `tokens` estimated tokens.
    #[must_use]
    pub const fn new(tokens: usize) -> Self {
        Self { tokens }
    }

    /// The budget the answer was selected against.
    #[must_use]
    pub const fn tokens(&self) -> usize {
        self.tokens
    }
}

// --------------------------------------------------------------- the filters

/// Who is asking, and therefore what may answer.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Audience {
    /// A query from inside the workspace: every visibility may answer.
    #[default]
    Internal,
    /// A query whose answer may leave the workspace: only what is declared
    /// public may answer.
    Public,
}

/// The core filters, applied to candidates before any rank is assigned.
///
/// The three are the core facets the graph can decide: a symbol's project and
/// visibility are columns, and a note's audience and document status are
/// `audience/*` and `doc_status/*` labels. A note has no project - the vault
/// is workspace-scoped, so a note that describes two projects is not out of
/// scope for either - and a symbol has no document status: the status filter
/// narrows documents and never code.
///
/// An unfiled node is admitted by an internal query and refused by a public
/// one. That is the conservative direction: a note that never declared
/// `audience/public` is not something to publish.
#[derive(Clone, Default, Debug)]
pub struct Filters {
    projects: BTreeSet<ProjectKey>,
    audience: Audience,
    doc_status: BTreeSet<String>,
}

impl Filters {
    /// No narrowing: every project, internal audience, any document status.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Only answers from these projects. An empty set means every project.
    #[must_use]
    pub fn only_projects(mut self, projects: impl IntoIterator<Item = ProjectKey>) -> Self {
        self.projects = projects.into_iter().collect();
        self
    }

    /// The audience the answer is for.
    #[must_use]
    pub const fn audience(mut self, audience: Audience) -> Self {
        self.audience = audience;
        self
    }

    /// Only documents that declare this status. Adding one status replaces an
    /// earlier one only by adding to it: the set is the union of the calls.
    #[must_use]
    pub fn doc_status(mut self, status: impl Into<String>) -> Self {
        self.doc_status.insert(status.into());
        self
    }

    /// Whether this project may answer.
    fn admits_project(&self, project: &ProjectKey) -> bool {
        self.projects.is_empty() || self.projects.contains(project)
    }

    /// Whether a symbol of this visibility may answer.
    fn admits_visibility(&self, visibility: Visibility) -> bool {
        self.audience == Audience::Internal || visibility == Visibility::Public
    }

    /// Whether a note with these labels may answer.
    fn admits_note(&self, labels: &BTreeSet<String>) -> bool {
        if self.audience == Audience::Public && !labels.contains(public_audience_label().as_str()) {
            return false;
        }
        if self.doc_status.is_empty() {
            return true;
        }
        self.doc_status
            .iter()
            .any(|status| labels.contains(&format!("doc_status/{status}")))
    }
}

// ------------------------------------------------------------ the answer types

/// What an item is, which is where it came from.
///
/// The kind is the first thing a reader needs: prose answers a different
/// question from code, and a decision record answers a third one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum ItemKind {
    /// A vault note found by its words or its labels.
    Note,
    /// A decision record: a note whose document kind is `adr`.
    Decision,
    /// A symbol the graph holds.
    Symbol,
    /// Source lines around a symbol's definition.
    Code,
}

impl ItemKind {
    /// The word a log line or a caller prints.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Decision => "decision",
            Self::Symbol => "symbol",
            Self::Code => "code",
        }
    }
}

impl core::fmt::Display for ItemKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// Which ranked list a candidate came from.
///
/// The declaration order is the order a reader checks them and the order the
/// score is summed in, so it is part of the determinism, not a convenience:
/// [`Signal::Anchor`] is the identity the question named, then the name, then
/// the prose, then the walk, then the code.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Signal {
    /// The symbol the question named, found by identity.
    Anchor,
    /// A symbol the graph's full-text search matched.
    Symbol,
    /// A note the graph's full-text search matched.
    Note,
    /// A decision record the full-text search matched.
    Decision,
    /// A node a label matched.
    Label,
    /// A node a bounded graph walk reached.
    Graph,
    /// Source lines around a definition.
    Code,
}

impl Signal {
    /// The word a log line or a caller prints.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Anchor => "anchor",
            Self::Symbol => "symbol-fts",
            Self::Note => "note-bm25",
            Self::Decision => "decision",
            Self::Label => "label",
            Self::Graph => "graph",
            Self::Code => "code",
        }
    }
}

impl core::fmt::Display for Signal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// One signal's contribution to one item.
///
/// This is the item's explanation: an item with no inclusion would be an item
/// nothing put there, and [`ContextItem::explain`] renders these as the reason
/// the answer carries the item.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Inclusion {
    /// Which list the item was in.
    pub signal: Signal,
    /// Its 1-based rank in that list, after the filters.
    pub rank: usize,
    /// For a graph walk: the node it was reached from, the direction of the
    /// edge (`in` means the item references the anchor, `out` means the anchor
    /// references the item) and the depth. `None` for every other signal.
    pub anchor: Option<String>,
}

/// One ranked item of a fused answer.
#[derive(Clone, PartialEq, Debug)]
pub struct ContextItem {
    /// What the item is.
    pub kind: ItemKind,
    /// The item's canonical identity: `project:path#key` for a symbol,
    /// `note:path` for a note, `code:project:path#line` for an excerpt.
    pub id: String,
    /// The project a symbol or an excerpt belongs to. `None` for a note.
    pub project: Option<ProjectKey>,
    /// The file path the item names.
    pub path: String,
    /// What the item is called: a note's title, a symbol's human key.
    pub title: Option<String>,
    /// The lines the item names, zero-based in the graph's convention. A
    /// symbol row exposes its definition's start line, so its range is that
    /// line; an excerpt's range covers the excerpt.
    pub range: Option<Range>,
    /// How sure the graph is of the row behind the item.
    pub confidence: Confidence,
    /// Which tier produced that row.
    pub provenance: Provenance,
    /// For a code item, the source text. `None` for everything else.
    pub excerpt: Option<String>,
    /// Every signal that included it, best first (by signal, then rank).
    pub why: Vec<Inclusion>,
    /// The reciprocal rank fusion score. Not comparable across queries.
    pub score: f64,
    /// What the item costs against the answer's budget.
    pub tokens: usize,
}

impl ContextItem {
    /// Why this item is in the answer, one clause per contributing signal.
    ///
    /// This is a rendering of [`Self::why`] and not a second source of truth:
    /// every clause names a signal and the rank it gave, and a graph clause
    /// names the anchor and the direction it walked. No item is produced
    /// without at least one inclusion.
    #[must_use]
    pub fn explain(&self) -> String {
        let mut parts = Vec::new();
        for inclusion in &self.why {
            match &inclusion.anchor {
                Some(anchor) => parts.push(format!(
                    "{} #{}, walked from {anchor}",
                    inclusion.signal, inclusion.rank
                )),
                None => parts.push(format!("{} #{}", inclusion.signal, inclusion.rank)),
            }
        }
        format!(
            "{} ({}) [{:.4}]: {}",
            self.id,
            self.kind,
            self.score,
            parts.join("; ")
        )
    }
}

/// What a fusion returned, and what it cut.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Envelope {
    /// The token budget the answer was selected against.
    pub budget: usize,
    /// The tokens the returned items cost, exactly the sum of their
    /// [`ContextItem::tokens`].
    pub used: usize,
    /// How many items the fusion produced before the budget cut.
    pub total: usize,
    /// How many items are in the answer.
    pub returned: usize,
    /// Whether the budget cut the list. Distinct from [`Self::capped`].
    pub truncated: bool,
    /// Whether a signal's candidate pool was full, so the fusion may have
    /// missed an answer. This is not the budget cut: a walk one hop deep is
    /// one hop by design, and only a full row cap could have hidden a
    /// neighbour.
    pub capped: bool,
}

/// One fused answer: the items in rank order, and the envelope.
#[derive(Clone, PartialEq, Debug)]
pub struct Context {
    /// The items the budget admits, best first.
    pub items: Vec<ContextItem>,
    /// What was returned and what was cut.
    pub envelope: Envelope,
}

// ------------------------------------------------------------- the two calls

/// The fused answer to a task's words.
///
/// The signals are the note full-text search, decision records (the same notes
/// restricted to the ones that declare themselves ADRs), label matching, the
/// symbol full-text search, a bounded walk from the best symbol hits, and code
/// excerpts around the definitions those hits name.
///
/// `graph` is the handle the caller already holds for the full-text searches,
/// because those live on [`Graph`] and nowhere else. Everything else reads
/// through [`queries::reader`], which creates nothing and migrates nothing: a
/// workspace with no graph is an error, not an empty answer.
///
/// # Errors
///
/// [`GraphError`] when the workspace has no readable graph, or a statement the
/// graph owns fails.
pub fn context_for_task(
    graph: &Graph,
    workspace: impl AsRef<Path>,
    query: &str,
    filters: &Filters,
    budget: Budget,
) -> Result<Context, GraphError> {
    let workspace = workspace.as_ref();
    let reader = queries::reader(workspace)?;
    let roots = project_roots(&reader)?;
    let tokens = tokens_of(query);
    let mut candidates = Vec::new();
    let mut capped = false;

    if tokens.is_empty() {
        return Ok(assemble(candidates, budget, ContextBound::Uncapped));
    }

    // The note leg. A decision is a note whose declaration says so, so both
    // share the full-text order and a decision does not leap ahead of a note
    // that BM25 ranked above it.
    let notes = graph.search_notes(query, POOL)?;
    capped |= notes.len() == POOL;
    let mut note_seeds = Vec::new();
    for record in &notes {
        let labels = note_labels(&reader, &record.path)?;
        if !filters.admits_note(&labels) {
            continue;
        }
        note_seeds.push(note_seed(&record.path, Some(&record.title), &labels));
    }
    for (index, seed) in note_seeds.into_iter().enumerate() {
        let signal = if seed.kind == ItemKind::Decision {
            Signal::Decision
        } else {
            Signal::Note
        };
        candidates.push(Candidate {
            seed,
            signal,
            rank: index + 1,
            anchor: None,
        });
    }

    let symbols = symbol_hits(graph, &reader, query, &tokens, filters)?;
    capped |= symbols.capped;
    let symbols = symbols.seeds;
    push_ranked(&mut candidates, Signal::Symbol, symbols.clone());

    // Label matching is its own list: a term can find a note its prose does
    // not carry, and a term that finds both is agreement worth ranking on.
    let labelled = label_hits(&reader, &tokens, filters)?;
    capped |= labelled.capped;
    push_ranked(&mut candidates, Signal::Label, labelled.seeds);

    // A walk from the best direct hits, through the budgeted reader.
    let walked = walk(&reader, &symbols, filters)?;
    capped |= walked.capped;
    push_ranked_anchored(&mut candidates, Signal::Graph, walked.seeds);

    // The code around the definitions the query named, and not around the
    // ones it walked to: a neighbour's body is a second hop of noise.
    push_ranked_anchored(
        &mut candidates,
        Signal::Code,
        excerpts(workspace, &roots, &symbols),
    );

    Ok(assemble(
        candidates,
        budget,
        if capped {
            ContextBound::Capped
        } else {
            ContextBound::Uncapped
        },
    ))
}

/// The fused answer anchored on a symbol and its neighbourhood.
///
/// This is the same fusion as [`context_for_task`] with the question replaced
/// by an identity: the anchor is rank one of its own list, the neighbourhood
/// comes from the same bounded walk, and the excerpts are the anchor's and its
/// neighbours'.
///
/// One signal is missing: the notes that describe the symbol. That relation is
/// `replen-vault`'s `notes_for_symbol` (V4.3), merged but not wired into this
/// function, so this function says so instead of standing a text search in for
/// it. A text search would put an unverified note in an answer that claims to
/// be about one definition. Its resolved links become a seventh signal here
/// when the daemon wires them, ranked like the rest.
///
/// A filter that excludes the anchor returns an empty answer. The filter is the
/// caller's statement about what may answer, and an answer that contradicts it
/// to include the subject would be the filter applied to everything but the
/// thing that was asked for.
///
/// # Errors
///
/// [`GraphError`] when the workspace has no readable graph, the symbol is not
/// in it, or a statement the graph owns fails.
pub fn context_for_symbol(
    workspace: impl AsRef<Path>,
    symbol: &SymbolRef,
    filters: &Filters,
    budget: Budget,
) -> Result<Context, GraphError> {
    let workspace = workspace.as_ref();
    let reader = queries::reader(workspace)?;
    let roots = project_roots(&reader)?;
    let mut candidates = Vec::new();
    let mut capped = false;

    let Some(anchor) = definition_seed(&reader, symbol)? else {
        return Ok(assemble(candidates, budget, ContextBound::Uncapped));
    };
    if !admitted_symbol(&reader, filters, symbol)? {
        return Ok(assemble(candidates, budget, ContextBound::Uncapped));
    }
    candidates.push(Candidate {
        seed: anchor.clone(),
        signal: Signal::Anchor,
        rank: 1,
        anchor: None,
    });

    let walked = walk_from(&reader, std::slice::from_ref(&anchor), filters)?;
    capped |= walked.capped;
    push_ranked_anchored(&mut candidates, Signal::Graph, walked.seeds);

    let mut symbols = vec![anchor];
    symbols.extend(walked.found);
    push_ranked_anchored(
        &mut candidates,
        Signal::Code,
        excerpts(workspace, &roots, &symbols),
    );

    Ok(assemble(
        candidates,
        budget,
        if capped {
            ContextBound::Capped
        } else {
            ContextBound::Uncapped
        },
    ))
}

// ------------------------------------------------------------- the candidates

/// One item before fusion: its content, and which list found it where.
#[derive(Clone, Debug)]
struct Seed {
    kind: ItemKind,
    id: String,
    /// The identity behind a symbol or an excerpt, when there is one.
    symbol: Option<SymbolRef>,
    project: Option<ProjectKey>,
    path: String,
    title: Option<String>,
    range: Option<Range>,
    confidence: Confidence,
    provenance: Provenance,
    excerpt: Option<String>,
}

impl Seed {
    /// The tokens this item costs: its identity, path, title and excerpt.
    fn cost(&self) -> usize {
        let mut cost = estimate(&self.id) + estimate(&self.path);
        if let Some(title) = &self.title {
            cost += estimate(title);
        }
        if let Some(excerpt) = &self.excerpt {
            cost += estimate(excerpt);
        }
        cost
    }
}

#[derive(Clone, Debug)]
struct Candidate {
    seed: Seed,
    signal: Signal,
    rank: usize,
    anchor: Option<String>,
}

#[derive(Clone, Debug)]
struct Fused {
    seed: Seed,
    score: f64,
    why: Vec<Inclusion>,
}

/// The ranking rule: sum `1 / (60 + rank)` over every list that found an item.
///
/// Pure on purpose. The property that makes it a rule rather than a
/// concatenation is that agreement wins: an item found at rank two by two
/// lists scores `1/62 + 1/62`, which is more than an item found at rank one by
/// one list (`1/61`). Tests drive this function directly so that replacing the
/// sum with a best-rank or appending the lists reddens a test.
///
/// The inclusions are sorted before the sum, so two items with the same
/// inclusions get bit-identical scores regardless of the order the signal
/// builders ran in.
fn fuse(candidates: Vec<Candidate>) -> Vec<Fused> {
    let mut grouped: BTreeMap<String, (Seed, Vec<Inclusion>)> = BTreeMap::new();
    for candidate in candidates {
        let entry = grouped
            .entry(candidate.seed.id.clone())
            .or_insert_with(|| (candidate.seed.clone(), Vec::new()));
        entry.1.push(Inclusion {
            signal: candidate.signal,
            rank: candidate.rank,
            anchor: candidate.anchor,
        });
    }

    let mut fused: Vec<Fused> = grouped
        .into_values()
        .map(|(seed, mut why)| {
            why.sort_by(|left, right| {
                left.signal
                    .cmp(&right.signal)
                    .then_with(|| left.rank.cmp(&right.rank))
                    .then_with(|| left.anchor.cmp(&right.anchor))
            });
            why.dedup();
            let score = why.iter().map(|inclusion| weight(inclusion.rank)).sum();
            Fused { seed, score, why }
        })
        .collect();

    fused.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            // A tie on score still has a rule. The subject of a symbol query
            // comes first, then the kinds in the order a reader needs them,
            // then the logical identity.
            .then_with(|| anchored(right).cmp(&anchored(left)))
            .then_with(|| left.seed.kind.cmp(&right.seed.kind))
            .then_with(|| left.seed.id.cmp(&right.seed.id))
    });
    fused
}

/// Whether an item was the identity a symbol query named.
fn anchored(fused: &Fused) -> bool {
    fused
        .why
        .iter()
        .any(|inclusion| inclusion.signal == Signal::Anchor)
}

/// One list's contribution at `rank`.
fn weight(rank: usize) -> f64 {
    let constant = f64::from(u32::try_from(RANK_CONSTANT).unwrap_or(u32::MAX));
    1.0 / (constant + count_as_f64(rank))
}

/// A count as an `f64`, saturating rather than silently losing mantissa bits.
///
/// Every count that reaches [`weight`] is a rank inside a bounded list, so the
/// saturation cannot be reached by this crate; writing the conversion out keeps
/// a future caller from passing a value the `as` cast would round.
fn count_as_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

/// Take the ranked prefix the budget admits, and report what was cut.
#[derive(Clone, Copy)]
enum ContextBound {
    Capped,
    Uncapped,
}

fn assemble(candidates: Vec<Candidate>, budget: Budget, bound: ContextBound) -> Context {
    let capped = matches!(bound, ContextBound::Capped);
    let fused = fuse(candidates);
    let total = fused.len();
    let mut items = Vec::new();
    let mut used = 0;
    for fused in fused {
        let cost = fused.seed.cost();
        if used + cost > budget.tokens() {
            break;
        }
        used += cost;
        items.push(ContextItem {
            kind: fused.seed.kind,
            id: fused.seed.id,
            project: fused.seed.project,
            path: fused.seed.path,
            title: fused.seed.title,
            range: fused.seed.range,
            confidence: fused.seed.confidence,
            provenance: fused.seed.provenance,
            excerpt: fused.seed.excerpt,
            why: fused.why,
            score: fused.score,
            tokens: cost,
        });
    }
    Context {
        envelope: Envelope {
            budget: budget.tokens(),
            used,
            total,
            returned: items.len(),
            truncated: items.len() < total,
            capped,
        },
        items,
    }
}

/// Assign ranks to one list, in the order it was built.
fn push_ranked(candidates: &mut Vec<Candidate>, signal: Signal, seeds: Vec<Seed>) {
    for (index, seed) in seeds.into_iter().enumerate() {
        candidates.push(Candidate {
            seed,
            signal,
            rank: index + 1,
            anchor: None,
        });
    }
}

/// Assign ranks to one list whose items name what they were reached from.
fn push_ranked_anchored(
    candidates: &mut Vec<Candidate>,
    signal: Signal,
    seeds: Vec<(Seed, String)>,
) {
    for (index, (seed, anchor)) in seeds.into_iter().enumerate() {
        candidates.push(Candidate {
            seed,
            signal,
            rank: index + 1,
            anchor: Some(anchor),
        });
    }
}

// -------------------------------------------------------------- the signal legs

/// The symbol leg: full-text hits, filtered, tier-cut, and seeded with the
/// definition evidence the graph holds for each.
struct SymbolLeg {
    seeds: Vec<Seed>,
    capped: bool,
}

fn symbol_hits(
    graph: &Graph,
    reader: &queries::Reader,
    query: &str,
    tokens: &[String],
    filters: &Filters,
) -> Result<SymbolLeg, GraphError> {
    let records = graph.search_symbols(query, POOL)?;
    let capped = records.len() == POOL;
    let mut kept: Vec<(crate::replen_graph::SymbolRecord, Tier)> = Vec::new();
    for record in records {
        if !filters.admits_project(record.symbol.project()) {
            continue;
        }
        if !filters.admits_visibility(symbol_visibility(reader, &record.symbol)?) {
            continue;
        }
        let tier = tier_of(tokens, &record.human_key);
        kept.push((record, tier));
    }

    // The best tier present wins; everything below it is the noise the
    // precision floors measure. Dropping a tier is a decision about names, and
    // it happens before any rank is assigned.
    if let Some(best) = kept.iter().map(|(_, tier)| *tier).max() {
        kept.retain(|(_, tier)| *tier == best);
    }

    let mut seeds = Vec::new();
    for (record, _) in &kept {
        let Some(seed) = definition_seed(reader, &record.symbol)? else {
            // `definition` answers exactly one row; an absent one means the
            // graph changed between two statements, and a symbol with invented
            // evidence is worse than a symbol left out.
            continue;
        };
        seeds.push(seed);
    }
    Ok(SymbolLeg { seeds, capped })
}

/// A walk from the best direct hits, one hop, through the budgeted reader.
struct Walk {
    seeds: Vec<(Seed, String)>,
    found: Vec<Seed>,
    capped: bool,
}

fn walk(reader: &queries::Reader, symbols: &[Seed], filters: &Filters) -> Result<Walk, GraphError> {
    let anchors: Vec<Seed> = symbols.iter().take(EXPAND_ANCHORS).cloned().collect();
    walk_from(reader, &anchors, filters)
}

fn walk_from(
    reader: &queries::Reader,
    anchors: &[Seed],
    filters: &Filters,
) -> Result<Walk, GraphError> {
    let mut seeds = Vec::new();
    let mut found = Vec::new();
    let mut capped = false;
    for anchor in anchors {
        let Some(symbol) = anchor.symbol.as_ref() else {
            continue;
        };
        // The budgeted reader: `Graph::references_to` is unbounded, and K3.7's
        // header names that as debt rather than an invitation.
        let answer = queries::neighbourhood(reader, symbol, GraphBudget::walk(1, EXPAND_ROWS))?;
        // A one-hop walk's depth frontier is by design; the row cap is what
        // could have hidden a neighbour, and `total` is what the walk found
        // before the cap.
        capped |= answer.envelope.total > answer.envelope.returned;
        for row in answer.rows {
            if !filters.admits_project(row.symbol.project()) {
                continue;
            }
            if !filters.admits_visibility(symbol_visibility(reader, &row.symbol)?) {
                continue;
            }
            let Some(seed) = definition_seed(reader, &row.symbol)? else {
                continue;
            };
            let route = format!(
                "{} ({}, depth {})",
                anchor.id,
                row.direction.tag(),
                row.depth
            );
            found.push(seed.clone());
            seeds.push((seed, route));
        }
    }
    Ok(Walk {
        seeds,
        found,
        capped,
    })
}

/// The label leg: terms from the registry, and the notes and symbols that
/// carry them.
struct LabelLeg {
    seeds: Vec<Seed>,
    capped: bool,
}

fn label_hits(
    reader: &queries::Reader,
    tokens: &[String],
    filters: &Filters,
) -> Result<LabelLeg, GraphError> {
    let names = label_registry(reader)?;
    let capped = names.len() == LABEL_REGISTRY;
    let mut matched: Vec<(usize, String)> = names
        .into_iter()
        .filter_map(|name| {
            let hits = tokens
                .iter()
                .filter(|token| label_carries(&name, token))
                .count();
            (hits > 0).then_some((hits, name))
        })
        .collect();
    // More query tokens in one label is a stronger term match; the name is the
    // tie-breaker, so the order never depends on the registry's row order.
    matched.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));

    let mut seeds = Vec::new();
    let mut capped = capped;
    for (_, name) in matched {
        let paths = label_notes(reader, &name)?;
        // The statement carries the same cap as a literal; the constant is
        // what the test plants against, and a full page is reported.
        capped |= paths.len() == LABEL_NODES;
        for path in paths {
            let labels = note_labels(reader, &path)?;
            if !filters.admits_note(&labels) {
                continue;
            }
            seeds.push(note_seed(&path, None, &labels));
        }
        let symbols = label_symbols(reader, &name)?;
        capped |= symbols.len() == LABEL_NODES;
        for symbol in symbols {
            if !filters.admits_project(symbol.project()) {
                continue;
            }
            if !filters.admits_visibility(symbol_visibility(reader, &symbol)?) {
                continue;
            }
            if let Some(seed) = definition_seed(reader, &symbol)? {
                seeds.push(seed);
            }
        }
    }
    Ok(LabelLeg { seeds, capped })
}

/// The code leg: source lines around the definitions the query named.
fn excerpts(
    workspace: &Path,
    roots: &BTreeMap<ProjectKey, String>,
    symbols: &[Seed],
) -> Vec<(Seed, String)> {
    let mut seeds = Vec::new();
    for symbol in symbols.iter().take(CODE_EXCERPTS) {
        let (Some(project), Some(range)) = (&symbol.project, symbol.range) else {
            continue;
        };
        let Some(root) = roots.get(project) else {
            continue;
        };
        let Some((text, range)) = read_excerpt(workspace, root, &symbol.path, range.start_line)
        else {
            continue;
        };
        let seed = Seed {
            kind: ItemKind::Code,
            id: format!("code:{}:{}#{}", project, symbol.path, range.start_line),
            symbol: symbol.symbol.clone(),
            project: Some(project.clone()),
            path: symbol.path.clone(),
            title: None,
            range: Some(range),
            confidence: symbol.confidence,
            provenance: symbol.provenance,
            excerpt: Some(text),
        };
        seeds.push((seed, symbol.id.clone()));
    }
    seeds
}

// ------------------------------------------------------------------ the seeds

/// A note's seed. The kind is decided by the label a decision record carries.
fn note_seed(path: &str, title: Option<&str>, labels: &BTreeSet<String>) -> Seed {
    let decision = labels.contains(DECISION_LABEL);
    Seed {
        kind: if decision {
            ItemKind::Decision
        } else {
            ItemKind::Note
        },
        id: format!("note:{path}"),
        symbol: None,
        project: None,
        path: path.to_owned(),
        title: title.map(str::to_owned),
        range: None,
        confidence: Confidence::Resolved,
        provenance: Provenance::Vault,
        excerpt: None,
    }
}

/// A symbol's seed, carrying the evidence the graph holds for its own row.
fn definition_seed(
    reader: &queries::Reader,
    symbol: &SymbolRef,
) -> Result<Option<Seed>, GraphError> {
    let answer = queries::definition(reader, symbol)?;
    let Some(row) = answer.rows.into_iter().next() else {
        return Ok(None);
    };
    Ok(Some(Seed {
        kind: ItemKind::Symbol,
        id: row.record.symbol.to_string(),
        symbol: Some(row.record.symbol.clone()),
        project: Some(row.record.symbol.project().clone()),
        path: row.record.site.file.clone(),
        title: Some(row.record.human_key.clone()),
        range: Some(Range::new(
            row.record.site.line,
            0,
            row.record.site.line,
            0,
        )?),
        confidence: row.confidence,
        provenance: row.provenance,
        excerpt: None,
    }))
}

/// Whether a symbol may answer at all, before it is ranked.
fn admitted_symbol(
    reader: &queries::Reader,
    filters: &Filters,
    symbol: &SymbolRef,
) -> Result<bool, GraphError> {
    if !filters.admits_project(symbol.project()) {
        return Ok(false);
    }
    Ok(filters.admits_visibility(symbol_visibility(reader, symbol)?))
}

// ------------------------------------------------------------ the ranking keys

/// What a symbol's **name** says about a query, strongest first.
///
/// See the module header. `Signature` is the floor: the row came back from a
/// search over exactly two columns, the human name and the signature, so a
/// name that does not carry every query token matched in the signature.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Tier {
    /// The name does not carry every query token; the signature matched.
    Signature,
    /// Every query token is in the name, out of order.
    Scattered,
    /// Every query token is in the name, in order, with more name left.
    Qualified,
    /// The query's tokens are exactly the name's tokens, in order.
    Exact,
}

/// How a query's tokens sit against a human key.
fn tier_of(query: &[String], human_key: &str) -> Tier {
    let key = tokens_of(human_key);
    if carries_in_order(query, &key) {
        if query.len() == key.len() {
            Tier::Exact
        } else {
            Tier::Qualified
        }
    } else if query
        .iter()
        .all(|token| key.iter().any(|part| part.starts_with(token.as_str())))
    {
        Tier::Scattered
    } else {
        Tier::Signature
    }
}

/// Whether `query` is a prefix-matching subsequence of `key`, in order.
fn carries_in_order(query: &[String], key: &[String]) -> bool {
    let mut next = 0;
    for token in query {
        let mut found = false;
        while next < key.len() {
            let part = &key[next];
            next += 1;
            if part.starts_with(token.as_str()) {
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    true
}

/// A query's words, lowercased and split the way the full-text tokenizer
/// splits a name: an underscore is a separator, which is why `open_store`
/// carries both `open` and `store`.
fn tokens_of(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether a label's value carries a query token as a prefix.
///
/// The value is what the label names; the key is a dimension, and matching a
/// dimension would return every note that has one.
fn label_carries(label: &str, token: &str) -> bool {
    let value = label.rsplit('/').next().unwrap_or(label);
    tokens_of(value).iter().any(|part| part.starts_with(token))
}

/// A four-bytes-per-token estimate, rounded up and never zero.
fn estimate(text: &str) -> usize {
    text.len().div_ceil(4).max(1)
}

// ---------------------------------------------------------------- the excerpts

/// The number of the last line of a `count`-line file, saturating at `u32::MAX`.
///
/// A one-line file ends at line 0, so the answer is one less than the count;
/// the caller refuses an empty file before asking. A count past `u32::MAX`
/// saturates rather than truncating, because the truncated answer would be a
/// line number inside a file that long rather than the end of it.
fn last_line_number(count: usize) -> u32 {
    u32::try_from(count.saturating_sub(1)).unwrap_or(u32::MAX)
}

/// Read the source lines around a definition, if the file is where the graph
/// says it is and the path stays inside the workspace.
///
/// The graph is derived and untrusted as a path source: a project root is
/// workspace-relative by contract, and a symbol path with `..`, an absolute
/// prefix or a Windows prefix refuses rather than climbing out of the tree.
/// A file that cannot be read produces no excerpt; the symbol itself still
/// answers, and a stale index is a rebuild.
fn read_excerpt(workspace: &Path, root: &str, path: &str, line: u32) -> Option<(String, Range)> {
    let relative = Path::new(root).join(path);
    if !relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let text = std::fs::read_to_string(workspace.join(&relative)).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() || line as usize >= lines.len() {
        return None;
    }
    let first = line.saturating_sub(EXCERPT_BEFORE);
    let last = line
        .saturating_add(EXCERPT_AFTER)
        .min(last_line_number(lines.len()));
    let excerpt = lines[first as usize..=last as usize].join("\n");
    Some((excerpt, Range::new(first, 0, last, 0).ok()?))
}

// ---------------------------------------------------------------- the raw reads
//
// Each statement is a lookup on an identity the schema indexes, because
// `replen-graph` has no public reader for labels or for a symbol's visibility.
// They are not traversals: one note, one symbol, one label at a time, and
// `node_labels_node` and `labels_name` are the indices they use.

/// A note's labels, ordered by name.
const NOTE_LABELS: &str = "
SELECT l.name FROM node_labels nl
JOIN labels l ON l.id = nl.label_id
JOIN notes n ON n.id = nl.node_id
WHERE nl.node_kind = 'note' AND n.path = ?1
ORDER BY l.name";

/// A symbol's visibility, the column the filters read.
const SYMBOL_VISIBILITY: &str = "SELECT visibility FROM symbols WHERE project_id = ?1 AND key = ?2";

/// The label registry, ordered. A registry is workspace-scoped and curated
/// (K3.11); the cap is the bound, and a full read sets `capped`.
const LABEL_NAMES: &str = "SELECT name FROM labels ORDER BY name LIMIT ?1";

/// The notes one label is attached to, ordered by path.
const LABEL_NOTES: &str = "
SELECT n.path FROM node_labels nl
JOIN labels l ON l.id = nl.label_id
JOIN notes n ON n.id = nl.node_id
WHERE nl.node_kind = 'note' AND l.name = ?1
ORDER BY n.path
LIMIT 16";

/// The symbols one label is attached to, ordered by identity.
const LABEL_SYMBOLS: &str = "
SELECT s.project_id, s.key FROM node_labels nl
JOIN labels l ON l.id = nl.label_id
JOIN symbols s ON s.id = nl.node_id
WHERE nl.node_kind = 'symbol' AND l.name = ?1
ORDER BY s.project_id, s.key
LIMIT 16";

/// Every project's root, ordered by key.
const PROJECT_ROOTS: &str = "SELECT id, root FROM projects ORDER BY id";

/// A note's labels.
fn note_labels(reader: &queries::Reader, path: &str) -> Result<BTreeSet<String>, GraphError> {
    let mut statement = reader.prepare(NOTE_LABELS)?;
    let mut rows = statement.query([path])?;
    let mut labels = BTreeSet::new();
    while let Some(row) = rows.next()? {
        labels.insert(row.get::<_, String>(0)?);
    }
    Ok(labels)
}

/// A symbol's visibility.
fn symbol_visibility(
    reader: &queries::Reader,
    symbol: &SymbolRef,
) -> Result<Visibility, GraphError> {
    let mut statement = reader.prepare(SYMBOL_VISIBILITY)?;
    let mut rows = statement.query([symbol.project().as_str(), symbol.key()])?;
    let Some(row) = rows.next()? else {
        return Err(GraphError::UnknownSymbol {
            project: symbol.project().to_string(),
            key: symbol.key().to_owned(),
        });
    };
    Visibility::parse(&row.get::<_, String>(0)?)
}

/// The label registry, ordered and capped.
fn label_registry(reader: &queries::Reader) -> Result<Vec<String>, GraphError> {
    let limit = i64::try_from(LABEL_REGISTRY).unwrap_or(i64::MAX);
    let mut statement = reader.prepare(LABEL_NAMES)?;
    let mut rows = statement.query([limit])?;
    let mut names = Vec::new();
    while let Some(row) = rows.next()? {
        names.push(row.get::<_, String>(0)?);
    }
    Ok(names)
}

/// The notes one label is attached to, ordered and capped.
fn label_notes(reader: &queries::Reader, label: &str) -> Result<Vec<String>, GraphError> {
    let mut statement = reader.prepare(LABEL_NOTES)?;
    let mut rows = statement.query([label])?;
    let mut paths = Vec::new();
    while let Some(row) = rows.next()? {
        paths.push(row.get::<_, String>(0)?);
    }
    Ok(paths)
}

/// The symbols one label is attached to, ordered and capped.
fn label_symbols(reader: &queries::Reader, label: &str) -> Result<Vec<SymbolRef>, GraphError> {
    let mut statement = reader.prepare(LABEL_SYMBOLS)?;
    let mut rows = statement.query([label])?;
    let mut symbols = Vec::new();
    while let Some(row) = rows.next()? {
        let project = ProjectKey::parse(&row.get::<_, String>(0)?)?;
        symbols.push(SymbolRef::new(&project, row.get::<_, String>(1)?)?);
    }
    Ok(symbols)
}

/// Every project's root, by key.
fn project_roots(reader: &queries::Reader) -> Result<BTreeMap<ProjectKey, String>, GraphError> {
    let mut statement = reader.prepare(PROJECT_ROOTS)?;
    let mut rows = statement.query([])?;
    let mut roots = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let project = ProjectKey::parse(&row.get::<_, String>(0)?)?;
        roots.insert(project, row.get::<_, String>(1)?);
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_extract::extract_path;
    use crate::replen_graph::{
        Edge, EdgeKind, EdgeSource, FileSpec, LabelOrigin, LabelSpec, NodeLabelSpec, NodeRef,
        NoteSpec, Snapshot, SymbolDraft, SymbolKind, local_key,
    };
    use crate::replen_testkit::TempDir;
    use std::error::Error;
    use std::fs;

    use crate::replen_core::WORKSPACE_MARKER;

    /// The shipped label registry, read from the checkout under the marker.
    fn shipped_labels() -> String {
        let path =
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-knowledge"))
                .join("..")
                .join("..")
                .join(WORKSPACE_MARKER)
                .join("labels.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => panic!("{} must be readable: {error}", path.display()),
        }
    }

    /// A count converts exactly up to `u32::MAX` and saturates there rather
    /// than rounding mantissa bits. The saturating arm is the out-of-range
    /// value the cast fix has to answer for.
    #[test]
    fn a_count_is_exact_and_saturates_past_the_u32_bound() {
        assert_eq!(count_as_f64(0).to_bits(), 0.0_f64.to_bits());
        assert_eq!(count_as_f64(3).to_bits(), 3.0_f64.to_bits());
        assert_eq!(
            count_as_f64(usize::MAX).to_bits(),
            f64::from(u32::MAX).to_bits()
        );
    }

    /// A line count converts to its last line number, and `usize::MAX`
    /// saturates there instead of truncating. The `as` cast this replaced
    /// truncated: `usize::MAX` once answered `u32::MAX - 1` (`4_294_967_294`),
    /// a line number inside a file that long rather than its end. No file holds
    /// enough lines to reach the saturating arm, and the arm is still pinned
    /// because the policy asks for the out-of-range value to be tested rather
    /// than argued.
    #[test]
    fn a_line_count_maps_to_its_last_line_and_saturates() {
        assert_eq!(last_line_number(1), 0);
        assert_eq!(last_line_number(3), 2);
        assert_eq!(last_line_number(usize::MAX), u32::MAX);
    }

    // ------------------------------------------------------------ fixtures

    /// A workspace with a graph at `index/graph.db` under the marker and sources on disk.
    struct World {
        dir: TempDir,
        graph: Graph,
        project: ProjectKey,
    }

    impl World {
        fn new(label: &str) -> Result<Self, Box<dyn Error>> {
            let dir = TempDir::new(label)?;
            let graph = Graph::open_in(dir.path())?;
            let project = ProjectKey::parse("core")?;
            fs::create_dir_all(dir.path().join("core/src"))?;
            Ok(Self {
                dir,
                graph,
                project,
            })
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn source(&self, project: &str, path: &str, text: &str) -> Result<(), Box<dyn Error>> {
            let file = self.dir.path().join(project).join(path);
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(file, text)?;
            Ok(())
        }

        fn write(&mut self, batch: &Snapshot) -> Result<(), Box<dyn Error>> {
            self.graph.write(batch)?;
            Ok(())
        }
    }

    /// A batch with this world's project declared.
    fn batch(world: &World) -> Result<Snapshot, Box<dyn Error>> {
        let mut batch = Snapshot::new();
        batch.project(crate::replen_graph::ProjectSpec::new(
            world.project.clone(),
            "Core",
            "core",
        )?);
        Ok(batch)
    }

    /// Add a file row, the way discovery writes one.
    fn file(batch: &mut Snapshot, project: &ProjectKey, path: &str) -> Result<(), Box<dyn Error>> {
        batch.file(FileSpec::new(project, path, "rust", "hash")?);
        Ok(())
    }

    /// Add a symbol row at `line` (zero-based), with an optional signature.
    fn symbol(
        batch: &mut Snapshot,
        project: &ProjectKey,
        path: &str,
        qualified: &str,
        kind: SymbolKind,
        line: u32,
        signature: Option<&str>,
    ) -> Result<SymbolRef, Box<dyn Error>> {
        let mut draft = SymbolDraft::new(
            project,
            local_key(path, qualified),
            qualified,
            kind,
            path,
            Range::new(line, 0, line + 1, 0)?,
        )?
        .with_visibility(Visibility::Public);
        if let Some(signature) = signature {
            draft = draft.signed(signature);
        }
        Ok(batch.symbol(draft)?)
    }

    /// Add one note and its labels.
    fn note(
        batch: &mut Snapshot,
        path: &str,
        title: &str,
        body: &str,
        labels: &[&str],
    ) -> Result<(), Box<dyn Error>> {
        batch.note(NoteSpec::new(path, title, body, "hash")?);
        for label in labels {
            batch.label(LabelSpec::new(*label, None)?);
            batch.node_label(NodeLabelSpec::new(
                NodeRef::Note {
                    path: path.to_owned(),
                },
                *label,
                LabelOrigin::Human,
            ));
        }
        Ok(())
    }

    fn budget(tokens: usize) -> Budget {
        Budget::new(tokens)
    }

    /// The items a signal contributed, in answer order.
    fn by_signal(answer: &Context, signal: Signal) -> Vec<&ContextItem> {
        answer
            .items
            .iter()
            .filter(|item| item.why.iter().any(|why| why.signal == signal))
            .collect()
    }

    // --------------------------------------------------------- the rule tests

    /// Agreement wins: an item found second by two lists beats one found first
    /// by one. This is the property that distinguishes fusion from appending
    /// two lists, and it is asserted on the pure ranking function so that
    /// deleting the sum reddens the test rather than reordering an answer.
    #[test]
    fn context_ranking_is_reciprocal_rank_fusion() -> Result<(), Box<dyn Error>> {
        let seed = |id: &str| Seed {
            kind: ItemKind::Note,
            id: id.to_owned(),
            symbol: None,
            project: None,
            path: format!("{id}.md"),
            title: None,
            range: None,
            confidence: Confidence::Resolved,
            provenance: Provenance::Vault,
            excerpt: None,
        };
        let fused = fuse(vec![
            Candidate {
                seed: seed("lead"),
                signal: Signal::Note,
                rank: 1,
                anchor: None,
            },
            Candidate {
                seed: seed("shared"),
                signal: Signal::Note,
                rank: 2,
                anchor: None,
            },
            Candidate {
                seed: seed("shared"),
                signal: Signal::Label,
                rank: 2,
                anchor: None,
            },
        ]);
        assert_eq!(fused.len(), 2);
        assert_eq!(fused[0].seed.id, "shared", "two lists did not outrank one");
        assert_eq!(fused[0].score, 1.0 / 62.0 + 1.0 / 62.0);
        assert_eq!(fused[1].seed.id, "lead");
        assert_eq!(fused[1].score, 1.0 / 61.0);
        Ok(())
    }

    /// No score threshold, and no calibration: rank one is exactly `1/61`
    /// whatever the signal, and a low rank is still present.
    #[test]
    fn context_no_threshold_is_applied_to_an_rrf_score() -> Result<(), Box<dyn Error>> {
        let seed = |id: String| Seed {
            kind: ItemKind::Symbol,
            id,
            symbol: None,
            project: None,
            path: "src/x.rs".to_owned(),
            title: None,
            range: None,
            confidence: Confidence::Heuristic,
            provenance: Provenance::TreeSitter,
            excerpt: None,
        };
        let rank_constant = usize::try_from(RANK_CONSTANT).unwrap_or(usize::MAX);
        let candidates: Vec<Candidate> = (1..=rank_constant + 1)
            .map(|rank| Candidate {
                seed: seed(format!("core:src/x.rs#n{rank}")),
                signal: Signal::Symbol,
                rank,
                anchor: None,
            })
            .collect();
        let fused = fuse(candidates);
        assert_eq!(fused.len(), rank_constant + 1);
        assert_eq!(fused[0].score, 1.0 / 61.0);
        let last = &fused[fused.len() - 1];
        assert_eq!(
            last.seed.id,
            format!("core:src/x.rs#n{}", RANK_CONSTANT + 1)
        );
        assert!(last.score > 0.0, "a low rank was dropped by a threshold");
        assert_eq!(last.score, 1.0 / 121.0);
        Ok(())
    }

    /// A filter runs before ranking: removing the first hit promotes the
    /// second to rank one, which is visible as `1/61` and not `1/62`.
    #[test]
    fn context_filters_run_before_ranking() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-filter-before-rank")?;
        let other = ProjectKey::parse("other")?;
        let mut batch = batch(&world)?;
        batch.project(crate::replen_graph::ProjectSpec::new(
            other.clone(),
            "Other",
            "other",
        )?);
        file(&mut batch, &world.project, "src/core.rs")?;
        file(&mut batch, &other, "src/other.rs")?;
        symbol(
            &mut batch,
            &other,
            "src/other.rs",
            "widget",
            SymbolKind::Function,
            0,
            None,
        )?;
        let second = symbol(
            &mut batch,
            &world.project,
            "src/core.rs",
            "widget",
            SymbolKind::Function,
            0,
            None,
        )?;
        world.write(&batch)?;
        world.source("other", "src/other.rs", "fn widget() {}\n")?;
        world.source("core", "src/core.rs", "fn widget() {}\n")?;

        // The precondition: unfiltered, the core symbol is not rank one.
        let open = context_for_task(
            &world.graph,
            world.root(),
            "widget",
            &Filters::new(),
            budget(100_000),
        )?;
        let position = by_signal(&open, Signal::Symbol)
            .iter()
            .position(|item| item.id == second.to_string())
            .ok_or("the core symbol did not answer at all")?;
        assert_eq!(
            position, 1,
            "the fixture no longer puts the other project first"
        );

        let filtered = context_for_task(
            &world.graph,
            world.root(),
            "widget",
            &Filters::new().only_projects([world.project.clone()]),
            budget(100_000),
        )?;
        assert!(
            filtered
                .items
                .iter()
                .all(|item| item.project.as_ref() != Some(&other)),
            "a filtered query returned an out-of-scope item"
        );
        let kept = filtered
            .items
            .iter()
            .find(|item| item.id == second.to_string())
            .ok_or("the filtered symbol is missing")?;
        assert_eq!(
            kept.why,
            vec![Inclusion {
                signal: Signal::Symbol,
                rank: 1,
                anchor: None,
            }],
            "the surviving hit was not promoted to rank one"
        );
        assert_eq!(kept.score, 1.0 / 61.0);
        Ok(())
    }

    /// A name match outranks a signature match, and only the best tier
    /// survives: the change K3.9b's floors are waiting on.
    #[test]
    fn context_a_name_match_outranks_a_signature_match() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-tier-cut")?;
        let mut batch = batch(&world)?;
        file(&mut batch, &world.project, "src/thing.rs")?;
        let thing = symbol(
            &mut batch,
            &world.project,
            "src/thing.rs",
            "Thing",
            SymbolKind::Type,
            0,
            Some("struct Thing"),
        )?;
        let run = symbol(
            &mut batch,
            &world.project,
            "src/thing.rs",
            "run",
            SymbolKind::Function,
            2,
            Some("fn run(thing: Thing)"),
        )?;
        world.write(&batch)?;
        world.source(
            "core",
            "src/thing.rs",
            "struct Thing;\n\nfn run(thing: Thing) {}\n",
        )?;

        // The precondition: the raw search returns the signature match, so the
        // cut is what removes it.
        let raw = world.graph.search_symbols("thing", 20)?;
        assert!(
            raw.iter().any(|record| record.symbol == run),
            "the fixture no longer produces a signature-only match"
        );

        let answer = context_for_task(
            &world.graph,
            world.root(),
            "thing",
            &Filters::new(),
            budget(100_000),
        )?;
        let hits = by_signal(&answer, Signal::Symbol);
        assert!(
            hits.iter().any(|item| item.id == thing.to_string()),
            "the name match was dropped: {hits:?}"
        );
        assert!(
            !hits.iter().any(|item| item.id == run.to_string()),
            "a signature-only match survived the tier cut"
        );
        Ok(())
    }

    /// The budget is one budget for the whole answer: a note and a symbol each
    /// inside it can still exceed it together, and the envelope must say so.
    #[test]
    fn context_budget_is_shared_across_sources() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-shared-budget")?;
        let mut batch = batch(&world)?;
        file(&mut batch, &world.project, "src/alpha.rs")?;
        symbol(
            &mut batch,
            &world.project,
            "src/alpha.rs",
            "alpha_fn",
            SymbolKind::Function,
            0,
            Some("fn alpha_fn()"),
        )?;
        note(&mut batch, "notes/alpha.md", "Alpha", "alpha", &[])?;
        note(
            &mut batch,
            "notes/alpha-two.md",
            "Alpha two",
            "alpha alpha",
            &[],
        )?;
        world.write(&batch)?;
        world.source("core", "src/alpha.rs", "fn alpha_fn() {}\nfn other() {}\n")?;

        let full = context_for_task(
            &world.graph,
            world.root(),
            "alpha",
            &Filters::new(),
            budget(100_000),
        )?;
        let note_item = full
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Note)
            .ok_or("no note answered")?;
        let symbol_item = full
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Symbol)
            .ok_or("no symbol answered")?;
        assert!(
            full.envelope.total >= 3,
            "the answer is too thin to prove a shared budget"
        );

        let shared = Budget::new(note_item.tokens + symbol_item.tokens);
        let cut = context_for_task(&world.graph, world.root(), "alpha", &Filters::new(), shared)?;
        assert_eq!(
            cut.envelope.used,
            shared.tokens(),
            "the answer spent more or less than its budget"
        );
        assert_eq!(
            cut.envelope.used,
            cut.items.iter().map(|item| item.tokens).sum::<usize>()
        );
        assert!(cut.envelope.used <= cut.envelope.budget);
        assert_eq!(cut.envelope.returned, 2);
        assert!(cut.envelope.truncated, "the cut was not reported");
        assert!(
            cut.items.iter().any(|item| item.kind == ItemKind::Note)
                && cut.items.iter().any(|item| item.kind == ItemKind::Symbol),
            "the prefix stopped inside one source"
        );
        Ok(())
    }

    /// Every item names where it came from, and a graph hit is distinguishable
    /// from a retrieval hit in the same answer.
    #[test]
    fn context_provenance_survives_fusion() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-provenance")?;
        let mut batch = batch(&world)?;
        file(&mut batch, &world.project, "src/store.rs")?;
        let open = symbol(
            &mut batch,
            &world.project,
            "src/store.rs",
            "Store::open",
            SymbolKind::Method,
            2,
            Some("fn open()"),
        )?;
        let neighbour = symbol(
            &mut batch,
            &world.project,
            "src/store.rs",
            "Store::flush",
            SymbolKind::Method,
            6,
            Some("fn flush()"),
        )?;
        batch.edge(Edge::new(
            open.clone(),
            neighbour.clone(),
            EdgeKind::Calls,
            EdgeSource::heuristic(Provenance::TreeSitter),
        ));
        note(&mut batch, "notes/store.md", "The store", "store open", &[])?;
        world.write(&batch)?;
        world.source(
            "core",
            "src/store.rs",
            "// line\n\nimpl Store {\n    fn open() {}\n}\n\n    fn flush() {}\n",
        )?;

        let answer = context_for_task(
            &world.graph,
            world.root(),
            "store open",
            &Filters::new(),
            budget(100_000),
        )?;
        assert!(
            answer.items.iter().all(|item| !item.why.is_empty()),
            "an item with no inclusion was returned"
        );

        let note_item = answer
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Note)
            .ok_or("no note in the answer")?;
        assert_eq!(note_item.provenance, Provenance::Vault);
        assert_eq!(note_item.confidence, Confidence::Resolved);
        assert!(note_item.why.iter().any(|why| why.signal == Signal::Note));

        let symbol_item = answer
            .items
            .iter()
            .find(|item| item.id == open.to_string())
            .ok_or("the symbol is missing")?;
        assert_eq!(symbol_item.kind, ItemKind::Symbol);
        assert_eq!(symbol_item.provenance, Provenance::TreeSitter);
        assert!(
            symbol_item
                .why
                .iter()
                .any(|why| why.signal == Signal::Symbol)
        );
        assert_ne!(note_item.kind, symbol_item.kind);
        assert_ne!(
            note_item.why[0].signal, symbol_item.why[0].signal,
            "a note hit and a symbol hit look the same"
        );

        let walked = answer
            .items
            .iter()
            .find(|item| item.id == neighbour.to_string())
            .ok_or("the neighbour was not walked to")?;
        assert!(
            walked
                .why
                .iter()
                .any(|why| why.signal == Signal::Graph && why.anchor.is_some()),
            "the graph hit does not say what it was reached from"
        );

        let code = answer
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Code)
            .ok_or("no code excerpt in the answer")?;
        assert!(code.excerpt.is_some());
        assert!(code.why.iter().any(|why| why.signal == Signal::Code));
        assert_ne!(code.explain(), "");
        Ok(())
    }

    /// A label finds a note its prose does not.
    #[test]
    fn context_a_label_finds_a_note_the_text_does_not() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-label")?;
        let mut batch = batch(&world)?;
        note(
            &mut batch,
            "notes/kernel.md",
            "Kernel internals",
            "unrelated prose",
            &["category/zephyr"],
        )?;
        world.write(&batch)?;

        let answer = context_for_task(
            &world.graph,
            world.root(),
            "zephyr",
            &Filters::new(),
            budget(100_000),
        )?;
        let hit = answer
            .items
            .iter()
            .find(|item| item.id == "note:notes/kernel.md")
            .ok_or("the label did not find the note")?;
        assert_eq!(hit.why.len(), 1);
        assert_eq!(hit.why[0].signal, Signal::Label);
        assert_eq!(hit.why[0].rank, 1);
        Ok(())
    }

    /// A label page that is full is reported, and the cap is the one the
    /// statement applies. A cap nothing can reach is a comment.
    #[test]
    fn context_a_full_label_page_is_reported() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-label-page")?;
        let mut batch = batch(&world)?;
        for index in 0..(LABEL_NODES + 4) {
            note(
                &mut batch,
                &format!("notes/{index}.md"),
                "Note",
                "unrelated",
                &["category/zephyr"],
            )?;
        }
        world.write(&batch)?;

        let answer = context_for_task(
            &world.graph,
            world.root(),
            "zephyr",
            &Filters::new(),
            budget(100_000),
        )?;
        assert!(
            answer.envelope.capped,
            "a label page that filled its cap was not reported"
        );
        assert_eq!(
            by_signal(&answer, Signal::Label).len(),
            LABEL_NODES,
            "the label page returned more or fewer than its cap of {LABEL_NODES}"
        );
        Ok(())
    }

    /// Audience and document status are filters, and a public query never
    /// returns a note addressed to the workspace.
    #[test]
    fn context_a_public_query_never_returns_an_internal_note() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-visibility")?;
        let mut batch = batch(&world)?;
        note(
            &mut batch,
            "internal/secret.md",
            "Secret",
            "zephyr",
            &["audience/workspace", "doc_status/proposed"],
        )?;
        note(
            &mut batch,
            "public/guide.md",
            "Guide",
            "zephyr",
            &["audience/public", "doc_status/accepted"],
        )?;
        world.write(&batch)?;

        let public = context_for_task(
            &world.graph,
            world.root(),
            "zephyr",
            &Filters::new().audience(Audience::Public),
            budget(100_000),
        )?;
        assert!(
            public
                .items
                .iter()
                .all(|item| item.id != "note:internal/secret.md"),
            "a public query returned an internal note"
        );
        assert!(
            public
                .items
                .iter()
                .any(|item| item.id == "note:public/guide.md"),
            "the public note was filtered out too"
        );

        let accepted = context_for_task(
            &world.graph,
            world.root(),
            "zephyr",
            &Filters::new().doc_status("accepted"),
            budget(100_000),
        )?;
        assert!(
            accepted
                .items
                .iter()
                .all(|item| item.id != "note:internal/secret.md"),
            "a status filter returned a proposed note"
        );
        Ok(())
    }

    /// The public filter reads the registry's facet name, not a copy of it.
    ///
    /// `PUBLIC_AUDIENCE_LABEL` was a literal `"audience/public"` until H8.67,
    /// so K3.12b's rename of the facet from `visibility` to `audience` left
    /// this reader behind and a public query refused every note. The label is
    /// built from `Facet::Audience.tag()` now, and the three assertions below
    /// are the three ways a rename can go wrong: the facet's tag moves, the
    /// label stops being `key/value`, or the shipped registry stops declaring
    /// the term the label names.
    #[test]
    fn the_public_audience_label_is_spelled_by_the_registry() -> Result<(), Box<dyn Error>> {
        assert_eq!(crate::replen_labels::Facet::Audience.tag(), "audience");
        let label = public_audience_label();
        assert_eq!(label, "audience/public");

        let name = crate::replen_labels::Name::parse(&label)?;
        assert_eq!(
            name.key(),
            crate::replen_labels::Key::Facet(crate::replen_labels::Facet::Audience)
        );
        assert_eq!(name.value(), PUBLIC_AUDIENCE_VALUE);

        // The registry the vault's writer reads declares this term, so the
        // label the filter looks for is a name the workspace can speak.
        let shipped = crate::replen_labels::format::load(&shipped_labels())?;
        let term = shipped
            .lookup(name.key(), name.value())
            .ok_or("the shipped registry declares no public audience term")?;
        assert_eq!(shipped.live(term)?.name().to_string(), label);
        Ok(())
    }

    /// The public filter reads the facet the registry renamed to.
    ///
    /// A note the vault writes today carries `audience/public` (K3.12c), and a
    /// public query admits it. A note whose only claim is the retired
    /// `visibility/public` spelling is refused: that label comes from an index
    /// built before K3.12b, and a rebuild replaces it rather than this filter
    /// keeping a second vocabulary alive.
    #[test]
    fn context_a_public_query_reads_the_audience_facet() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-audience-facet")?;
        let mut batch = batch(&world)?;
        note(
            &mut batch,
            "public/guide.md",
            "Guide",
            "zephyr",
            &["audience/public"],
        )?;
        note(
            &mut batch,
            "public/legacy.md",
            "Legacy",
            "zephyr",
            &["visibility/public"],
        )?;
        world.write(&batch)?;

        let public = context_for_task(
            &world.graph,
            world.root(),
            "zephyr",
            &Filters::new().audience(Audience::Public),
            budget(100_000),
        )?;
        assert!(
            public
                .items
                .iter()
                .any(|item| item.id == "note:public/guide.md"),
            "a note labelled audience/public was not admitted"
        );
        assert!(
            public
                .items
                .iter()
                .all(|item| item.id != "note:public/legacy.md"),
            "the retired visibility/public label still admitted a note"
        );
        Ok(())
    }

    /// A decision record is a note whose document kind says so, and it is its
    /// own signal.
    #[test]
    fn context_a_decision_is_its_own_signal() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-decision")?;
        let mut batch = batch(&world)?;
        note(
            &mut batch,
            "notes/adr-0001.md",
            "ADR 1",
            "the kernel boundary",
            &[DECISION_LABEL],
        )?;
        world.write(&batch)?;

        let answer = context_for_task(
            &world.graph,
            world.root(),
            "kernel",
            &Filters::new(),
            budget(100_000),
        )?;
        let decision = answer
            .items
            .iter()
            .find(|item| item.id == "note:notes/adr-0001.md")
            .ok_or("the decision was not returned")?;
        assert_eq!(decision.kind, ItemKind::Decision);
        assert!(
            decision
                .why
                .iter()
                .any(|why| why.signal == Signal::Decision)
        );
        assert!(
            !decision.why.iter().any(|why| why.signal == Signal::Note),
            "a decision was also ranked as an ordinary note"
        );
        Ok(())
    }

    /// A query with no word answers nothing rather than everything.
    #[test]
    fn context_an_empty_query_answers_nothing() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-empty")?;
        let mut batch = batch(&world)?;
        note(&mut batch, "notes/a.md", "A", "alpha", &[])?;
        world.write(&batch)?;
        for query in ["", "!!!"] {
            let answer = context_for_task(
                &world.graph,
                world.root(),
                query,
                &Filters::new(),
                budget(1000),
            )?;
            assert!(answer.items.is_empty(), "`{query}` answered something");
            assert_eq!(answer.envelope.total, 0);
        }
        Ok(())
    }

    /// The symbol answer is anchored: the subject comes first, its neighbours
    /// are walked to, and the budget is the answer's.
    #[test]
    fn context_for_symbol_is_anchored_on_its_subject() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-symbol")?;
        let mut batch = batch(&world)?;
        file(&mut batch, &world.project, "src/store.rs")?;
        let open = symbol(
            &mut batch,
            &world.project,
            "src/store.rs",
            "Store::open",
            SymbolKind::Method,
            1,
            Some("fn open()"),
        )?;
        let flush = symbol(
            &mut batch,
            &world.project,
            "src/store.rs",
            "Store::flush",
            SymbolKind::Method,
            5,
            Some("fn flush()"),
        )?;
        batch.edge(Edge::new(
            open.clone(),
            flush.clone(),
            EdgeKind::Calls,
            EdgeSource::heuristic(Provenance::TreeSitter),
        ));
        world.write(&batch)?;
        world.source(
            "core",
            "src/store.rs",
            "impl Store {\n    fn open() {}\n}\n\nimpl Store {\n    fn flush() {}\n}\n",
        )?;

        let answer = context_for_symbol(world.root(), &open, &Filters::new(), budget(100_000))?;
        assert_ne!(answer.items.len(), 0);
        assert_eq!(
            answer.items[0].id,
            open.to_string(),
            "the subject of the question was not first"
        );
        assert!(
            answer.items[0]
                .why
                .iter()
                .any(|why| why.signal == Signal::Anchor)
        );
        let neighbour = answer
            .items
            .iter()
            .find(|item| item.id == flush.to_string())
            .ok_or("the neighbour was not walked to")?;
        assert!(neighbour.why.iter().any(|why| why.signal == Signal::Graph));
        assert!(
            answer.items.iter().any(|item| item.kind == ItemKind::Code),
            "no excerpt around the subject"
        );

        // The budget holds over the whole answer here too.
        let cut = context_for_symbol(world.root(), &open, &Filters::new(), Budget::new(1))?;
        assert!(cut.envelope.used <= 1);
        assert!(cut.envelope.truncated);
        Ok(())
    }

    /// A filter that excludes the anchor returns nothing, rather than an
    /// error or an answer that contradicts the filter.
    #[test]
    fn context_a_filter_that_excludes_the_anchor_returns_nothing() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("context-symbol-filter")?;
        let mut batch = batch(&world)?;
        file(&mut batch, &world.project, "src/hidden.rs")?;
        let hidden = SymbolDraft::new(
            &world.project,
            local_key("src/hidden.rs", "hidden"),
            "hidden",
            SymbolKind::Function,
            "src/hidden.rs",
            Range::new(0, 0, 1, 0)?,
        )?
        .with_visibility(Visibility::Internal);
        let hidden = batch.symbol(hidden)?;
        world.write(&batch)?;
        world.source("core", "src/hidden.rs", "fn hidden() {}\n")?;

        let public = context_for_symbol(
            world.root(),
            &hidden,
            &Filters::new().audience(Audience::Public),
            budget(100_000),
        )?;
        assert!(
            public.items.is_empty(),
            "a public query saw an internal symbol"
        );
        assert_eq!(public.envelope.total, 0);

        let internal = context_for_symbol(world.root(), &hidden, &Filters::new(), budget(100_000))?;
        assert_eq!(internal.items[0].id, hidden.to_string());
        Ok(())
    }

    // ------------------------------------------------------- the golden corpus

    /// One committed golden query, as `queries.jsonl` spells it.
    #[derive(serde::Deserialize)]
    struct GoldenQuery {
        id: String,
        query: String,
        #[serde(default)]
        expected: Vec<String>,
        min_precision: f64,
        min_recall: f64,
    }

    /// The committed query set, beside this crate.
    fn golden_queries() -> Result<Vec<GoldenQuery>, Box<dyn Error>> {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-knowledge"))
            .join("../../fixtures/golden/queries.jsonl");
        let text = fs::read_to_string(&path)?;
        let mut queries = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            queries.push(serde_json::from_str(line)?);
        }
        Ok(queries)
    }

    /// Build the committed corpus into a workspace-shaped temporary tree, so
    /// the excerpts read the same bytes the graph was built from.
    fn golden_world(label: &str) -> Result<(World, Vec<GoldenQuery>), Box<dyn Error>> {
        let corpus = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-knowledge"))
            .join("../../fixtures/golden/corpus");
        let mut world = World::new(label)?;
        let mut batch = Snapshot::new();
        let mut projects: BTreeSet<String> = BTreeSet::new();
        let mut directories: Vec<_> = fs::read_dir(&corpus)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?;
        directories.sort();
        for directory in directories {
            let Some(project_name) = directory.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let project = ProjectKey::parse(project_name)?;
            if projects.insert(project_name.to_owned()) {
                batch.project(crate::replen_graph::ProjectSpec::new(
                    project.clone(),
                    project_name,
                    project_name,
                )?);
            }
            let mut files = Vec::new();
            walk(&directory, "", &mut files)?;
            for (relative, file) in files {
                let source = fs::read_to_string(&file)?;
                let outline = extract_path(&relative, &source)?;
                let spec = FileSpec::new(
                    &project,
                    relative.clone(),
                    outline.language.name(),
                    content_hash(&source),
                )?
                .sized(source.len() as u64)?;
                outline.drafts(&project)?.append_to(&mut batch, &spec);
                world.source(project_name, &relative, &source)?;
            }
        }
        world.write(&batch)?;
        Ok((world, golden_queries()?))
    }

    fn walk(
        directory: &Path,
        prefix: &str,
        out: &mut Vec<(String, std::path::PathBuf)>,
    ) -> Result<(), Box<dyn Error>> {
        let mut entries: Vec<_> = fs::read_dir(directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort();
        for entry in entries {
            let Some(name) = entry.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            let relative = format!("{prefix}{name}");
            if entry.is_dir() {
                walk(&entry, &format!("{relative}/"), out)?;
            } else {
                out.push((relative, entry));
            }
        }
        Ok(())
    }

    fn content_hash(source: &str) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in source.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    /// Every golden query returns its expected symbol inside the top five
    /// symbol hits of the fused answer, and a query that expects nothing gets
    /// no symbol hit.
    #[test]
    fn golden_top5_returns_the_expected_symbol() -> Result<(), Box<dyn Error>> {
        let (world, queries) = golden_world("context-golden-top5")?;
        let mut checked = 0;
        for query in &queries {
            let answer = context_for_task(
                &world.graph,
                world.root(),
                &query.query,
                &Filters::new(),
                budget(100_000),
            )?;
            let hits = by_signal(&answer, Signal::Symbol);
            let ids: Vec<&str> = hits.iter().map(|item| item.id.as_str()).collect();
            if query.expected.is_empty() {
                assert!(
                    ids.is_empty(),
                    "`{}` expected nothing and returned {ids:?}",
                    query.id
                );
                continue;
            }
            for key in &query.expected {
                assert!(
                    ids.iter().take(5).any(|id| id == key),
                    "`{}` did not put `{key}` in the top five: {ids:?}",
                    query.id
                );
                checked += 1;
            }
        }
        assert_eq!(checked, 15, "the golden expectations moved under this test");
        Ok(())
    }

    /// The ranking change K3.9b's floors name: the three queries that measure
    /// below their floor against `Graph::search_symbols` meet it through the
    /// fusion's tier cut.
    #[test]
    fn golden_top5_clears_the_three_measured_floors() -> Result<(), Box<dyn Error>> {
        let (world, queries) = golden_world("context-golden-floors")?;
        let mut cleared = 0;
        for query in &queries {
            let answer = context_for_task(
                &world.graph,
                world.root(),
                &query.query,
                &Filters::new(),
                budget(100_000),
            )?;
            let ids: Vec<String> = by_signal(&answer, Signal::Symbol)
                .iter()
                .take(10)
                .map(|item| item.id.clone())
                .collect();
            let found = query
                .expected
                .iter()
                .filter(|key| ids.contains(key))
                .count();
            let recall = if query.expected.is_empty() {
                f64::from(u8::from(ids.is_empty()))
            } else {
                count_as_f64(found) / count_as_f64(query.expected.len())
            };
            let precision = if ids.is_empty() {
                f64::from(u8::from(query.expected.is_empty()))
            } else {
                count_as_f64(found) / count_as_f64(ids.len())
            };
            assert!(
                recall + 1e-9 >= query.min_recall,
                "`{}` recall {recall:.4} is below its floor {:.4}",
                query.id,
                query.min_recall
            );
            if ["store-open", "store-type-from-import", "row-interface"]
                .contains(&query.id.as_str())
            {
                assert!(
                    precision + 1e-9 >= query.min_precision,
                    "`{}` precision {precision:.4} is below the floor it was xfailed on {:.4}",
                    query.id,
                    query.min_precision
                );
                cleared += 1;
            }
        }
        assert_eq!(cleared, 3, "a floor query left the corpus");
        Ok(())
    }

    /// Two runs of the same query give the same answer, scores included.
    #[test]
    fn context_a_query_is_replayable() -> Result<(), Box<dyn Error>> {
        let (world, queries) = golden_world("context-replay")?;
        let query = queries
            .iter()
            .find(|query| query.id == "store-type-from-import")
            .ok_or("the corpus lost its import query")?;
        let first = context_for_task(
            &world.graph,
            world.root(),
            &query.query,
            &Filters::new(),
            budget(100_000),
        )?;
        let second = context_for_task(
            &world.graph,
            world.root(),
            &query.query,
            &Filters::new(),
            budget(100_000),
        )?;
        assert_eq!(first, second);
        Ok(())
    }
}
