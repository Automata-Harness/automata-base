//! Retrieval over the corpus index: ranked, bounded, and carrying provenance
//! (X7.9c).
//!
//! # What this is
//!
//! [`retrieve`] answers a query from the corpus `corpus.json` under the marker declares. It
//! reads the store [`crate::replen_knowledge::absorb_index`] built - through
//! [`CorpusIndex::load`], the one path that refuses a linked store and another
//! revision - and the documents [`crate::replen_knowledge::absorb_corpus`] parsed, ranks the
//! sections the query's words reach, and returns the best of them inside a
//! token budget. Every [`Excerpt`] carries its [`DocumentProvenance`]: the
//! path, the anchor, the anchor's line and the content hash.
//!
//! # Where the words come from, and what the store contributes
//!
//! The store does not carry a section's body, on purpose: it is a map from an
//! answer to the place it came from, and a copy of the text inside it would be
//! a second copy a rebuild has to keep in agreement for no gain (X7.9b). So the
//! words are read from the source, through [`Corpus::read`], exactly as
//! [`crate::replen_knowledge::context::context_for_task`] reads its code excerpts from the
//! workspace at query time. What the store contributes is the *place*: a hit's
//! anchor and line are the ones the store recorded, and a hit whose bytes or
//! whose section the store does not hold is marked [`Excerpt::stale`] instead
//! of being served as if the index had seen it.
//!
//! The store is read through [`CorpusIndex::load`] and never by opening its
//! file here. `store_path` resolves the store's directory to prove containment
//! and then acts on the unresolved path, so a link swapped in between the two
//! acts is a window this module would reopen by reading the file itself; going
//! through `load` keeps the link refusal and the revision guard on the one
//! path that has them.
//!
//! # The ranking rule
//!
//! Two decisions, and both are stated as rules rather than tuned constants:
//!
//! **Coverage is the tier.** A section's coverage is how many distinct query
//! terms it carries, as a word that starts with the term - so `retriev` finds
//! `retrieval`, which is the prefix rule the graph's own search uses. A term
//! counts wherever it appears in the section's heading, its document's path and
//! anchor, or its body. The best coverage present wins and every section below
//! it is dropped before any rank is assigned: a query of two words is answered
//! by the sections that carry both, and the sections that carry one are the
//! noise a precision floor measures. [`crate::replen_knowledge::context::context_for_task`]
//! applies the same cut to symbols for the same reason, and the two cannot
//! disagree about what a tier is. What the cut removed is counted in
//! [`Answer::filtered`], never silently discarded.
//!
//! **Within a tier the order is a score and then a place.** A term in the
//! section's heading weighs more than one in its path or anchor, which weighs
//! more than one in its body, and the body's count is capped so that a long
//! section cannot outrank a titled one by repeating a word. Ties are broken by
//! path, then line, then anchor, so the order is total and two runs over one
//! corpus answer in one order.
//!
//! **An id-shaped query is a lookup.** `path` or `path#anchor` is resolved
//! against the corpus and answered first with [`ID_SCORE`], so the answer says
//! the caller named the document rather than that a term count happened to
//! agree.
//!
//! **A document's surplus sections are demoted, not dropped.** A decision
//! record repeats its title in every heading, so without a cap the top of a
//! result list is one record ten times. The first
//! [`MAX_SECTIONS_PER_DOCUMENT`] sections of a document keep their rank and the
//! rest move behind everything else in their existing order; nothing is
//! discarded by this rule, and the budget below is what decides whether the
//! demoted ones are returned.
//!
//! # The budget says what it dropped
//!
//! A result set is bounded in estimated tokens, and the bound is a *prefix* of
//! the ranking: the first excerpt that does not fit ends the answer, because a
//! list with a hole in it is an order a reader cannot trust. What the cut
//! removed is named, by id, in [`Answer::dropped`], and [`Answer::truncated`]
//! answers whether there was a cut at all. A budget that silently truncates is
//! the defect this module exists to avoid, so the three ways a candidate can
//! fail to be in the answer are each counted and each has a reason:
//! [`Answer::filtered`] is the coverage tier, [`Answer::merged`] is the same
//! bytes already answered under another id, and [`Answer::dropped`] is the
//! budget.
//!
//! # What the reference's units do, and which are ranking aids
//!
//! `knowledge-mcp`'s retrieval is four modules, and they are not the same kind
//! of thing:
//!
//! - `src/retrieve.rs` is the behaviour: a candidate list per signal (an
//!   id-shaped lookup, BM25 over FTS5, and a vector list when a model is
//!   present), fused by reciprocal rank fusion, expanded one hop along the
//!   document graph, ordered by the fused rank and then by path and line, with
//!   a per-document cap on how many sections one document may contribute
//!   (`diversify`), a section grouping (`group_by_document`), typed filters,
//!   and a token budget applied by `src/pack.rs`. **Taken here**: the ranked
//!   section result with its provenance and a total order, the id-shaped
//!   lookup ranked first, the per-document cap, and a budget that reports what
//!   it cut. **Not taken**: BM25/FTS5 (this store has no text and no index
//!   engine), vectors (no model, and no embedding is declared), reciprocal rank
//!   fusion (this slice ranks one list, not several - fusion across signals is
//!   [`crate::replen_knowledge::context::context_for_task`]'s job over the code graph), the graph
//!   expansion (X7.9d's edges), and the facet filters (a corpus declaration
//!   here has kinds, not statuses or dates).
//! - `src/pattern.rs` is a **ranking aid**: a third candidate list built by
//!   matching a literal pattern derived from the query against the indexed
//!   section text, added so a query that names a string finds it even when BM25
//!   would not rank it. It changes no answer's shape - only which sections are
//!   candidates - and it is not taken: the store here carries no section text
//!   for a pattern to scan, and the engine it pulls in (`grep-regex`) is a
//!   dependency this slice has no need for.
//! - `src/synonyms.rs` is a **ranking aid**: it expands a query term through
//!   alias pages found in the corpus, and emits a second, lower-weighted
//!   candidate list from the expansion. It raises recall by changing the query,
//!   and it is not taken: an alias page is a corpus feature `corpus.json` under the marker
//!   does not declare, and a synonym table is a vocabulary this tree has not
//!   agreed to keep.
//! - `src/suggest.rs` is neither behaviour nor a ranking aid: when a query is
//!   thin it offers "did you mean" terms drawn from the index's own vocabulary
//!   (record ids, paths, symbol names, kinds). It is a presentation of what the
//!   index already holds, it ranks nothing, and it is not taken - the
//!   vocabulary it reads is the reference's index's (record ids, paths, symbol
//!   names, kinds), and this slice answers documents.
//!
//! # The golden set measures the other retrieval, and this module says so
//!
//! `fixtures/golden/` is thirteen committed questions whose expected answers
//! are **symbol keys** (`project:path#qualified-name`), measured by
//! `scripts/gates/retrieval.sh` through
//! [`crate::replen_knowledge::context::context_for_task`] over a code graph. This module's unit
//! is a document section, so it cannot answer a symbol key: a mention and a
//! definition are one document here, and the difference between them is what
//! the code graph knows and a document index does not. The test suite runs the
//! thirteen committed questions through *this* retrieval over the committed
//! golden corpus and records what it measures at document granularity - every
//! expected answer's document is found - rather than substituting a fixture for
//! the measurement. The symbol-level floors stay where `H8.2` pinned them and
//! are the fusion's to meet; where this retrieval measures below one at
//! document granularity, the test says so in its digest instead of lowering a
//! number.
//!
//! # A pure core
//!
//! [`search`] touches nothing: no filesystem, no clock, no network, no model.
//! [`retrieve`] is the one function here that reads the tree, and it only
//! reads.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use crate::replen_knowledge::absorb_corpus::{
    Corpus, CorpusDeclaration, CorpusDefect, CorpusDocument, DocKind, DocumentProvenance, Section,
};
use crate::replen_knowledge::absorb_index::{CorpusIndex, IndexDefect};
use crate::replen_knowledge::context::Budget;

/// The budget [`retrieve`] is given when a caller does not choose one.
///
/// The reference defaults to 4,000 estimated tokens for excerpts it has already
/// packed; an answer here carries whole section bodies, so the default is twice
/// that - a little more than one long decision record costs, which holds the
/// record that was asked for and its neighbours rather than the whole corpus.
pub const DEFAULT_BUDGET: usize = 8_000;

/// The most distinct terms one query contributes.
///
/// A bound rather than a tuning: the coverage tier compares one count per
/// term, and a query longer than this is a paragraph somebody pasted, whose
/// extra words would only raise the tier no section reaches.
pub const MAX_TERMS: usize = 8;

/// How many sections one document may contribute before the rest are demoted.
///
/// The reference's number, for the reference's reason: a record repeats its
/// title in every heading, and without a cap the top of a list is one record
/// ten times, which spends the budget on one document and hides the others.
pub const MAX_SECTIONS_PER_DOCUMENT: usize = 2;

/// The score an id-shaped query's answer carries, so it outranks every match.
///
/// A lookup is not a guess: the caller named the document, and no term score
/// may outrank the thing that was asked for. It is the same ordering the
/// reference's `ID_SCORE` gives its lookup.
pub const ID_SCORE: u64 = 1_000_000_000;

/// What one coverage tier is worth, in the score.
const TERM_SCORE: u64 = 1_000_000;

/// What one query term in a section's heading is worth.
const HEADING_SCORE: u64 = 1_000;

/// What one query term in a section's path or anchor is worth.
const PLACE_SCORE: u64 = 100;

/// The most body occurrences one section may be credited for.
///
/// A section that says a word two hundred times is not two hundred times as
/// relevant; the cap keeps length from outranking a heading.
const BODY_CAP: u64 = 99;

/// One section of a document, as the retrieval answers it.
///
/// The excerpt carries the body because a caller asked for one - a citation
/// without the text is a pointer to a file, and reading the file is what the
/// retrieval exists to spare. The provenance says which bytes the text came
/// from, so an answer can be checked against the source it claims.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Excerpt {
    /// The stable id of the section: `<path>#<anchor>`, or the bare path for a
    /// preamble.
    pub id: String,
    /// The kind the root that declared the document gave it.
    pub kind: DocKind,
    /// The heading text, empty for a preamble.
    pub heading: String,
    /// Where the text came from: the path, the anchor, the line and the hash.
    pub provenance: DocumentProvenance,
    /// The section's rank in the answer, 1-based.
    pub rank: usize,
    /// The score the rank was decided by. Comparable within one answer only.
    pub score: u64,
    /// What the excerpt costs against the answer's budget, in estimated tokens.
    pub tokens: usize,
    /// Whether the store does not hold this section's bytes or its place.
    ///
    /// A stale excerpt is answered from the source's current bytes, and the
    /// flag is the index saying it is behind: the rebuild the crate's refusals
    /// name is what clears it. A caller may serve a stale excerpt and say so;
    /// serving one without the flag would be the provenance lie this module
    /// exists to prevent.
    pub stale: bool,
    /// The section's body, heading excluded.
    pub text: String,
}

/// One answer: the excerpts the budget admits, and what it did not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    /// The query, as the caller wrote it.
    pub query: String,
    /// The revision the store recorded, or `""` when it recorded none.
    pub revision: String,
    /// The excerpts, best first.
    pub excerpts: Vec<Excerpt>,
    /// The token budget the answer was selected against.
    pub budget: usize,
    /// The estimated tokens the returned excerpts cost.
    pub used: usize,
    /// How many excerpts the ranking produced after the tier cut and the
    /// duplicate merge: exactly `excerpts.len() + dropped.len()`.
    pub total: usize,
    /// How many candidates the coverage tier dropped before ranking.
    pub filtered: usize,
    /// How many candidates named a section a better-ranked candidate already
    /// answered.
    ///
    /// The index keys a document by its content hash, so a file reached through
    /// two roots is one document with two names (X7.9b). The answer keeps the
    /// best-ranked name and counts the other, rather than answering twice for
    /// one section of one file.
    pub merged: usize,
    /// The ids the budget cut, in rank order.
    pub dropped: Vec<String>,
}

impl Answer {
    /// Whether the budget cut the ranking.
    #[must_use]
    pub const fn truncated(&self) -> bool {
        !self.dropped.is_empty()
    }

    /// One line a log or a test prints: what was returned, what was cut, why.
    ///
    /// The counts are the answer's own, not a re-derivation, so a digest cannot
    /// disagree with the answer it describes.
    #[must_use]
    pub fn digest(&self) -> String {
        format!(
            "retrieval `{}`: {} of {} excerpts, {} of {} tokens, dropped {} filtered {} merged {}",
            self.query,
            self.excerpts.len(),
            self.total,
            self.used,
            self.budget,
            self.dropped.len(),
            self.filtered,
            self.merged
        )
    }
}

/// Why a retrieval could not answer.
///
/// Both halves are the layers below, and both are named rather than folded into
/// "invalid input": an index refusal is the store's to fix (build it, rebuild
/// it, remove the link) and a corpus refusal is the tree's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetrievalDefect {
    /// The store could not be loaded.
    Index(IndexDefect),
    /// The corpus could not be read.
    Corpus(CorpusDefect),
}

impl RetrievalDefect {
    /// The code this refusal carries, from the closed set in `docs/errors.md`.
    ///
    /// Borrowed from the layer that refused, so a retrieval cannot invent a
    /// code of its own for a condition that already has one.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Index(defect) => defect.code(),
            Self::Corpus(defect) => defect.code(),
        }
    }
}

impl From<IndexDefect> for RetrievalDefect {
    fn from(defect: IndexDefect) -> Self {
        Self::Index(defect)
    }
}

impl From<CorpusDefect> for RetrievalDefect {
    fn from(defect: CorpusDefect) -> Self {
        Self::Corpus(defect)
    }
}

impl fmt::Display for RetrievalDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Index(defect) => defect.fmt(formatter),
            Self::Corpus(defect) => defect.fmt(formatter),
        }
    }
}

impl std::error::Error for RetrievalDefect {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Index(defect) => Some(defect),
            Self::Corpus(defect) => Some(defect),
        }
    }
}

/// Answers `query` from the corpus at `root`, reading the store `revision`
/// names.
///
/// The store is loaded first, so a workspace with no store, a store built at
/// another revision, or a store reached through a link is refused before the
/// corpus is read: the refusal is about the index, and a caller who has not
/// built one is told to build it rather than given an answer the index never
/// saw.
///
/// # Errors
///
/// [`RetrievalDefect::Index`] for whatever [`CorpusIndex::load`] refuses, and
/// [`RetrievalDefect::Corpus`] for whatever [`Corpus::read`] refuses.
pub fn retrieve(
    root: &Path,
    declaration: &CorpusDeclaration,
    revision: &str,
    query: &str,
    budget: Budget,
) -> Result<Answer, RetrievalDefect> {
    let index = CorpusIndex::load(root, declaration, revision)?;
    let corpus = Corpus::read(root, declaration)?;
    Ok(search(&corpus, &index, query, budget))
}

/// Ranks `corpus` against `query` and cuts the answer at `budget`.
///
/// Pure: the corpus and the index are values, and nothing here reads a clock, a
/// file or a network. [`retrieve`] is the function that reads them.
#[must_use]
pub fn search(corpus: &Corpus, index: &CorpusIndex, query: &str, budget: Budget) -> Answer {
    let mut answer = Answer {
        query: query.to_owned(),
        revision: index.revision().to_owned(),
        excerpts: Vec::new(),
        budget: budget.tokens(),
        used: 0,
        total: 0,
        filtered: 0,
        merged: 0,
        dropped: Vec::new(),
    };
    let terms = terms_of(query);
    if terms.is_empty() {
        // No words, no tier: an empty query answers nothing rather than
        // everything, because "everything" is a corpus dump and not an answer.
        return answer;
    }

    let named = lookup_of(corpus, query);
    let mut candidates: Vec<Candidate> = Vec::new();
    for document in corpus.documents() {
        for section in &document.sections {
            let candidate = Candidate::new(document, section, &terms, index);
            // A section the query's words do not reach is not a candidate.
            if candidate.coverage == 0 {
                continue;
            }
            candidates.push(candidate);
        }
    }

    // The best tier present wins. Dropping a tier is a decision about names -
    // here, about words - and it happens before any rank is assigned.
    let best = candidates.iter().map(|candidate| candidate.coverage).max();
    let before = candidates.len();
    if let Some(best) = best {
        candidates.retain(|candidate| candidate.coverage == best);
    }
    answer.filtered = before.saturating_sub(candidates.len());

    candidates.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.provenance.line.cmp(&right.provenance.line))
            .then_with(|| left.provenance.anchor.cmp(&right.provenance.anchor))
    });

    // An id-shaped query is a lookup: the named section is rank one and carries
    // the lookup's score, so the answer says the caller named it rather than
    // that a term count happened to agree. A named section is always a
    // candidate, because every word of its own id is a word of its place.
    if let Some(named) = named.as_deref()
        && let Some(position) = candidates
            .iter()
            .position(|candidate| candidate.id == named)
    {
        let mut found = candidates.remove(position);
        found.score = ID_SCORE;
        candidates.insert(0, found);
    }

    // One answer per section of one document, by content hash and anchor: a
    // file reached through two roots is one document with two names, so the
    // second name is a fact about the same bytes rather than a second result -
    // while two sections of one document are two answers, because they are.
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut unique: Vec<Candidate> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        if seen.insert((candidate.hash.clone(), candidate.provenance.anchor.clone())) {
            unique.push(candidate);
        } else {
            answer.merged += 1;
        }
    }

    // A document's surplus sections are demoted behind everything else, in the
    // order they already hold.
    let ordered = demote_surplus(unique, MAX_SECTIONS_PER_DOCUMENT);
    answer.total = ordered.len();

    // The bound is a prefix: the first excerpt that does not fit ends the
    // answer, and every remaining candidate is named as dropped.
    let mut closed = false;
    for (position, candidate) in ordered.into_iter().enumerate() {
        let excerpt = candidate.excerpt(position + 1);
        if !closed && answer.used.saturating_add(excerpt.tokens) <= answer.budget {
            answer.used += excerpt.tokens;
            answer.excerpts.push(excerpt);
        } else {
            closed = true;
            answer.dropped.push(excerpt.id);
        }
    }
    answer
}

/// One candidate before it becomes an [`Excerpt`]: its place, its score, and
/// what the index says about it.
#[derive(Clone, Debug)]
struct Candidate {
    id: String,
    path: String,
    hash: String,
    kind: DocKind,
    heading: String,
    text: String,
    coverage: usize,
    score: u64,
    stale: bool,
    provenance: DocumentProvenance,
}

impl Candidate {
    /// Scores one section against the query's terms, and asks the store where
    /// it is.
    fn new(
        document: &CorpusDocument,
        section: &Section,
        terms: &[String],
        index: &CorpusIndex,
    ) -> Self {
        let heading = section.heading.to_lowercase();
        let place = format!("{} {}", document.id, section.anchor).to_lowercase();
        let body = section.text.to_lowercase();
        let coverage = terms
            .iter()
            .filter(|term| carries(&heading, term) || carries(&place, term) || carries(&body, term))
            .count();
        let heading_hits = count_terms(terms, &heading);
        let place_hits = count_terms(terms, &place);
        let body_hits = occurrences(terms, &body);
        let score = scaled(coverage, TERM_SCORE)
            .saturating_add(scaled(heading_hits, HEADING_SCORE))
            .saturating_add(scaled(place_hits, PLACE_SCORE))
            .saturating_add(body_hits.min(BODY_CAP));

        // The store is the authority on the place. A document the store holds
        // by this hash, and a section it recorded under this anchor, is a place
        // the index has seen; anything else is the index being behind.
        let recorded = index.document(&document.content_hash).and_then(|entry| {
            entry
                .sections
                .iter()
                .find(|recorded| recorded.anchor == section.anchor)
        });
        let stale = recorded.is_none();
        let provenance = recorded.map_or_else(
            || document.provenance(section),
            |recorded| DocumentProvenance {
                path: document.id.clone(),
                anchor: recorded.anchor.clone(),
                line: recorded.line,
                content_hash: document.content_hash.clone(),
            },
        );

        Self {
            id: provenance.id(),
            path: document.id.clone(),
            hash: document.content_hash.clone(),
            kind: document.kind,
            heading: section.heading.clone(),
            text: section.text.clone(),
            coverage,
            score,
            stale,
            provenance,
        }
    }

    /// The excerpt this candidate answers with, at `rank`.
    fn excerpt(self, rank: usize) -> Excerpt {
        let tokens = cost(&self.text).saturating_add(cost(&self.id));
        Excerpt {
            id: self.id,
            kind: self.kind,
            heading: self.heading,
            provenance: self.provenance,
            rank,
            score: self.score,
            tokens,
            stale: self.stale,
            text: self.text,
        }
    }
}

/// A count as a score, saturating rather than wrapping.
fn scaled(count: usize, weight: u64) -> u64 {
    u64::try_from(count)
        .unwrap_or(u64::MAX)
        .saturating_mul(weight)
}

/// The query's terms: lowercase runs of letters and digits, deduplicated, at
/// most [`MAX_TERMS`].
///
/// The same rule the fusion applies to a task's words, restated here because
/// that one is private to its module: a query is a caller's text in both
/// places, so it is split the same way in both.
fn terms_of(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for word in query.split(|character: char| !character.is_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        let term = word.to_lowercase();
        if !terms.contains(&term) {
            terms.push(term);
        }
        if terms.len() == MAX_TERMS {
            break;
        }
    }
    terms
}

/// How many of `terms` a lowered text carries, once each.
fn count_terms(terms: &[String], lowered: &str) -> usize {
    terms.iter().filter(|term| carries(lowered, term)).count()
}

/// How many words of a lowered text start with any of `terms`.
///
/// A word is a run of letters and digits, and a term matches it as a prefix:
/// `retriev` finds `retrieval` and `open` finds the `open` in `open_store`. The
/// count is what the score's body term is, capped by the caller.
fn occurrences(terms: &[String], lowered: &str) -> u64 {
    let mut found = 0_u64;
    for word in lowered.split(|character: char| !character.is_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        if terms.iter().any(|term| word.starts_with(term.as_str())) {
            found = found.saturating_add(1);
        }
    }
    found
}

/// Whether a lowered text carries a word that starts with `term`.
fn carries(lowered: &str, term: &str) -> bool {
    lowered
        .split(|character: char| !character.is_alphanumeric())
        .any(|word| word.starts_with(term))
}

/// The section an id-shaped query names, as an excerpt id.
///
/// `path#anchor` names one section and `path` names the document's first
/// section - its preamble when it has one, because that is where a reader
/// starts. Anything else is not an id and answers `None`.
fn lookup_of(corpus: &Corpus, query: &str) -> Option<String> {
    let named = query.trim();
    if named.is_empty() {
        return None;
    }
    let (path, anchor) = match named.split_once('#') {
        Some((path, anchor)) => (path, Some(anchor)),
        None => (named, None),
    };
    let document = corpus.document(path)?;
    anchor.map_or_else(
        || {
            document
                .sections
                .first()
                .map(|section| document.provenance(section).id())
        },
        |anchor| {
            document
                .section(anchor)
                .map(|section| document.provenance(section).id())
        },
    )
}

/// Keeps the first `per_document` sections of each document in rank order and
/// moves the rest behind them, preserving their order.
///
/// The reference's `diversify`, with the same reason and the same effect: the
/// cap keeps rank order *within* the cap and demotes only the surplus, so a
/// long record cannot fill the top of the list.
fn demote_surplus(hits: Vec<Candidate>, per_document: usize) -> Vec<Candidate> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut kept: Vec<Candidate> = Vec::with_capacity(hits.len());
    let mut demoted: Vec<Candidate> = Vec::new();
    for hit in hits {
        let count = counts.entry(hit.path.clone()).or_insert(0);
        *count += 1;
        if *count <= per_document {
            kept.push(hit);
        } else {
            demoted.push(hit);
        }
    }
    kept.extend(demoted);
    kept
}

/// A text's cost in estimated tokens: four bytes per token, rounded up, never
/// zero.
///
/// The rule the fusion's budget uses, restated here for the same reason
/// [`terms_of`] is: the estimate is private to that module and a budget that
/// counted two ways would be two budgets.
fn cost(text: &str) -> usize {
    text.len().div_ceil(4).max(1)
}
