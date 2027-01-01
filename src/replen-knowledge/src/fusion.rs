//! The explainer: K3.8's fusion, plus vault sections and coverage freshness.
//!
//! K3.8 answered a task's words with notes, decisions, symbols, labels, graph
//! neighbours and code excerpts, ranked together by reciprocal rank fusion. It
//! could not see two things: a vault note has *sections*, and a claim has a
//! *coverage status*. This module adds both, and it names every answer with
//! what it is - a note, a symbol, an excerpt, a decision - and how current the
//! evidence behind it is.
//!
//! # One score, not four
//!
//! The trap this module exists to avoid is a union wearing a fusion's clothes:
//! four per-kind lists concatenated and labelled, where the label is decoration
//! and deleting a whole kind changes nothing. So there is exactly one ordering
//! key here, and it is K3.8's: `1 / (60 + rank)` summed over every list that
//! found an item, with the same [`RANK_CONSTANT`]. A note and a symbol are
//! weighed by the same sum, and a note that two lists agree on outranks a
//! symbol that one list placed first.
//!
//! The ranker itself lives in `crate::replen_knowledge::context::fuse`, which is private, so
//! this module ships a second copy of the formula: it rebuilds the candidates
//! from the inclusions context already published
//! ([`ContextItem::why`](crate::replen_knowledge::context::ContextItem::why) carries each signal
//! and the rank it gave), sums the *same* `1 / (60 + rank)` rule over them,
//! and adds the section list to the union. Nothing is per-kind.
//! `fusion_reproduces_the_context_score` pins the copy to context's own number
//! on an item found by two lists, so a change to K3.8's constant or sum
//! reddens here instead of letting the two answers drift apart. The second
//! ranker is named debt, not a claim that one formula exists: the follow-up is
//! to hoist `context::fuse` and its prefix cut into one shared function this
//! module calls. V4.5's scope does not reach that move.
//!
//! # The question's words are folded before either leg reads them
//!
//! A task arrives as a sentence, and "explain the kernel" is a request about
//! the kernel. `fold` splits the query into lowercase words, drops the ones
//! that ask rather than name (`explain`, `the`, `a`, `an`, `of`, `how`, `what`,
//! `does`, `is`) and rejoins the rest with spaces. Both legs read that folded
//! query: the graph's full-text AND and the section leg's AND then agree on
//! what the question is about, and a joined spelling such as `open_store`
//! reaches the graph as two words rather than one adjacent phrase. The section
//! leg requires *every* folded word in the heading, the same rule the graph
//! applies to a note's text; a heading that shares one word with the sentence
//! is not an answer to it. `kernel_query_returns_all_four_kinds` asserts the
//! item's own sentence.
//!
//! # Kinds and freshness are parts of the answer, not labels beside it
//!
//! Every item names its [`ItemKind`] and its [`Freshness`]. Freshness is
//! derived, never declared: a note cannot write `coverage: fresh` into its
//! frontmatter and be believed, because the only source is the compiled
//! `coverage_claims`/`coverage_state` rows the coverage compiler writes.
//! `fusion_coverage_cannot_be_spoofed_by_a_note` plants exactly that forgery.
//!
//! # Coverage participates in the rank, and the reason is recorded
//!
//! A stale claim is evidence that no longer describes the code it names, so an
//! item resting on it is discounted: its score is the RRF sum multiplied by
//! [`STALE_WEIGHT`], and [`FusedItem::explain`] prints the claim that made it
//! stale. The constant is one half on purpose: a stale item must be found by
//! exactly twice the agreeing lists a fresh one needs to tie. Uncovered is not
//! discounted - a note that claims no code has not been contradicted, and
//! demoting all of prose would turn the rank into a coverage report - but a
//! fresh item wins a tie against an uncovered one.
//!
//! This is a deliberate, documented departure from "the RRF score alone orders
//! the answer": the item asks for coverage to participate, and a tie-break that
//! only fires on exact float equality would be a label the rank does not use.
//! The raw RRF sum is still carried as [`FusedItem::relevance`], so a reader can
//! separate what relevance said from what coverage did to it.
//!
//! # Visibility is a pre-filter, including on the new leg
//!
//! [`Scope`] decides what may answer before any rank is assigned, for the same
//! reason K3.8's filters do: a filter that removes a first-place hit promotes
//! the second-place one to rank one, and filtering after ranking would leave
//! the removed hit's rank in the sum. The section leg applies the audience
//! filter to the vault's own visibility and the document-status filter to the
//! graph's labels, which is where that facet lives for every other note.
//!
//! # One budget, one envelope
//!
//! The answer is cut once, as a prefix of the fused order, against the one
//! [`Budget`] the caller gave. [`Envelope`] reports what the cut cost. There is
//! no per-kind allowance: four sub-budgets make the total a fiction the moment
//! three sources are quiet.
//!
//! # What a section is, and what it is not
//!
//! A section hit is a note's heading whose text carries every word of the
//! folded query, addressed as `note:<path>#<anchor>` with the anchor the
//! vault's own slug function produced, so the address resolves through
//! [`crate::replen_vault::NoteIndex::section`] and is not a second spelling. Its title is
//! the heading text and its range is the heading's line. It carries no body
//! excerpt: a section is an address, the text is one read away, and a budget
//! spent on prose the caller did not rank is a budget taken from code.
//!
//! A vault with no `vault/` under the marker is not an error: the graph's legs still answer,
//! and the answer says nothing about sections rather than failing the whole
//! query. A workspace whose graph does not hold a vault note can still return
//! that note's section when the scope names no document status, because the
//! status filter reads the graph's labels and this note has none; the vault is
//! the source of truth and the graph is derived (ADR-0006).
//!
//! # Determinism
//!
//! Nothing here reads a clock, a random number or a row id. Sections run in
//! path then line order, each of them carrying every folded word; ties in the
//! fused order fall back to freshness, kind and logical id, never to the raw
//! relevance the score already carries.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_graph::queries;
use crate::replen_graph::{
    Confidence, CoverageStatus, Graph, GraphError, ProjectKey, Provenance, Range, SymbolRef,
};
use crate::replen_vault::{NoteIndex, Vault, VaultError, Visibility, Vocabulary, VocabularyDefect};

use crate::replen_knowledge::context::{
    self, Audience, Budget, DECISION_LABEL, Envelope, Filters, ItemKind, RANK_CONSTANT, Signal,
};

/// How many section hits the section leg may contribute before it is capped.
pub const SECTION_POOL: usize = 20;

/// The words that ask rather than name, dropped from a query before either leg
/// reads it.
///
/// The list is the furniture of the item's own sentence ("explain the kernel")
/// and its neighbours. Membership is **exact after lowercasing, not a prefix**:
/// `thesis`, `island` and `doeskin` are real words and stay in the query even
/// though they start with a listed one. The test
/// `fusion_a_stop_word_prefix_is_not_a_stop_word` pins that; changing the
/// filter to `starts_with` folds those words to nothing and reddens it.
///
/// The list is also **closed**. A function word that is not on it still reaches
/// both legs, so a query carrying one ANDs on it and can find nothing, which is
/// a fact a caller cannot see from a result count. The other side of a closed
/// list is the cost this list pays: a real word on it cannot be searched for.
/// A note titled *Does* with the body *the does verb* returns nothing for
/// `explain("does")`, because the word is dropped and the folded query is
/// empty. That is the deliberate trade - the item's own sentence is the common
/// query - and
/// `fusion_a_note_titled_with_a_stop_word_is_not_found_by_it` pins the empty
/// answer rather than letting the cost be discovered as a bug.
const STOP_WORDS: &[&str] = &[
    "explain", "the", "a", "an", "of", "how", "what", "does", "is",
];

/// The query with its ask-words removed and its words rejoined by one space.
///
/// Folding happens once, before [`crate::replen_knowledge::context::context_for_task`] and
/// [`section_hits`] both read it, because a graph AND and a section AND only
/// agree on what the question is when they are given the same words. Splitting
/// and rejoining also spells a joined query such as `open_store` as the two
/// words it is made of, so the graph cannot read it as one adjacent phrase
/// while the section leg reads it as two words.
fn fold(query: &str) -> String {
    tokens_of(query)
        .into_iter()
        .filter(|token| !STOP_WORDS.contains(&token.as_str()))
        .collect::<Vec<String>>()
        .join(" ")
}

/// What a stale claim costs: a stale item needs twice the agreement to tie.
///
/// One half is the smallest constant that makes "a fresh note outranks a stale
/// one of equal relevance" true without hiding the stale item: two agreeing
/// lists on a stale item score exactly what one list on a fresh item scores.
pub const STALE_WEIGHT: f64 = 0.5;

// ------------------------------------------------------------------ the scope

/// Who is asking, and therefore what may answer.
///
/// The same three facets [`context::Filters`] carries, restated because this
/// module applies them to a leg context never sees: a section of a vault note.
/// `Scope::context_filters` hands the identical statement to K3.8's fusion,
/// so the two halves of an answer cannot disagree about who is asking.
#[derive(Clone, Default, Debug)]
pub struct Scope {
    audience: Audience,
    projects: BTreeSet<ProjectKey>,
    doc_status: BTreeSet<String>,
}

impl Scope {
    /// No narrowing: every project, internal audience, any document status.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The audience the answer is for.
    #[must_use]
    pub const fn audience(mut self, audience: Audience) -> Self {
        self.audience = audience;
        self
    }

    /// Only answers from these projects. An empty set means every project.
    ///
    /// A note has no project - the vault is workspace-scoped - so this narrows
    /// symbols and code, exactly as it does for context.
    #[must_use]
    pub fn only_projects(mut self, projects: impl IntoIterator<Item = ProjectKey>) -> Self {
        self.projects = projects.into_iter().collect();
        self
    }

    /// Only documents that declare this status. The set is the union of calls.
    #[must_use]
    pub fn doc_status(mut self, status: impl Into<String>) -> Self {
        self.doc_status.insert(status.into());
        self
    }

    /// The same statement, in the form K3.8's fusion reads.
    fn context_filters(&self) -> Filters {
        let mut filters = Filters::new().audience(self.audience);
        if !self.projects.is_empty() {
            filters = filters.only_projects(self.projects.iter().cloned());
        }
        for status in &self.doc_status {
            filters = filters.doc_status(status.clone());
        }
        filters
    }

    /// Whether a vault note's visibility admits this audience.
    ///
    /// A note that declared no visibility is admitted internally and refused
    /// publicly, which is the conservative direction [`Filters`] takes: a note
    /// that never said `public` is not something to publish.
    fn admits_visibility(&self, note: &crate::replen_vault::IndexedNote) -> bool {
        self.audience == Audience::Internal || note.visibility() == Some(Visibility::Public)
    }

    /// Whether a vault note's document status admits this query.
    ///
    /// The vault index does not model a document status, so this reads the
    /// labels the graph holds, which is where every other note's status comes
    /// from. A note with no status label is refused when the scope names one,
    /// again matching [`Filters`].
    fn admits_status(&self, reader: &queries::Reader, path: &str) -> Result<bool, GraphError> {
        if self.doc_status.is_empty() {
            return Ok(true);
        }
        let labels = graph_note_labels(reader, path)?;
        Ok(self
            .doc_status
            .iter()
            .any(|status| labels.contains(&format!("doc_status/{status}"))))
    }
}

// ----------------------------------------------------------------- the answer

/// How current the evidence behind an item is.
///
/// `Fresh` is a compiled claim whose hash still matches; `Stale` names the
/// worst reason a claim is not; `Uncovered` is the honest absence - nothing
/// claims this item, so nothing says it is current. Uncovered is not stale: a
/// note that claims no code has not been contradicted.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Freshness {
    /// Every claim behind the item compiled fresh.
    Fresh,
    /// No claim names the item, so its currency is unknown.
    Uncovered,
    /// A claim behind the item no longer describes the code.
    Stale(StaleReason),
}

impl Freshness {
    /// The word a log line or a caller prints.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Uncovered => "uncovered",
            Self::Stale(StaleReason::CodeMoved) => "stale:code-moved",
            Self::Stale(StaleReason::Orphaned) => "stale:orphaned",
            Self::Stale(StaleReason::Unknown) => "stale:unknown",
        }
    }

    /// Whether the item rests on evidence the compiler says moved.
    #[must_use]
    pub const fn is_stale(self) -> bool {
        matches!(self, Self::Stale(_))
    }

    /// The multiplier coverage applies to the RRF sum.
    const fn weight(self) -> f64 {
        if self.is_stale() { STALE_WEIGHT } else { 1.0 }
    }

    /// The worst status in a claim set, or the honest absence.
    fn of(evidence: &[CoverageEvidence]) -> Self {
        let mut worst: Option<StaleReason> = None;
        for claim in evidence {
            let Some(reason) = StaleReason::of(claim.status) else {
                continue;
            };
            worst = Some(match worst {
                Some(held) if held.severity() >= reason.severity() => held,
                _ => reason,
            });
        }
        match worst {
            Some(reason) => Self::Stale(reason),
            None if evidence.is_empty() => Self::Uncovered,
            None => Self::Fresh,
        }
    }
}

impl core::fmt::Display for Freshness {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// Why a claim is not fresh, worst last.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum StaleReason {
    /// The code moved and the claim did not.
    CodeMoved,
    /// The hash cannot be trusted, so the status is not guessed.
    Unknown,
    /// The claim names something the graph no longer holds.
    Orphaned,
}

impl StaleReason {
    /// The status a stale reason names, or `None` for a fresh claim.
    const fn of(status: CoverageStatus) -> Option<Self> {
        match status {
            CoverageStatus::Fresh => None,
            CoverageStatus::Stale => Some(Self::CodeMoved),
            CoverageStatus::Orphaned => Some(Self::Orphaned),
            CoverageStatus::Unknown => Some(Self::Unknown),
        }
    }

    /// How bad the reason is; the worst one names the item.
    const fn severity(self) -> u8 {
        match self {
            Self::CodeMoved => 1,
            Self::Unknown => 2,
            Self::Orphaned => 3,
        }
    }
}

/// One compiled claim behind an item, as the answer reports it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CoverageEvidence {
    /// The claim's identity within its note.
    pub claim: String,
    /// The status the coverage compiler compiled for it.
    pub status: CoverageStatus,
}

/// Which ranked list put an item in the answer.
///
/// The first seven are K3.8's [`Signal`]s, in the same order, so a rebuilt sum
/// adds its terms in the order context added them; [`Leg::Section`] is the one
/// list this module adds.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Leg {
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
    /// A heading of a vault note whose text carries every word of the folded
    /// query.
    Section,
}

impl Leg {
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
            Self::Section => "section",
        }
    }

    /// How an anchored inclusion names the node it came from.
    ///
    /// A graph inclusion walked from its anchor. A code excerpt did not walk:
    /// its anchor is the definition it was cut around, so saying "walked from"
    /// would describe a relation that never happened.
    const fn carried(self) -> &'static str {
        match self {
            Self::Graph => "walked from",
            Self::Code => "excerpted from",
            _ => "reached from",
        }
    }
}

impl From<Signal> for Leg {
    fn from(signal: Signal) -> Self {
        match signal {
            Signal::Anchor => Self::Anchor,
            Signal::Symbol => Self::Symbol,
            Signal::Note => Self::Note,
            Signal::Decision => Self::Decision,
            Signal::Label => Self::Label,
            Signal::Graph => Self::Graph,
            Signal::Code => Self::Code,
        }
    }
}

impl core::fmt::Display for Leg {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// One list's contribution to one item, with the rank it gave.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LegInclusion {
    /// Which list the item was in.
    pub leg: Leg,
    /// Its 1-based rank in that list, after the filters.
    pub rank: usize,
    /// For a graph walk: the node it was reached from.
    pub anchor: Option<String>,
}

/// One item of a fused answer, with its kind and its freshness.
#[derive(Clone, PartialEq, Debug)]
pub struct FusedItem {
    /// What the item is: a note, a decision, a symbol or an excerpt.
    pub kind: ItemKind,
    /// The item's canonical identity. A section is `note:<path>#<anchor>`.
    pub id: String,
    /// The project a symbol or an excerpt belongs to. `None` for a note.
    pub project: Option<ProjectKey>,
    /// The file path the item names.
    pub path: String,
    /// The heading a section addresses, and `None` for every other kind.
    pub anchor: Option<String>,
    /// What the item is called: a note's title, a symbol's human key, the
    /// heading text of a section.
    pub title: Option<String>,
    /// The lines the item names, zero-based in the graph's convention.
    pub range: Option<Range>,
    /// How sure the graph is of the row behind the item.
    pub confidence: Confidence,
    /// Which tier produced that row.
    pub provenance: Provenance,
    /// For a code item, the source text.
    pub excerpt: Option<String>,
    /// How current the compiled claims behind the item are.
    pub freshness: Freshness,
    /// The claims the freshness was read from, in claim order.
    pub coverage: Vec<CoverageEvidence>,
    /// The reciprocal rank fusion sum, before coverage touched it. This is the
    /// number K3.8's ranker produced for the same inclusions.
    pub relevance: f64,
    /// The ordering key: `relevance` times the freshness weight.
    pub score: f64,
    /// Every list that included it, best first.
    pub why: Vec<LegInclusion>,
    /// What the item costs against the answer's budget.
    pub tokens: usize,
}

impl FusedItem {
    /// Why this item is in the answer, what it costs for being stale, and how.
    ///
    /// This is a rendering of [`Self::why`], [`Self::freshness`] and
    /// [`Self::coverage`] and not a second source of truth. A stale item names
    /// the compiled claim that made it stale, so the discount can be checked
    /// against the graph rather than taken on trust. An anchored clause names
    /// the relation that actually carried the anchor: a graph walk walked, a
    /// code excerpt was cut around its definition.
    #[must_use]
    pub fn explain(&self) -> String {
        let mut parts = Vec::new();
        for inclusion in &self.why {
            match &inclusion.anchor {
                Some(anchor) => parts.push(format!(
                    "{} #{}, {} {anchor}",
                    inclusion.leg,
                    inclusion.rank,
                    inclusion.leg.carried()
                )),
                None => parts.push(format!("{} #{}", inclusion.leg, inclusion.rank)),
            }
        }
        let mut text = format!(
            "{} ({}) [{} {:.4}]: {}",
            self.id,
            self.kind,
            self.freshness,
            self.relevance,
            parts.join("; ")
        );
        if self.freshness.is_stale() {
            let causes: Vec<String> = self
                .coverage
                .iter()
                .filter(|claim| claim.status != CoverageStatus::Fresh)
                .map(|claim| format!("{} is {}", claim.claim, claim.status.tag()))
                .collect();
            let _ = write!(
                text,
                "; score {:.4} = relevance x {}; coverage {}",
                self.score,
                STALE_WEIGHT,
                causes.join(", ")
            );
        }
        text
    }
}

/// One fused answer: the items the budget admits, and what it cut.
#[derive(Clone, PartialEq, Debug)]
pub struct Answer {
    /// The items the budget admits, best first.
    pub items: Vec<FusedItem>,
    /// What was returned and what was cut.
    pub envelope: Envelope,
}

// ------------------------------------------------------------------- the call

/// The fused answer to a task's words, across notes, symbols, code, decisions
/// and vault sections.
///
/// The words that ask rather than name are folded out first (`fold`), so the
/// graph's legs and the section leg read the same query; "explain the kernel"
/// and "kernel" are the same question here.
///
/// `graph` is the handle the caller holds for the full-text searches; the vault
/// is discovered at `workspace/<marker>/vault`, and a workspace with no vault simply
/// contributes no sections.
///
/// # Errors
///
/// [`FusionError::Graph`] when the graph cannot be read or has no readable
/// database, and [`FusionError::Vault`] when the vault exists but cannot be
/// indexed. A *missing* vault is not an error; see the module header.
pub fn explain(
    graph: &Graph,
    workspace: impl AsRef<Path>,
    query: &str,
    scope: &Scope,
    budget: Budget,
) -> Result<Answer, FusionError> {
    let workspace = workspace.as_ref();
    let folded = fold(query);
    let tokens = tokens_of(&folded);
    if tokens.is_empty() {
        return Ok(assemble(Vec::new(), budget, FusionBound::Uncapped));
    }

    // K3.8's answer, uncut: the ranker's inclusions are the candidate lists
    // this module re-sums, so it needs every item rather than the first page.
    // The query is folded first so both legs ask the same question.
    let source = context::context_for_task(
        graph,
        workspace,
        &folded,
        &scope.context_filters(),
        Budget::new(usize::MAX),
    )?;
    let capped = source.envelope.capped;
    let reader = queries::reader(workspace)?;

    let (sections, sections_capped) = section_hits(workspace, &reader, &tokens, scope)?;
    let (mut bases, mut candidates) = reseed(source);
    for (index, section) in sections.into_iter().enumerate() {
        candidates.push(Candidate {
            id: section.id.clone(),
            leg: Leg::Section,
            rank: index + 1,
            anchor: None,
        });
        bases.push(section);
    }

    let fused = fuse(&reader, bases, candidates)?;
    Ok(assemble(
        fused,
        budget,
        if capped || sections_capped {
            FusionBound::Capped
        } else {
            FusionBound::Uncapped
        },
    ))
}

/// The fused answer anchored on one definition, with its coverage freshness.
///
/// The same machinery as [`explain`], with K3.8's anchored answer as the
/// candidate set: the anchor, its bounded walk and the excerpts around both.
/// There is no section leg, because a section is an address a *text* query
/// matched and an identity query has no words to match; a stale claim on the
/// anchor still halves its score, exactly as it does in [`explain`].
///
/// # Errors
///
/// [`FusionError::Graph`] when the graph cannot be read, the symbol is not in
/// it, or a statement the graph owns fails.
pub fn explain_symbol(
    workspace: impl AsRef<Path>,
    symbol: &SymbolRef,
    scope: &Scope,
    budget: Budget,
) -> Result<Answer, FusionError> {
    let workspace = workspace.as_ref();
    let source = context::context_for_symbol(
        workspace,
        symbol,
        &scope.context_filters(),
        Budget::new(usize::MAX),
    )?;
    let capped = source.envelope.capped;
    let reader = queries::reader(workspace)?;
    let (bases, candidates) = reseed(source);
    let fused = fuse(&reader, bases, candidates)?;
    Ok(assemble(
        fused,
        budget,
        if capped {
            FusionBound::Capped
        } else {
            FusionBound::Uncapped
        },
    ))
}

/// One K3.8 answer, as the candidate lists this module re-sums.
///
/// Every inclusion K3.8 published becomes one candidate here, and the item's
/// content becomes the base it is attached to. Nothing is derived twice: this
/// is the seam that lets the anchored and the text query share one ranker.
fn reseed(source: context::Context) -> (Vec<Base>, Vec<Candidate>) {
    let mut bases = Vec::new();
    let mut candidates = Vec::new();
    for item in source.items {
        for inclusion in &item.why {
            candidates.push(Candidate {
                id: item.id.clone(),
                leg: Leg::from(inclusion.signal),
                rank: inclusion.rank,
                anchor: inclusion.anchor.clone(),
            });
        }
        bases.push(Base {
            kind: item.kind,
            id: item.id,
            project: item.project,
            path: item.path,
            anchor: None,
            title: item.title,
            range: item.range,
            confidence: item.confidence,
            provenance: item.provenance,
            excerpt: item.excerpt,
            tokens: item.tokens,
        });
    }
    (bases, candidates)
}

// --------------------------------------------------------------- the machinery

/// One item's content, before it has a score.
#[derive(Clone, Debug)]
struct Base {
    kind: ItemKind,
    id: String,
    project: Option<ProjectKey>,
    path: String,
    anchor: Option<String>,
    title: Option<String>,
    range: Option<Range>,
    confidence: Confidence,
    provenance: Provenance,
    excerpt: Option<String>,
    tokens: usize,
}

/// One list's claim on one item, before the sum.
#[derive(Clone, Debug)]
struct Candidate {
    id: String,
    leg: Leg,
    rank: usize,
    anchor: Option<String>,
}

/// One item after the sum, before the budget cut.
#[derive(Clone, Debug)]
struct Fused {
    base: Base,
    freshness: Freshness,
    coverage: Vec<CoverageEvidence>,
    relevance: f64,
    score: f64,
    why: Vec<LegInclusion>,
}

/// The ranking rule: sum `1 / (60 + rank)` over every list that found an item,
/// then discount a stale item by [`STALE_WEIGHT`].
///
/// The inclusions are rebuilt from K3.8's published ranks and sorted in the
/// same order its own sum used, so `fusion_reproduces_the_context_score` sees
/// the identical number for the identical item.
fn fuse(
    reader: &queries::Reader,
    bases: Vec<Base>,
    candidates: Vec<Candidate>,
) -> Result<Vec<Fused>, GraphError> {
    let mut grouped: BTreeMap<String, (Base, Vec<LegInclusion>)> = BTreeMap::new();
    for base in bases {
        grouped.insert(base.id.clone(), (base, Vec::new()));
    }
    for candidate in candidates {
        if let Some(entry) = grouped.get_mut(&candidate.id) {
            entry.1.push(LegInclusion {
                leg: candidate.leg,
                rank: candidate.rank,
                anchor: candidate.anchor,
            });
        }
    }

    let mut fused = Vec::new();
    for (base, mut why) in grouped.into_values() {
        if why.is_empty() {
            // An item nothing included would be an item the answer invented.
            continue;
        }
        why.sort_by(|left, right| {
            left.leg
                .cmp(&right.leg)
                .then_with(|| left.rank.cmp(&right.rank))
                .then_with(|| left.anchor.cmp(&right.anchor))
        });
        why.dedup();
        let relevance: f64 = why.iter().map(|inclusion| weight(inclusion.rank)).sum();
        let coverage = coverage_of(reader, &base)?;
        let freshness = Freshness::of(&coverage);
        let score = relevance * freshness.weight();
        fused.push(Fused {
            base,
            freshness,
            coverage,
            relevance,
            score,
            why,
        });
    }

    fused.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            // A tie on the adjusted score is still a rule: freshness decides
            // it (a fresh item before an uncovered one before a stale one).
            // The raw relevance is deliberately *not* consulted here - the
            // score already carries it, and consulting it again would let a
            // stale item's extra agreement undo the discount that produced the
            // tie. Then the kinds in the order a reader needs them, then the
            // logical identity.
            .then_with(|| left.freshness.cmp(&right.freshness))
            .then_with(|| left.base.kind.cmp(&right.base.kind))
            .then_with(|| left.base.id.cmp(&right.base.id))
    });
    Ok(fused)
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
enum FusionBound {
    Capped,
    Uncapped,
}

fn assemble(fused: Vec<Fused>, budget: Budget, bound: FusionBound) -> Answer {
    let capped = matches!(bound, FusionBound::Capped);
    let total = fused.len();
    let mut items = Vec::new();
    let mut used = 0;
    for fused in fused {
        if used + fused.base.tokens > budget.tokens() {
            break;
        }
        used += fused.base.tokens;
        items.push(FusedItem {
            kind: fused.base.kind,
            id: fused.base.id,
            project: fused.base.project,
            path: fused.base.path,
            anchor: fused.base.anchor,
            title: fused.base.title,
            range: fused.base.range,
            confidence: fused.base.confidence,
            provenance: fused.base.provenance,
            excerpt: fused.base.excerpt,
            freshness: fused.freshness,
            coverage: fused.coverage,
            relevance: fused.relevance,
            score: fused.score,
            why: fused.why,
            tokens: fused.base.tokens,
        });
    }
    Answer {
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

// --------------------------------------------------------------- the section leg

/// The section leg: a heading of an admitted vault note whose text carries
/// every word of the folded query, in path then line order.
///
/// Returns the seeds and whether the pool was full, the same convention the
/// other legs use. A workspace with no vault contributes nothing and says so
/// with an empty pool rather than failing the answer.
fn section_hits(
    workspace: &Path,
    reader: &queries::Reader,
    tokens: &[String],
    scope: &Scope,
) -> Result<(Vec<Base>, bool), FusionError> {
    let vault = match Vault::discover(workspace) {
        Ok(vault) => vault,
        Err(VaultError::Missing { .. }) => return Ok((Vec::new(), false)),
        Err(error) => return Err(error.into()),
    };
    // The index is built with the projects this workspace hosts and the terms
    // its registry declares: a note that claims `core::Store::open` is a claim
    // about the workspace's own code, and the default vocabulary - which knows
    // nothing - would refuse it as a third-party symbol and fail the whole
    // fused answer over one note. The registry is what makes the audience label
    // the vault projects a declared term instead of a proposal; the vault is
    // still the source of truth, and the graph and the registry supply only the
    // names that may be spoken.
    let index = NoteIndex::build_in(&vault, &vocabulary_in(reader, workspace)?)?;

    // Every folded word must appear in the heading, the same AND the graph
    // applies to a note's text: a heading that shares one word with the
    // sentence is not an answer to it. The path and line are the identity of
    // the address, so two runs cannot disagree.
    let mut matched: Vec<(String, usize, Base)> = Vec::new();
    for note in index.notes() {
        if !scope.admits_visibility(note) {
            continue;
        }
        let decision = note.labels().iter().any(|label| label == DECISION_LABEL);
        let kind = if decision {
            ItemKind::Decision
        } else {
            ItemKind::Note
        };
        let mut headings: Vec<&crate::replen_vault::HeadingRef> = Vec::new();
        for heading in note.headings() {
            let parts = tokens_of(&heading.text);
            if tokens
                .iter()
                .all(|token| parts.iter().any(|part| part.starts_with(token.as_str())))
            {
                headings.push(heading);
            }
        }
        if headings.is_empty() {
            continue;
        }
        // Both filters run before any rank is assigned and before the pool is
        // capped, so a refused note takes neither a rank nor a slot from an
        // admitted one. A filter applied after the cap would return a short
        // page rather than the next admitted hit.
        if !scope.admits_status(reader, note.path().as_str())? {
            continue;
        }
        for heading in headings {
            let id = format!("note:{}#{}", note.path().as_str(), heading.anchor);
            let path = note.path().as_str().to_owned();
            let line = u32::try_from(heading.line.saturating_sub(1)).ok();
            let range = line.and_then(|line| Range::new(line, 0, line, 0).ok());
            let tokens_spent = estimate(&id) + estimate(&path) + estimate(&heading.text);
            matched.push((
                path.clone(),
                heading.line,
                Base {
                    kind,
                    id,
                    project: None,
                    path,
                    anchor: Some(heading.anchor.clone()),
                    title: Some(heading.text.clone()),
                    range,
                    confidence: Confidence::Resolved,
                    provenance: Provenance::Vault,
                    excerpt: None,
                    tokens: tokens_spent,
                },
            ));
        }
    }
    matched.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    let capped = matched.len() >= SECTION_POOL;
    matched.truncate(SECTION_POOL);
    let seeds: Vec<Base> = matched.into_iter().map(|(_, _, base)| base).collect();
    Ok((seeds, capped))
}

/// The projects a workspace hosts, as the vault vocabularies read them.
const PROJECTS: &str = "SELECT id FROM projects ORDER BY id";

/// The registry file a workspace declares its label terms in.
///
/// The same file the vault's writer reads (K3.12c): `labels.toml` under the
/// workspace root, not a second table and not a copy.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
fn registry_file() -> std::path::PathBuf {
    std::path::Path::new(WORKSPACE_MARKER).join("labels.toml")
}

/// The projects this workspace hosts, as the vault vocabularies read them.
///
/// A claim may name the code this workspace hosts and nothing else (ADR-0010
/// decision 3), so the one fact the index needs from the graph is the project
/// list. Reading it here rather than accepting a default is what keeps a
/// note's claim about `core::Store::open` from failing a section query.
///
/// This is the projects half of the one vocabulary both vault readers use - the
/// section leg below and `tools::Knowledge::notes_for_symbol` - so the two
/// cannot disagree about which projects a note may claim. The section leg adds
/// the registry through [`vocabulary_in`]; the symbol map reads no note labels
/// and needs only this half. It reads the `projects` table and not the projects
/// a symbol happens to name: a registered project with no symbols is still a
/// project this workspace hosts.
pub(crate) fn vocabulary(reader: &queries::Reader) -> Result<Vocabulary, GraphError> {
    let mut statement = reader.prepare(PROJECTS)?;
    let mut rows = statement.query([])?;
    let mut projects = Vec::new();
    while let Some(row) = rows.next()? {
        projects.push(row.get::<_, String>(0)?);
    }
    Ok(Vocabulary::new().with_projects(projects))
}

/// The vocabulary the section leg indexes this workspace's vault against: the
/// projects the graph hosts, and the terms `labels.toml` under the marker declares.
///
/// A label's status is the registry's answer and only the registry's: a
/// vocabulary that has read no registry calls every name a proposal,
/// `kind/note` included. K3.12c projects a note's visibility onto the
/// registry's `audience` facet, so the section leg has to index with the same
/// registry the vault's writer read. Built without it, `audience/workspace`
/// and its two siblings arrive as proposals, and a query over the declared
/// vocabulary cannot see a note's audience as one of its terms.
///
/// A workspace with no `labels.toml` under the marker declares nothing, so the projects-only
/// vocabulary is its correct answer rather than an error: it is the honest
/// absence [`Vocabulary::new`] names. A registry that is there and cannot be
/// read or parsed is an error, because a term table this build cannot read is
/// not a vocabulary to guess at.
fn vocabulary_in(reader: &queries::Reader, workspace: &Path) -> Result<Vocabulary, FusionError> {
    let vocabulary = vocabulary(reader)?;
    let file = workspace.join(registry_file());
    match Vocabulary::from_registry_file(&file) {
        Ok(declared) => Ok(declared.with_projects(vocabulary.projects())),
        Err(VocabularyDefect::Read { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(vocabulary)
        }
        Err(defect) => Err(FusionError::Vault(VaultError::Read {
            path: file,
            source: std::io::Error::other(defect),
        })),
    }
}

// ------------------------------------------------------------------ the coverage

/// The compiled claims behind one item.
///
/// A note is claimed through its path, a symbol through its identity, and an
/// excerpt through an exact path claim. A glob claim names a set of files, and
/// resolving a set to a file is the coverage compiler's work (V4.7), so this
/// reads exact path claims only and says so rather than guessing.
fn coverage_of(reader: &queries::Reader, base: &Base) -> Result<Vec<CoverageEvidence>, GraphError> {
    match base.kind {
        ItemKind::Note | ItemKind::Decision => note_coverage(reader, &base.path),
        ItemKind::Symbol => base.project.as_ref().map_or_else(
            || Ok(Vec::new()),
            |project| symbol_coverage(reader, project, symbol_key(&base.id, project)),
        ),
        ItemKind::Code => path_coverage(reader, &base.path),
    }
}

/// The project-local key a symbol's canonical id carries, when it carries one.
fn symbol_key<'a>(id: &'a str, project: &ProjectKey) -> &'a str {
    id.strip_prefix(&format!("{project}:")).unwrap_or_default()
}

/// A note's claims and their compiled statuses, by path.
const NOTE_COVERAGE: &str = "
SELECT c.anchor, s.status FROM coverage_claims c
JOIN notes n ON n.id = c.note_id
LEFT JOIN coverage_state s ON s.claim_id = c.id
WHERE n.path = ?1
ORDER BY c.anchor";

/// A symbol's claims and their compiled statuses, by identity. The order is
/// the claim's anchor and the note's path, never a row id: a rebuild renumbers
/// rows and the answer must not move with it.
const SYMBOL_COVERAGE: &str = "
SELECT c.anchor, s.status FROM coverage_claims c
JOIN symbols y ON y.id = c.symbol_id
JOIN notes n ON n.id = c.note_id
LEFT JOIN coverage_state s ON s.claim_id = c.id
WHERE y.project_id = ?1 AND y.key = ?2
ORDER BY c.anchor, n.path";

/// An exact path claim's statuses, for the code inside that file.
const PATH_COVERAGE: &str = "
SELECT c.anchor, s.status FROM coverage_claims c
JOIN notes n ON n.id = c.note_id
LEFT JOIN coverage_state s ON s.claim_id = c.id
WHERE c.kind = 'path' AND c.target = ?1
ORDER BY c.anchor, n.path";

/// Read every `(anchor, status)` row a coverage statement returns.
///
/// The row cursor is a `rusqlite` type this crate does not name, so the loop is
/// a macro rather than a function whose argument type would need that crate as
/// a direct dependency. A claim the coverage compiler has not reached has no
/// `coverage_state` row; "not compiled" is not "fresh", and the status is not
/// guessed, so the missing row is [`CoverageStatus::Unknown`].
macro_rules! coverage_rows {
    ($rows:expr) => {{
        let mut found = Vec::new();
        let mut rows = $rows;
        while let Some(row) = rows.next()? {
            let claim = row.get::<_, String>(0)?;
            let status = match row.get::<_, Option<String>>(1)? {
                Some(text) => CoverageStatus::parse(&text)?,
                None => CoverageStatus::Unknown,
            };
            found.push(CoverageEvidence { claim, status });
        }
        found
    }};
}

fn note_coverage(
    reader: &queries::Reader,
    path: &str,
) -> Result<Vec<CoverageEvidence>, GraphError> {
    let mut statement = reader.prepare(NOTE_COVERAGE)?;
    let rows = statement.query([path])?;
    Ok(coverage_rows!(rows))
}

fn symbol_coverage(
    reader: &queries::Reader,
    project: &ProjectKey,
    key: &str,
) -> Result<Vec<CoverageEvidence>, GraphError> {
    let mut statement = reader.prepare(SYMBOL_COVERAGE)?;
    let rows = statement.query([project.as_str(), key])?;
    Ok(coverage_rows!(rows))
}

fn path_coverage(
    reader: &queries::Reader,
    path: &str,
) -> Result<Vec<CoverageEvidence>, GraphError> {
    let mut statement = reader.prepare(PATH_COVERAGE)?;
    let rows = statement.query([path])?;
    Ok(coverage_rows!(rows))
}

/// A note's labels, as the graph holds them.
const NOTE_LABELS: &str = "
SELECT l.name FROM node_labels nl
JOIN labels l ON l.id = nl.label_id
JOIN notes n ON n.id = nl.node_id
WHERE nl.node_kind = 'note' AND n.path = ?1
ORDER BY l.name";

fn graph_note_labels(reader: &queries::Reader, path: &str) -> Result<BTreeSet<String>, GraphError> {
    let mut statement = reader.prepare(NOTE_LABELS)?;
    let mut rows = statement.query([path])?;
    let mut labels = BTreeSet::new();
    while let Some(row) = rows.next()? {
        labels.insert(row.get::<_, String>(0)?);
    }
    Ok(labels)
}

// ------------------------------------------------------------------- the words

/// A text's words: lowercased, split on every non-alphanumeric character,
/// `_` included, which is why `open_store` carries both `open` and `store`.
///
/// This is a second copy of [`crate::replen_knowledge::context`]'s private tokenizer, and
/// `fusion_section_matching_agrees_with_the_note_leg` pins the two to one
/// answer rather than to one file. `crate::replen_graph::fts_query` keeps the underscore
/// in the expression it builds, so the note leg would read a query written
/// `open_store` as an adjacent phrase; [`fold`] rejoins the words with a space
/// before either leg sees them, so both legs ask for `open` and `store`
/// separately.
fn tokens_of(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// A four-bytes-per-token estimate, rounded up and never zero.
fn estimate(text: &str) -> usize {
    text.len().div_ceil(4).max(1)
}

// ------------------------------------------------------------------- the error

/// Why an answer could not be produced.
#[derive(Debug)]
pub enum FusionError {
    /// The graph could not answer.
    Graph(GraphError),
    /// The vault exists but could not be indexed.
    Vault(VaultError),
}

impl From<GraphError> for FusionError {
    fn from(error: GraphError) -> Self {
        Self::Graph(error)
    }
}

impl From<VaultError> for FusionError {
    fn from(error: VaultError) -> Self {
        Self::Vault(error)
    }
}

impl core::fmt::Display for FusionError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Graph(error) => write!(formatter, "the graph could not answer: {error}"),
            Self::Vault(error) => write!(formatter, "the vault could not be indexed: {error}"),
        }
    }
}

impl std::error::Error for FusionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Graph(error) => Some(error),
            Self::Vault(error) => Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::{
        ClaimKind, ClaimSpec, ClaimState, FileSpec, LabelOrigin, LabelSpec, NodeLabelSpec, NodeRef,
        NoteSpec, ProjectSpec, Snapshot, SymbolDraft, SymbolKind, SymbolRef, local_key,
    };
    use crate::replen_testkit::workspace::TempWorkspace;
    use std::error::Error;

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

    // ------------------------------------------------------------- the fixture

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

    /// A workspace with a graph at `index/`, a vault at `vault/` and
    /// sources under `core/`.
    struct World {
        dir: TempWorkspace,
        graph: Graph,
        project: ProjectKey,
    }

    impl World {
        fn new(label: &str) -> Result<Self, Box<dyn Error>> {
            let dir = TempWorkspace::empty(label)?;
            let graph = Graph::open_in(dir.root())?;
            let project = ProjectKey::parse("core")?;
            std::fs::create_dir_all(dir.root().join("core").join("src"))?;
            Ok(Self {
                dir,
                graph,
                project,
            })
        }

        fn batch(&self) -> Result<Snapshot, Box<dyn Error>> {
            let mut batch = Snapshot::new();
            batch.project(ProjectSpec::new(self.project.clone(), "Core", "core")?);
            Ok(batch)
        }

        fn file(&self, batch: &mut Snapshot, path: &str) -> Result<(), Box<dyn Error>> {
            batch.file(FileSpec::new(&self.project, path, "rust", "hash")?);
            Ok(())
        }

        fn symbol(
            &self,
            batch: &mut Snapshot,
            path: &str,
            qualified: &str,
            line: u32,
        ) -> Result<SymbolRef, Box<dyn Error>> {
            let draft = SymbolDraft::new(
                &self.project,
                local_key(path, qualified),
                qualified,
                SymbolKind::Function,
                path,
                Range::new(line, 0, line + 1, 0)?,
            )?
            .with_visibility(crate::replen_graph::Visibility::Public);
            Ok(batch.symbol(draft)?)
        }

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
                        path: (*path).to_owned(),
                    },
                    *label,
                    LabelOrigin::Human,
                ));
            }
            Ok(())
        }

        /// A compiled coverage claim for `note`, at `anchor`.
        fn claim(
            batch: &mut Snapshot,
            note: &str,
            anchor: &str,
            status: CoverageStatus,
        ) -> Result<(), Box<dyn Error>> {
            batch.claim(ClaimSpec::new(
                note,
                ClaimKind::Path,
                "src/module.rs",
                anchor,
            )?);
            batch.coverage(ClaimState::new(note, anchor, status)?);
            Ok(())
        }

        /// A `path` claim on `target`, with its compiled status.
        fn path_claim(
            batch: &mut Snapshot,
            note: &str,
            target: &str,
            anchor: &str,
            status: CoverageStatus,
        ) -> Result<(), Box<dyn Error>> {
            batch.claim(ClaimSpec::new(note, ClaimKind::Path, target, anchor)?);
            batch.coverage(ClaimState::new(note, anchor, status)?);
            Ok(())
        }

        /// A `symbol` claim about `symbol`, with its compiled status. The
        /// symbol must be attached to the claim: the reader finds a symbol
        /// claim by the identity the compiler resolved, not by its target text.
        fn symbol_claim(
            batch: &mut Snapshot,
            note: &str,
            symbol: &SymbolRef,
            anchor: &str,
            status: CoverageStatus,
        ) -> Result<(), Box<dyn Error>> {
            batch.claim(
                ClaimSpec::new(note, ClaimKind::Symbol, symbol.to_string(), anchor)?
                    .about(symbol.clone()),
            );
            batch.coverage(ClaimState::new(note, anchor, status)?);
            Ok(())
        }

        /// A claim the coverage compiler never reached: the row exists, the
        /// `coverage_state` row does not.
        fn uncompiled_claim(
            batch: &mut Snapshot,
            note: &str,
            anchor: &str,
        ) -> Result<(), Box<dyn Error>> {
            batch.claim(ClaimSpec::new(
                note,
                ClaimKind::Path,
                "src/module.rs",
                anchor,
            )?);
            Ok(())
        }

        fn source(&self, path: &str, text: &str) -> Result<(), Box<dyn Error>> {
            let file = self.dir.root().join("core").join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(file, text)?;
            Ok(())
        }

        fn vault(&self, path: &str, source: &str) -> Result<(), Box<dyn Error>> {
            self.dir
                .write(&format!("{WORKSPACE_MARKER}/vault/{path}"), source)?;
            Ok(())
        }

        fn root(&self) -> &Path {
            self.dir.root()
        }
    }

    /// A source file long enough for the excerpt reader to have lines.
    fn kernel_source() -> String {
        let mut lines: Vec<String> = (0..24).map(|line| format!("// line {line}")).collect();
        lines[10] = String::from("pub fn spawn() {");
        lines[11] = String::from("}");
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    /// Notes, a decision, a symbol, its excerpt and a matching section, so one
    /// query reaches every kind the item names.
    fn kernel_world(label: &str) -> Result<World, Box<dyn Error>> {
        let mut world = World::new(label)?;
        let mut batch = world.batch()?;
        world.file(&mut batch, "src/kernel.rs")?;
        world.symbol(&mut batch, "src/kernel.rs", "Kernel::spawn", 10)?;
        World::note(
            &mut batch,
            "public/kernel.md",
            "The kernel",
            "How the kernel starts a cell.",
            &["audience/public", "category/kernel"],
        )?;
        World::note(
            &mut batch,
            "internal/adr-0001.md",
            "ADR 1: the kernel boundary",
            "The kernel is a process boundary.",
            &["audience/workspace", DECISION_LABEL],
        )?;
        world.graph.write(&batch)?;
        world.source("src/kernel.rs", &kernel_source())?;
        world.vault(
            "public/kernel.md",
            "---\ntitle: The kernel\nvisibility: public\n---\n\n# The kernel\n\n\
             The kernel starts a cell.\n\n## The kernel lifecycle\n\nSpawn, run, exit.\n",
        )?;
        world.vault(
            "internal/adr-0001.md",
            "---\ntitle: ADR 1\ndoc_kind: ADR\nvisibility: internal\n---\n\n\
             # ADR 1\n\nThe kernel boundary.\n",
        )?;
        Ok(world)
    }

    /// A vault page with `count` headings the query word reaches.
    fn heading_page(title: &str, count: usize) -> String {
        let mut text = format!("---\ntitle: {title}\nvisibility: public\n---\n\n# {title}\n\n");
        for index in 0..count {
            let _ = write!(text, "## Zephyr section {index}\n\nbody {index}.\n\n");
        }
        text
    }

    fn position(answer: &Answer, id: &str) -> Option<usize> {
        answer.items.iter().position(|item| item.id == id)
    }

    // ------------------------------------------------------------- the answers

    /// One query answers a note, a decision, a symbol, an excerpt and a
    /// section, each tagged with its kind and freshness, in one score order.
    ///
    /// The first query is the item's own sentence, "explain the kernel", and it
    /// is the one the task names. The graph's search ANDs its words, so the
    /// example only works because [`fold`] drops `explain` and `the` before
    /// either leg reads it; delete the fold and this test reddens. `kernel` is
    /// the same question in one word and is checked second, so the two spellings
    /// cannot drift apart.
    #[test]
    fn kernel_query_returns_all_four_kinds() -> Result<(), Box<dyn Error>> {
        let world = kernel_world("fusion-kernel-kinds")?;

        let sentence = four_kinds(&world, "explain the kernel")?;
        let one_word = four_kinds(&world, "kernel")?;

        for answer in [&sentence, &one_word] {
            // The note is found by the note list and by its category label, so
            // the order below is the sum, not a kind tie-break.
            let note = answer
                .items
                .iter()
                .position(|item| item.id == "note:public/kernel.md")
                .ok_or("the note is not in the answer")?;
            assert_eq!(
                answer.items[note].why.len(),
                2,
                "the note's second inclusion is not recorded"
            );
            let symbol = answer
                .items
                .iter()
                .position(|item| item.kind == ItemKind::Symbol)
                .ok_or("the symbol is not in the answer")?;
            assert!(
                answer.items[note].relevance > answer.items[symbol].relevance,
                "the note's two lists did not outweigh the symbol's one"
            );
            assert!(
                note < symbol,
                "a note found by two lists ranked below a symbol found by one"
            );
            let code = answer
                .items
                .iter()
                .find(|item| item.kind == ItemKind::Code)
                .ok_or("the excerpt is not in the answer")?;
            let explanation = code.explain();
            assert!(
                explanation.contains("excerpted from"),
                "the excerpt does not name the definition it was cut around: {explanation}"
            );
            assert!(
                !explanation.contains("walked from"),
                "an excerpt claims it walked to its anchor: {explanation}"
            );
        }
        Ok(())
    }

    /// The shared body of [`kernel_query_returns_all_four_kinds`]: one query
    /// reaches every kind, each item is tagged, and the answer is ordered.
    fn four_kinds(world: &World, query: &str) -> Result<Answer, Box<dyn Error>> {
        let answer = explain(
            &world.graph,
            world.root(),
            query,
            &Scope::new(),
            Budget::new(100_000),
        )?;

        let kinds: Vec<&str> = answer.items.iter().map(|item| item.kind.tag()).collect();
        for kind in ["note", "decision", "symbol", "code"] {
            assert!(
                kinds.contains(&kind),
                "{query:?} is missing a {kind}: {kinds:?}"
            );
        }
        for item in &answer.items {
            assert!(
                matches!(
                    item.kind,
                    ItemKind::Note | ItemKind::Decision | ItemKind::Symbol | ItemKind::Code
                ),
                "{} has no kind",
                item.id
            );
            let freshness = item.freshness.tag();
            assert!(
                freshness == "fresh" || freshness == "uncovered" || freshness.starts_with("stale:"),
                "{} has freshness {freshness}, outside the vocabulary",
                item.id
            );
            assert!(
                !item.why.is_empty(),
                "{} is in the answer but nothing included it",
                item.id
            );
        }
        for pair in answer.items.windows(2) {
            assert!(
                pair[0].score >= pair[1].score,
                "the answer is not ordered by its score: {} then {}",
                pair[0].id,
                pair[1].id
            );
        }
        assert!(
            answer
                .items
                .iter()
                .any(|item| item.anchor.as_deref() == Some("the-kernel-lifecycle")),
            "the section leg found no heading"
        );
        Ok(answer)
    }

    /// A note found by two lists beats a symbol found by one: the two lists are
    /// weighed by the one sum, so a note can outrank a symbol.
    #[test]
    fn fusion_a_note_outranks_a_symbol_through_the_same_score() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-note-symbol")?;
        let mut batch = world.batch()?;
        world.file(&mut batch, "src/zephyr.rs")?;
        world.symbol(&mut batch, "src/zephyr.rs", "Zephyr::run", 3)?;
        World::note(
            &mut batch,
            "public/lead.md",
            "Lead",
            "zephyr zephyr zephyr zephyr",
            &[],
        )?;
        World::note(
            &mut batch,
            "public/aaa.md",
            "Aaa",
            "quiet",
            &["category/zephyr"],
        )?;
        World::note(
            &mut batch,
            "public/shared.md",
            "Shared",
            "zephyr",
            &["category/zephyr"],
        )?;
        world.graph.write(&batch)?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let shared = position(&answer, "note:public/shared.md")
            .ok_or("the shared note is not in the answer")?;
        let symbol = position(&answer, "core:src/zephyr.rs#Zephyr::run")
            .ok_or("the symbol is not in the answer")?;
        assert_eq!(answer.items[shared].kind, ItemKind::Note);
        assert_eq!(answer.items[symbol].kind, ItemKind::Symbol);
        assert_eq!(
            answer.items[shared].why.len(),
            2,
            "the note's agreement is not recorded"
        );
        assert!(
            shared < symbol,
            "a note found by two lists lost to a symbol found by one"
        );
        assert!(
            answer.items[shared].relevance > answer.items[symbol].relevance,
            "the order did not come from the score"
        );
        Ok(())
    }

    /// Kind does not order the answer: a first-place symbol outranks a
    /// third-place note. Sorting by kind would put the note first and red this.
    #[test]
    fn fusion_ordering_is_not_by_kind() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-kind-order")?;
        let mut batch = world.batch()?;
        world.file(&mut batch, "src/quasar.rs")?;
        world.symbol(&mut batch, "src/quasar.rs", "Quasar::open", 3)?;
        World::note(&mut batch, "public/a.md", "A", "quasar quasar quasar", &[])?;
        World::note(&mut batch, "public/b.md", "B", "quasar quasar filler", &[])?;
        World::note(&mut batch, "public/c.md", "C", "quasar filler filler", &[])?;
        world.graph.write(&batch)?;

        let answer = explain(
            &world.graph,
            world.root(),
            "quasar",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let symbol = position(&answer, "core:src/quasar.rs#Quasar::open")
            .ok_or("the symbol is not in the answer")?;
        let quiet =
            position(&answer, "note:public/c.md").ok_or("the third note is not in the answer")?;
        assert_eq!(answer.items[symbol].kind, ItemKind::Symbol);
        assert_eq!(answer.items[quiet].kind, ItemKind::Note);
        assert!(
            symbol < quiet,
            "a first-place symbol ranked below a third-place note: the kind decided the order"
        );
        Ok(())
    }

    /// The item's coverage sentence: a fresh note outranks a stale one of
    /// equal relevance, the reason is recorded, and flipping the status is what
    /// flips the order.
    #[test]
    fn fusion_freshness_changes_the_order_at_equal_relevance() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-freshness")?;
        let mut batch = world.batch()?;
        World::note(&mut batch, "public/alpha.md", "Alpha", "zephyr", &[])?;
        World::note(
            &mut batch,
            "public/beta.md",
            "Beta",
            "quiet",
            &["category/zephyr"],
        )?;
        World::claim(
            &mut batch,
            "public/alpha.md",
            "path:src/alpha.rs",
            CoverageStatus::Fresh,
        )?;
        World::claim(
            &mut batch,
            "public/beta.md",
            "path:src/beta.rs",
            CoverageStatus::Stale,
        )?;
        world.graph.write(&batch)?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let alpha =
            position(&answer, "note:public/alpha.md").ok_or("alpha is not in the answer")?;
        let beta = position(&answer, "note:public/beta.md").ok_or("beta is not in the answer")?;
        assert_eq!(
            answer.items[alpha].relevance, answer.items[beta].relevance,
            "the two notes are not equally relevant"
        );
        assert!(
            alpha < beta,
            "a fresh note lost to a stale one of equal relevance"
        );
        let stale = &answer.items[beta];
        assert_eq!(stale.freshness, Freshness::Stale(StaleReason::CodeMoved));
        assert_eq!(stale.score, stale.relevance * STALE_WEIGHT);
        let reason = stale.explain();
        assert!(
            reason.contains("stale:code-moved"),
            "the freshness is not in the explanation: {reason}"
        );
        assert!(
            reason.contains("path:src/beta.rs"),
            "the explanation does not name the claim: {reason}"
        );

        // The same notes, the same relevance, the other status.
        let mut batch = Snapshot::new();
        World::claim(
            &mut batch,
            "public/alpha.md",
            "path:src/alpha.rs",
            CoverageStatus::Stale,
        )?;
        World::claim(
            &mut batch,
            "public/beta.md",
            "path:src/beta.rs",
            CoverageStatus::Fresh,
        )?;
        world.graph.write(&batch)?;
        let flipped = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let alpha = position(&flipped, "note:public/alpha.md").ok_or("alpha left the answer")?;
        let beta = position(&flipped, "note:public/beta.md").ok_or("beta left the answer")?;
        assert_eq!(
            flipped.items[alpha].relevance, flipped.items[beta].relevance,
            "the flip changed the relevance"
        );
        assert!(
            beta < alpha,
            "the coverage status did not decide the order at equal relevance"
        );
        assert_eq!(
            flipped.items[alpha].freshness,
            Freshness::Stale(StaleReason::CodeMoved)
        );
        Ok(())
    }

    /// A fresh note beats an uncovered one at equal relevance.
    ///
    /// The two notes are each found by one list at rank one, so their
    /// relevance is equal. The uncovered note's id sorts *before* the fresh
    /// one's, so deleting the freshness tie-break - or reversing `Freshness`'s
    /// `Ord` - puts the uncovered note first and reddens here. The existing
    /// fresh-versus-stale test cannot see this ordering.
    #[test]
    fn fusion_freshness_beats_uncovered_at_equal_relevance() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-fresh-uncovered")?;
        let mut batch = world.batch()?;
        World::note(&mut batch, "public/zzz-fresh.md", "Fresh", "zephyr", &[])?;
        World::note(
            &mut batch,
            "public/aaa-uncovered.md",
            "Uncovered",
            "quiet",
            &["category/zephyr"],
        )?;
        World::claim(
            &mut batch,
            "public/zzz-fresh.md",
            "path:src/fresh.rs",
            CoverageStatus::Fresh,
        )?;
        world.graph.write(&batch)?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let fresh = position(&answer, "note:public/zzz-fresh.md")
            .ok_or("the fresh note is not in the answer")?;
        let uncovered = position(&answer, "note:public/aaa-uncovered.md")
            .ok_or("the uncovered note is not in the answer")?;
        assert_eq!(
            answer.items[fresh].relevance, answer.items[uncovered].relevance,
            "the two notes are not equally relevant"
        );
        assert_eq!(answer.items[fresh].freshness, Freshness::Fresh);
        assert_eq!(answer.items[uncovered].freshness, Freshness::Uncovered);
        println!(
            "fresh at {fresh}, uncovered at {uncovered}: {:?}",
            answer
                .items
                .iter()
                .map(|item| (item.id.as_str(), item.freshness.tag()))
                .collect::<Vec<_>>()
        );
        assert!(
            fresh < uncovered,
            "an uncovered note beat a fresh one at equal relevance, and its id sorts first"
        );
        Ok(())
    }

    /// The discount is not decoration: a stale note found by two lists loses to
    /// a fresh item found by one. Without the half, the stale note's extra
    /// agreement would win, so this reddens if coverage stops participating.
    #[test]
    fn fusion_a_stale_note_with_twice_the_agreement_loses_to_a_fresh_one()
    -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-coverage-effect")?;
        let mut batch = world.batch()?;
        // The stale note is found by two lists: the note search and a label.
        World::note(
            &mut batch,
            "public/solo.md",
            "Solo",
            "zephyr",
            &["category/zephyr"],
        )?;
        // The fresh item is found by one: a section of a note the search misses.
        World::note(&mut batch, "public/page.md", "Page", "quiet", &[])?;
        World::claim(
            &mut batch,
            "public/solo.md",
            "path:src/solo.rs",
            CoverageStatus::Stale,
        )?;
        World::claim(
            &mut batch,
            "public/page.md",
            "path:src/page.rs",
            CoverageStatus::Fresh,
        )?;
        world.graph.write(&batch)?;
        world.vault(
            "public/solo.md",
            "---\ntitle: Solo\nvisibility: public\n---\n\n# Solo\n\nzephyr.\n",
        )?;
        world.vault(
            "public/page.md",
            "---\ntitle: Page\nvisibility: public\n---\n\n# Page\n\n## Zephyr\n\nnothing.\n",
        )?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let stale = position(&answer, "note:public/solo.md")
            .ok_or("the stale note is not in the answer")?;
        let fresh = position(&answer, "note:public/page.md#zephyr")
            .ok_or("the fresh section is not in the answer")?;
        assert_eq!(
            answer.items[stale].relevance,
            2.0 * weight(1),
            "the stale note was not twice as relevant"
        );
        assert_eq!(answer.items[fresh].relevance, weight(1));
        assert_eq!(
            answer.items[stale].score, answer.items[fresh].score,
            "the half did not make two agreements equal one"
        );
        assert!(
            fresh < stale,
            "the stale note's extra agreement won, so coverage did not participate"
        );
        Ok(())
    }

    /// The section pool counts only the headings that may answer. Two are
    /// refused by visibility and two by document status; the admitted page
    /// still fills all `SECTION_POOL` slots. Filtering after the cap would
    /// return sixteen and this would red.
    #[test]
    fn fusion_the_section_pool_counts_only_admitted_headings() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-section-pool")?;
        let mut batch = world.batch()?;
        World::note(
            &mut batch,
            "public/aaa-proposed.md",
            "Proposed",
            "quiet",
            &["audience/public", "doc_status/proposed"],
        )?;
        World::note(
            &mut batch,
            "public/zzz-admitted.md",
            "Admitted",
            "quiet",
            &["audience/public", "doc_status/accepted"],
        )?;
        world.graph.write(&batch)?;
        world.vault(
            "internal/refused.md",
            "---\ntitle: Refused\nvisibility: internal\n---\n\n# Refused\n\n\
             ## Zephyr one\n\ninternal.\n\n## Zephyr two\n\ninternal.\n",
        )?;
        world.vault("public/aaa-proposed.md", &heading_page("Proposed", 2))?;
        world.vault(
            "public/zzz-admitted.md",
            &heading_page("Admitted", SECTION_POOL),
        )?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new()
                .audience(Audience::Public)
                .doc_status("accepted"),
            Budget::new(100_000),
        )?;
        let sections: Vec<&FusedItem> = answer
            .items
            .iter()
            .filter(|item| item.anchor.is_some())
            .collect();
        assert_eq!(
            sections.len(),
            SECTION_POOL,
            "the pool counted headings that may not answer, so {} slots were lost",
            SECTION_POOL - sections.len()
        );
        for item in &answer.items {
            assert!(
                !matches!(
                    item.path.as_str(),
                    "internal/refused.md" | "public/aaa-proposed.md"
                ),
                "{} answered a query it was refused",
                item.id
            );
        }
        Ok(())
    }

    /// The section leg applies the graph's AND rule: a heading carrying one of
    /// two query words answers nothing, and a heading carrying both answers.
    /// The old leg counted any matching word, so `alpha only` would have been
    /// returned for `alpha beta`.
    #[test]
    fn fusion_the_section_leg_requires_every_query_word() -> Result<(), Box<dyn Error>> {
        let world = World::new("fusion-section-and")?;
        world.vault(
            "public/partial.md",
            "---\ntitle: Partial\nvisibility: public\n---\n\n# Partial\n\n\
             ## Alpha only\n\none word.\n",
        )?;
        world.vault(
            "public/whole.md",
            "---\ntitle: Whole\nvisibility: public\n---\n\n# Whole\n\n\
             ## Alpha beta\n\nboth words.\n",
        )?;

        let answer = explain(
            &world.graph,
            world.root(),
            "alpha beta",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert!(
            position(&answer, "note:public/partial.md#alpha-only").is_none(),
            "a heading carrying one of two words answered"
        );
        assert!(
            position(&answer, "note:public/whole.md#alpha-beta").is_some(),
            "a heading carrying both words was refused"
        );
        Ok(())
    }

    /// The reviewer's counterexample: a heading sharing only the stop word
    /// `the` with the item's sentence is not an answer to it. Folding drops
    /// `the` and `explain` before either leg reads the query, and the section
    /// leg then finds no word it must carry.
    #[test]
    fn fusion_a_stop_word_does_not_make_an_unrelated_heading_match() -> Result<(), Box<dyn Error>> {
        let world = World::new("fusion-stop-heading")?;
        world.vault(
            "public/widget.md",
            "---\ntitle: Widget\nvisibility: public\n---\n\n# Widget\n\n\
             ## The widget\n\nnothing about a kernel.\n",
        )?;

        let answer = explain(
            &world.graph,
            world.root(),
            "explain the kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert!(
            answer.items.is_empty(),
            "an unrelated section answered the sentence: {:?}",
            answer
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>()
        );
        Ok(())
    }

    /// A real word that starts with a stop word is not a stop word.
    ///
    /// The three words the item names are folded as themselves and found. The
    /// filter is exact membership, so `thesis` survives `the`, `island`
    /// survives `is`, and `doeskin` survives `does`. Changing the filter to
    /// `starts_with` folds every one of them to nothing, `explain` returns an
    /// empty answer, and this reddens.
    #[test]
    fn fusion_a_stop_word_prefix_is_not_a_stop_word() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-stop-prefix")?;
        let mut batch = world.batch()?;
        let pages = [
            ("public/thesis.md", "Thesis", "a thesis about a boundary"),
            ("public/island.md", "Island", "an island in the graph"),
            ("public/doeskin.md", "Doeskin", "doeskin gloves"),
        ];
        for (path, title, body) in pages {
            World::note(&mut batch, path, title, body, &[])?;
        }
        world.graph.write(&batch)?;
        for (path, title, body) in pages {
            world.vault(
                path,
                &format!("---\ntitle: {title}\nvisibility: public\n---\n\n# {title}\n\n{body}\n"),
            )?;
        }

        for (path, title, _body) in pages {
            let query = title.to_lowercase();
            let answer = explain(
                &world.graph,
                world.root(),
                &format!("explain {query}"),
                &Scope::new(),
                Budget::new(100_000),
            )?;
            println!(
                "`{query}` found {path}: {:?}",
                answer
                    .items
                    .iter()
                    .map(|item| item.id.as_str())
                    .collect::<Vec<_>>()
            );
            assert!(
                answer.items.iter().any(|item| item.path == path),
                "`{query}` did not find {path}: {:?}",
                answer
                    .items
                    .iter()
                    .map(|item| item.id.as_str())
                    .collect::<Vec<_>>()
            );
        }
        Ok(())
    }

    /// The section leg and K3.8's note leg split a query the same way. The
    /// two `tokens_of` copies are identical today, so this drives one joined
    /// word through both: the note leg reads `open store` from the graph, the
    /// section leg finds `Open store`, and neither may answer while the other
    /// is silent. It is the pin the module doc names.
    #[test]
    fn fusion_section_matching_agrees_with_the_note_leg() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-parity")?;
        let mut batch = world.batch()?;
        World::note(
            &mut batch,
            "public/compound.md",
            "Compound",
            "the open store",
            &[],
        )?;
        world.graph.write(&batch)?;
        world.vault(
            "public/compound.md",
            "---\ntitle: Compound\nvisibility: public\n---\n\n# Compound\n\n\
             ## Open store\n\nbody.\n",
        )?;

        let notes = context::context_for_task(
            &world.graph,
            world.root(),
            "open_store",
            &Filters::new(),
            Budget::new(100_000),
        )?;
        assert!(
            notes
                .items
                .iter()
                .any(|item| item.id == "note:public/compound.md"),
            "the note leg did not split open_store into open and store"
        );
        let fused = explain(
            &world.graph,
            world.root(),
            "open_store",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert!(
            position(&fused, "note:public/compound.md#open-store").is_some(),
            "the section leg did not split open_store into open and store"
        );
        Ok(())
    }

    /// Visibility is a pre-filter on the new leg too: a public query sees a
    /// public section and never an internal one, and an internal query sees
    /// both.
    #[test]
    fn fusion_a_public_query_never_returns_an_internal_section() -> Result<(), Box<dyn Error>> {
        let world = World::new("fusion-visibility")?;
        world.vault(
            "internal/secret.md",
            "---\ntitle: Secret\nvisibility: internal\n---\n\n# Secret\n\n\
             ## Zephyr protocol\n\ninternal only.\n",
        )?;
        world.vault(
            "public/guide.md",
            "---\ntitle: Guide\nvisibility: public\n---\n\n# Guide\n\n\
             ## Zephyr usage\n\npublic.\n",
        )?;

        let public = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new().audience(Audience::Public),
            Budget::new(100_000),
        )?;
        assert!(
            public
                .items
                .iter()
                .all(|item| item.path != "internal/secret.md"),
            "a public query returned an internal section"
        );
        assert!(
            position(&public, "note:public/guide.md#zephyr-usage").is_some(),
            "the public section was filtered out too"
        );

        let internal = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert!(
            position(&internal, "note:internal/secret.md#zephyr-protocol").is_some(),
            "an internal query lost its own section"
        );
        Ok(())
    }

    /// A note cannot declare its own freshness. The only source is the compiled
    /// claim, and a stale claim makes the note stale whatever the prose says.
    #[test]
    fn fusion_coverage_cannot_be_spoofed_by_a_note() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-spoof")?;
        let mut batch = world.batch()?;
        World::note(
            &mut batch,
            "public/claims.md",
            "Claims",
            "quiet",
            &["audience/public"],
        )?;
        world.graph.write(&batch)?;
        world.vault(
            "public/claims.md",
            "---\ntitle: Claims\nvisibility: public\ncoverage: fresh\n\
             status: fresh\n---\n\n# Claims\n\n## Zephyr notes\n\nsay fresh, prove nothing.\n",
        )?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let item = answer
            .items
            .iter()
            .find(|item| item.id == "note:public/claims.md#zephyr-notes")
            .ok_or("the spoofing note's section is not in the answer")?;
        assert_eq!(
            item.freshness,
            Freshness::Uncovered,
            "frontmatter declared a freshness and was believed"
        );

        let mut batch = Snapshot::new();
        World::claim(
            &mut batch,
            "public/claims.md",
            "path:src/claims.rs",
            CoverageStatus::Stale,
        )?;
        world.graph.write(&batch)?;
        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let item = answer
            .items
            .iter()
            .find(|item| item.id == "note:public/claims.md#zephyr-notes")
            .ok_or("the section left the answer after a claim was compiled")?;
        assert_eq!(
            item.freshness,
            Freshness::Stale(StaleReason::CodeMoved),
            "a stale claim did not make the note stale"
        );
        Ok(())
    }

    /// A symbol claim is read by identity: the compiled status reaches the
    /// symbol item and names the claim. Deleting the `symbol` branch of
    /// `coverage_of` would leave this item Uncovered and red here.
    #[test]
    fn fusion_a_symbol_claim_marks_the_symbol() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-symbol-claim")?;
        let mut batch = world.batch()?;
        world.file(&mut batch, "src/zephyr.rs")?;
        let symbol = world.symbol(&mut batch, "src/zephyr.rs", "Zephyr::run", 3)?;
        World::note(&mut batch, "public/zephyr.md", "Zephyr", "zephyr", &[])?;
        World::symbol_claim(
            &mut batch,
            "public/zephyr.md",
            &symbol,
            "symbol:Zephyr::run",
            CoverageStatus::Stale,
        )?;
        world.graph.write(&batch)?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let item = answer
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Symbol)
            .ok_or("the symbol is not in the answer")?;
        assert_eq!(item.freshness, Freshness::Stale(StaleReason::CodeMoved));
        assert_eq!(
            item.coverage,
            vec![CoverageEvidence {
                claim: "symbol:Zephyr::run".to_owned(),
                status: CoverageStatus::Stale,
            }],
            "the symbol's claim was not read by identity"
        );
        assert!(
            item.explain().contains("symbol:Zephyr::run is stale"),
            "the explanation does not name the symbol claim: {}",
            item.explain()
        );
        Ok(())
    }

    /// A path claim reaches the code excerpt read from that file. Deleting the
    /// `Code` branch of `coverage_of` would leave the excerpt Uncovered.
    #[test]
    fn fusion_a_path_claim_marks_the_code() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-code-claim")?;
        let mut batch = world.batch()?;
        world.file(&mut batch, "src/kernel.rs")?;
        world.symbol(&mut batch, "src/kernel.rs", "Kernel::spawn", 10)?;
        World::note(&mut batch, "public/kernel.md", "The kernel", "kernel", &[])?;
        World::path_claim(
            &mut batch,
            "public/kernel.md",
            "src/kernel.rs",
            "path:src/kernel.rs",
            CoverageStatus::Fresh,
        )?;
        world.graph.write(&batch)?;
        world.source("src/kernel.rs", &kernel_source())?;

        let answer = explain(
            &world.graph,
            world.root(),
            "kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let item = answer
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Code)
            .ok_or("the excerpt is not in the answer")?;
        assert_eq!(
            item.freshness,
            Freshness::Fresh,
            "the path claim did not reach the excerpt"
        );
        assert_eq!(
            item.coverage,
            vec![CoverageEvidence {
                claim: "path:src/kernel.rs".to_owned(),
                status: CoverageStatus::Fresh,
            }]
        );
        Ok(())
    }

    /// A claim with no `coverage_state` row is unknown, not fresh: "the
    /// compiler has not reached it" is not "the hash still matches". The
    /// status is ranked down and named in the explanation.
    #[test]
    fn fusion_an_uncompiled_claim_is_unknown_not_fresh() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-unknown-claim")?;
        let mut batch = world.batch()?;
        World::note(&mut batch, "public/kernel.md", "The kernel", "kernel", &[])?;
        World::uncompiled_claim(&mut batch, "public/kernel.md", "path:src/kernel.rs")?;
        world.graph.write(&batch)?;

        let answer = explain(
            &world.graph,
            world.root(),
            "kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let item = answer
            .items
            .iter()
            .find(|item| item.id == "note:public/kernel.md")
            .ok_or("the note is not in the answer")?;
        assert_eq!(item.freshness, Freshness::Stale(StaleReason::Unknown));
        assert_eq!(
            item.coverage,
            vec![CoverageEvidence {
                claim: "path:src/kernel.rs".to_owned(),
                status: CoverageStatus::Unknown,
            }],
            "a missing state row was read as something other than unknown"
        );
        let text = item.explain();
        assert!(text.contains("stale:unknown"), "{text}");
        assert!(text.contains("path:src/kernel.rs is unknown"), "{text}");
        Ok(())
    }

    /// The rebuilt sum is K3.8's sum: with no section adding to the union, the
    /// same items carry the same number, so the ranker cannot drift into two.
    /// The note is found by two lists on purpose - a one-inclusion fixture
    /// pins `1/61` and an identity, not the sum the second ranker repeats.
    #[test]
    fn fusion_reproduces_the_context_score() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-pinned")?;
        let mut batch = world.batch()?;
        world.file(&mut batch, "src/kernel.rs")?;
        world.symbol(&mut batch, "src/kernel.rs", "Kernel::spawn", 10)?;
        World::note(
            &mut batch,
            "public/kernel.md",
            "The kernel",
            "How the kernel starts a cell.",
            &["audience/public", "category/kernel"],
        )?;
        world.graph.write(&batch)?;
        world.source("src/kernel.rs", &kernel_source())?;
        world.vault(
            "public/other.md",
            "---\ntitle: Other\nvisibility: public\n---\n\n# Other\n\n\
             ## Unrelated heading\n\nnothing here.\n",
        )?;

        let fused = explain(
            &world.graph,
            world.root(),
            "kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let reference = context::context_for_task(
            &world.graph,
            world.root(),
            "kernel",
            &Filters::new(),
            Budget::new(100_000),
        )?;
        let note = fused
            .items
            .iter()
            .find(|item| item.id == "note:public/kernel.md")
            .ok_or("the two-list note is not in the answer")?;
        assert_eq!(
            note.why.len(),
            2,
            "the pin fixture found the note by one list, so it pins a one-term sum"
        );
        assert_eq!(
            fused.items.len(),
            reference.items.len(),
            "the two fusions disagree on how many items the query has"
        );
        for (item, expected) in fused.items.iter().zip(&reference.items) {
            assert_eq!(
                item.id, expected.id,
                "the two fusions disagree on the order"
            );
            assert_eq!(
                item.relevance, expected.score,
                "the rebuilt RRF sum drifted from K3.8's on {}",
                item.id
            );
        }
        Ok(())
    }

    /// One envelope over the whole answer: the budget is spent across kinds,
    /// the cut is a prefix of the fused order, and `used` is the sum of what
    /// was returned. Four sub-budgets would make all three false.
    #[test]
    fn fusion_budget_is_shared_across_kinds() -> Result<(), Box<dyn Error>> {
        let world = kernel_world("fusion-budget")?;
        let full = explain(
            &world.graph,
            world.root(),
            "kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert!(
            full.items.len() >= 3,
            "the fixture is too small to see a cut"
        );

        let budget = Budget::new(full.envelope.used - 1);
        let cut = explain(&world.graph, world.root(), "kernel", &Scope::new(), budget)?;
        assert_eq!(cut.envelope.budget, budget.tokens());
        assert_eq!(
            cut.envelope.used,
            cut.items.iter().map(|item| item.tokens).sum::<usize>(),
            "the envelope's used is not the sum of the returned items"
        );
        assert!(cut.envelope.truncated, "the cut was not reported");
        assert_eq!(
            cut.envelope.returned,
            full.envelope.returned - 1,
            "the budget did not cut exactly the last item"
        );
        let seen: Vec<&str> = cut.items.iter().map(|item| item.id.as_str()).collect();
        let expected: Vec<&str> = full
            .items
            .iter()
            .take(cut.items.len())
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(seen, expected, "the budget did not take a prefix");
        let kinds: BTreeSet<&str> = cut.items.iter().map(|item| item.kind.tag()).collect();
        assert!(
            kinds.len() >= 2,
            "the cut left fewer than two kinds, so it proves nothing about sharing"
        );
        Ok(())
    }

    /// A section result is an address a model can open: the id's anchor is the
    /// vault's own slug, and it resolves back to the heading it names.
    #[test]
    fn fusion_a_section_hit_names_an_address_that_resolves() -> Result<(), Box<dyn Error>> {
        let world = kernel_world("fusion-address")?;
        let answer = explain(
            &world.graph,
            world.root(),
            "kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let section = answer
            .items
            .iter()
            .find(|item| item.anchor.is_some())
            .ok_or("the answer holds no section")?;
        let address = section
            .id
            .strip_prefix("note:")
            .ok_or("a section id is not a note address")?;
        let address = crate::replen_vault::SectionRef::parse(address)?;
        let vault = Vault::discover(world.root())?;
        let index = NoteIndex::build(&vault)?;
        let heading = index
            .section(&address)
            .ok_or("the section's address does not resolve to a heading")?;
        assert_eq!(Some(heading.text.clone()), section.title);
        Ok(())
    }

    /// A note that claims one of this workspace's symbols still answers a
    /// section.
    ///
    /// The default vault vocabulary knows no projects and would refuse the
    /// claim as a third-party symbol, failing the whole fused answer over one
    /// note. The section leg builds its index against the graph's project
    /// list, which is the same statement `notes_for_symbol` makes.
    #[test]
    fn fusion_a_note_claiming_a_hosted_symbol_still_answers() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-claimed-section")?;
        let batch = world.batch()?;
        world.graph.write(&batch)?;
        world.vault(
            "public/claimed.md",
            "---\ntitle: Claimed\nvisibility: public\nclaims:\n  - \"core::Zephyr::run\"\n---\n\n\
             # Claimed\n\n## Zephyr lifecycle\n\nbody.\n",
        )?;

        let answer = explain(
            &world.graph,
            world.root(),
            "zephyr",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert!(
            position(&answer, "note:public/claimed.md#zephyr-lifecycle").is_some(),
            "a note claiming a hosted symbol failed the section leg: {:?}",
            answer
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>()
        );
        Ok(())
    }

    /// The section leg's vocabulary is the workspace's registry, so the term
    /// the vault projects a note's audience onto is declared, not proposed.
    ///
    /// K3.12c writes `audience/public`, `audience/workspace` and
    /// `audience/private` from a note's visibility. The vocabulary the section
    /// leg indexes with has to be the same `labels.toml` under the marker the vault's writer
    /// read: built without it, every one of those names is a proposal, and a
    /// query over the declared vocabulary cannot see a note's audience as one
    /// of its terms. Restoring the registry-less builder reddens every status
    /// assertion below.
    #[test]
    fn fusion_vocabulary_reads_the_workspace_registry() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-registry")?;
        let batch = world.batch()?;
        world.graph.write(&batch)?;
        world.dir.write(
            &format!("{WORKSPACE_MARKER}/labels.toml"),
            &shipped_labels(),
        )?;
        for (path, source) in [
            (
                "public/guide.md",
                "---\ntitle: Guide\nvisibility: public\n---\n\n# Guide\n",
            ),
            (
                "internal/notes.md",
                "---\ntitle: Notes\nvisibility: internal\n---\n\n# Notes\n",
            ),
            (
                "_meta/index.md",
                "---\ntitle: Index\nvisibility: meta\n---\n\n# Index\n",
            ),
        ] {
            world.vault(path, source)?;
        }

        let reader = queries::reader(world.root())?;
        let vocabulary = vocabulary_in(&reader, world.root())?;

        // Both halves are here: the projects the graph hosts, and the terms the
        // registry declares.
        assert!(
            vocabulary.projects().any(|project| project == "core"),
            "the graph's projects left the vocabulary"
        );
        for term in ["audience/public", "audience/workspace", "audience/private"] {
            let claim = vocabulary.claim(term);
            assert!(
                claim.is_canonical(),
                "{term} is {claim}, not the declared term the vault projects"
            );
        }

        // The vault projects each visibility onto the registry's term, with
        // this vocabulary and no other.
        let vault = Vault::discover(world.root())?;
        let index = NoteIndex::build_in(&vault, &vocabulary)?;
        for (address, expected) in [
            ("public/guide.md", "audience/public"),
            ("internal/notes.md", "audience/workspace"),
            ("_meta/index.md", "audience/private"),
        ] {
            let path = crate::replen_vault::NotePath::parse(address)?;
            let note = index
                .note(&path)
                .ok_or_else(|| format!("{address} is not indexed"))?;
            assert!(
                note.labels().iter().any(|label| label == expected),
                "{address} does not carry {expected}: {:?}",
                note.labels()
            );
        }
        Ok(())
    }

    /// The same query twice is the same answer, scores included.
    #[test]
    fn fusion_a_query_is_replayable() -> Result<(), Box<dyn Error>> {
        let world = kernel_world("fusion-replay")?;
        let first = explain(
            &world.graph,
            world.root(),
            "kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        let second = explain(
            &world.graph,
            world.root(),
            "kernel",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert_eq!(first.items.len(), second.items.len());
        for (left, right) in first.items.iter().zip(&second.items) {
            assert_eq!(left.id, right.id);
            assert_eq!(
                left.score.to_bits(),
                right.score.to_bits(),
                "a score is not bit-stable across a replay"
            );
            assert_eq!(left.freshness, right.freshness);
        }
        assert_eq!(first.envelope, second.envelope);
        Ok(())
    }

    /// The cost of a closed list: a note whose title is a listed word cannot
    /// be found by that word.
    ///
    /// `does` is dropped before either leg reads the query, so the fold is
    /// empty and the answer is empty *however* relevant the note is. The
    /// `STOP_WORDS` documentation states this cost; this pins the answer so a
    /// future reader does not file it as a bug and "fix" it by removing the
    /// word from the list without measuring the sentence it was there for.
    #[test]
    fn fusion_a_note_titled_with_a_stop_word_is_not_found_by_it() -> Result<(), Box<dyn Error>> {
        let mut world = World::new("fusion-stop-title")?;
        let mut batch = world.batch()?;
        World::note(&mut batch, "public/does.md", "Does", "The does verb.", &[])?;
        world.graph.write(&batch)?;
        world.vault(
            "public/does.md",
            "---\ntitle: Does\nvisibility: public\n---\n\n# Does\n\n## The does verb\n\nA verb.\n",
        )?;

        let answer = explain(
            &world.graph,
            world.root(),
            "does",
            &Scope::new(),
            Budget::new(100_000),
        )?;
        assert!(
            answer.items.is_empty(),
            "a note titled `Does` answered `explain(\"does\")`: {:?}",
            answer
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>()
        );
        Ok(())
    }

    /// A query with no word answers nothing rather than everything, including
    /// a sentence made only of the words that ask rather than name.
    #[test]
    fn fusion_a_query_with_no_word_answers_nothing() -> Result<(), Box<dyn Error>> {
        let world = kernel_world("fusion-empty")?;
        for query in ["  --  ", "explain the a an of how what does is"] {
            let answer = explain(
                &world.graph,
                world.root(),
                query,
                &Scope::new(),
                Budget::new(1_000),
            )?;
            assert!(answer.items.is_empty(), "{query:?} answered");
            assert_eq!(answer.envelope.total, 0);
            assert_eq!(answer.envelope.returned, 0);
            assert_eq!(answer.envelope.used, 0);
            assert!(!answer.envelope.truncated);
        }
        Ok(())
    }
}
