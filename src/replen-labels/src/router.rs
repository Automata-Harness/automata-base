//! The semantic label router: two independent retrieval legs, fused, and
//! explainable.
//!
//! # What the router is for, and what it may not do
//!
//! The registry is the vocabulary; the router is how a prompt finds the terms
//! in it. It answers with a ranked candidate list, and that is the whole of its
//! output. It takes `&Registry` and never `&mut Registry`, it returns no
//! [`Assignment`](crate::replen_labels::Assignment), and there is no method that attaches a
//! term to a node. The model selects from this list
//! ([`Suggestions::select`]) or proposes a new term through
//! [`Registry::propose`](crate::replen_labels::Registry::propose); the router itself only
//! says what is close. A router that could assign would be a second registry
//! with no governance, which is the taxonomy violation this item exists to
//! prevent.
//!
//! # Two legs, fused by rank
//!
//! The first leg is BM25 over a term's canonical name, its definition, its
//! aliases and its examples. The second is cosine similarity between the same
//! text and the query, using an injector: [`Embedder`]. Neither leg is trusted
//! alone. The ranks are fused with reciprocal rank fusion (RRF, `k = 60` by
//! default), and the fused score is normalised so that the strongest possible
//! agreement - first place on both legs - is `1.0`. That normalisation is what
//! makes [`Thresholds`] comparable across queries.
//!
//! # The model is a parameter, never a constant
//!
//! The router contains no model id and no embedding function. [`Embedder`]
//! reports its [`ModelIdentity`], the router stores the model it indexed under,
//! and a suggestion computed under a different model is refused by name. This
//! is why "no embedding model id is hardcoded in a decision path" holds: there
//! is no id to hardcode. The pinned local model lives in `replen-embed`, and this
//! crate carries the one adapter from it to [`Embedder`], so the identity is
//! carried from the model rather than restated: `replen-embed` owns the constant,
//! and the router only ever sees the trait.
//!
//! # Only terms a model may choose
//!
//! The index holds the curated and open layers. A core facet is absent by
//! construction: it is derived or set by a human, the model-facing
//! [`ModelChoice`] cannot name one, and a palette that offered one would be a
//! refusal waiting to happen. The projection of core facets belongs to the
//! assignment path, not to routing.
//!
//! # Thresholds are configuration, calibrated on a golden set
//!
//! [`Thresholds`] divides the fused score into strong, weak and no candidate.
//! The defaults are not a guess: the test module carries a committed golden set
//! of task-phrased prompts with their expected terms, a visible accuracy floor,
//! and a calibration test that fails if the weak threshold would discard a
//! correct answer or if the strong threshold is unreachable. A negative case
//! proves that a prompt with no relation to the vocabulary returns no
//! candidate. A gate with no floor passes on an empty index; this one cannot.
//! The floor measures the fused answer, not each leg: a change that zeroes one
//! leg's contribution to the fusion can still measure 1.0, because the
//! remaining signals carry the same committed answers. Each leg is held where
//! it can be held alone - the lexical leg by
//! `router_bm25_finds_a_near_verbatim_definition`, the fusion rule by
//! `router_a_single_leg_is_never_strong` - so the floor is a gate on the answer
//! a caller receives, not a per-signal alarm.
//!
//! # Signals are recorded, so a retrieval can be explained
//!
//! Every [`Candidate`] carries its [`Signals`]: the BM25 rank and score, the
//! embedding rank and cosine, whether an alias matched, and the term whose
//! parent expansion produced it. [`Candidate::explain`] renders them, and the
//! test suite asserts the trace on a real match rather than on a stub.
//!
//! # Incremental by content, invalidated by model
//!
//! [`Router::refresh`] re-embeds a label only when its text changed, and
//! re-embeds every label when the embedder's model identity changed, reporting
//! both counts. The comparison is by content, not by position or path: a
//! reordered registry is a hit, and one changed definition is one embedding.
//! The reuse lives in [`EmbeddingCache`]: the router
//! keeps that cache beside the index and a refresh goes through its
//! `embed_all`, so the mechanism that makes a reindex incremental is the same
//! one that makes a reordered registry free.
//!
//! # No clock, no randomness, no database
//!
//! The router is rung 3 of SPEC section 4: a function decides. Every ordering
//! has a tie-break on term id, every map is ordered, and the model is a
//! parameter. Two builds over the same registry and the same embedder answer
//! identically.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::replen_embed::{EmbedError, Embedding, EmbeddingCache};

use crate::replen_labels::choice::ModelChoice;
use crate::replen_labels::entry::TermId;
use crate::replen_labels::error::LabelError;
use crate::replen_labels::key::{Layer, Name};
use crate::replen_labels::registry::Registry;

/// The RRF constant that damps the tail of each leg.
pub const RRF_K: u32 = 60;

/// How many candidates each leg contributes to the fusion.
pub const DEFAULT_POOL: usize = 32;

/// The largest pool a configuration may ask for.
pub const MAX_POOL: usize = 128;

/// How many alias expansions one query may add by default.
pub const DEFAULT_MAX_ALIAS_EXPANSIONS: usize = 8;

/// How many parent expansions one query may add by default.
pub const DEFAULT_MAX_PARENT_EXPANSIONS: usize = 8;

/// The hard cap on either kind of expansion, so "bounded" is a number.
pub const MAX_EXPANSIONS: usize = 32;

/// The default minimum cosine for a term to enter the embedding leg.
///
/// 0.30 is a measurement, not a mood. Under the pinned local model the weakest
/// correct answer on the committed golden set measures a cosine of 0.333, and
/// the two committed negative prompts stay below the floor. A floor inside that
/// gap keeps a prompt with no shared word from entering the leg while every
/// committed answer still does; `router_an_unrelated_prompt_returns_no_candidate`
/// and `router_thresholds_are_calibrated_on_the_golden_set` are the two ends of
/// that claim.
pub const DEFAULT_MIN_SIMILARITY: f64 = 0.30;

/// What a term's canonical name contributes to its BM25 term frequency.
pub const NAME_WEIGHT: usize = 3;

/// What one alias contributes to a term's BM25 term frequency.
pub const ALIAS_WEIGHT: usize = 2;

/// The longest model id, in bytes, taken from `replen-embed` so the two cannot
/// disagree.
pub const MAX_MODEL_ID: usize = crate::replen_embed::model::MAX_MODEL_ID;

/// The most dimensions this build will accept for a model, taken from
/// `replen-embed` so the two cannot disagree.
pub const MAX_DIMENSIONS: usize = crate::replen_embed::model::MAX_DIMENSIONS;

/// The identity of an embedding model a router is indexed under.
///
/// The router's view of the identity is three fields, and equality is equality
/// of all three: a model that changes its dimension is a different model, and a
/// vector from it is not comparable with one from the old space. `replen-embed`
/// defines the same shape; the [`From`] impl below carries one to the other
/// without re-parsing it, so the pinned identity is the one the router stores.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ModelIdentity {
    id: String,
    version: u32,
    dimensions: usize,
}

impl ModelIdentity {
    /// An identity, with its id and dimension validated.
    ///
    /// # Errors
    ///
    /// [`RouterError::Model`] when the id is blank, longer than 64 bytes or
    /// carries a byte outside ASCII letters, digits, `-`, `_` and `.`, or when
    /// the dimension is zero or above [`MAX_DIMENSIONS`].
    pub fn new(
        id: impl Into<String>,
        version: u32,
        dimensions: usize,
    ) -> Result<Self, RouterError> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(RouterError::Model {
                id,
                reason: "a model id is not empty",
            });
        }
        if id.len() > MAX_MODEL_ID {
            return Err(RouterError::Model {
                id,
                reason: "a model id is at most 64 bytes",
            });
        }
        if !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(RouterError::Model {
                id,
                reason: "a model id is ASCII letters, digits, `-`, `_` and `.`",
            });
        }
        if dimensions == 0 {
            return Err(RouterError::Model {
                id,
                reason: "a model that produces a zero-length vector embeds nothing",
            });
        }
        if dimensions > MAX_DIMENSIONS {
            return Err(RouterError::Model {
                id,
                reason: "this build allocates at most 8192 dimensions per model",
            });
        }
        Ok(Self {
            id,
            version,
            dimensions,
        })
    }

    /// The model id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The model version.
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    /// The dimension of a vector this model produces.
    #[must_use]
    pub const fn dimensions(&self) -> usize {
        self.dimensions
    }
}

impl From<crate::replen_embed::ModelIdentity> for ModelIdentity {
    /// Carry a model identity from `replen-embed` to the router's view of it.
    ///
    /// Infallible because `replen-embed` validates the same three fields against
    /// the same limits at construction, and this router reads its own
    /// [`MAX_MODEL_ID`] and [`MAX_DIMENSIONS`] from there. Re-validating a
    /// value that cannot be invalid would only add a failure path nobody can
    /// reach.
    fn from(identity: crate::replen_embed::ModelIdentity) -> Self {
        Self {
            id: identity.id().to_owned(),
            version: identity.version(),
            dimensions: identity.dimensions(),
        }
    }
}

impl fmt::Display for ModelIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}/{}", self.id, self.version, self.dimensions)
    }
}

/// The embedding leg, injected.
///
/// The router does not own an embedding function, because a library that
/// hardcodes one cannot be tested across a model change. An implementation
/// reports the identity it produces and embeds text; a refusal is a
/// [`RouterError::Embedding`] carrying the model so the message can name it.
pub trait Embedder {
    /// The model every vector from this embedder belongs to.
    fn model(&self) -> ModelIdentity;

    /// Embed `text`, or refuse with a reason.
    ///
    /// # Errors
    ///
    /// [`RouterError::Embedding`] naming the model when the text cannot be
    /// embedded.
    fn embed(&self, text: &str) -> Result<Vec<f32>, RouterError>;
}

/// The adapter from `replen-embed`'s pinned model to the router's embedding leg.
///
/// The trait belongs to this crate and `LocalEmbedder` to `replen-embed`, so the
/// impl belongs here: the crate that owns the seam is the one that joins the
/// two halves, and a caller writes
/// `Router::build(&registry, source, config, thresholds, &LocalEmbedder::pinned())`.
/// The identity is read from the model, never restated: [`ModelIdentity::from`]
/// carries the three fields, and a query under another identity is refused by
/// [`Router::suggest`] with [`RouterError::ModelMismatch`].
impl Embedder for crate::replen_embed::LocalEmbedder {
    fn model(&self) -> ModelIdentity {
        ModelIdentity::from(Self::model(self).clone())
    }

    fn embed(&self, text: &str) -> Result<Vec<f32>, RouterError> {
        Self::embed(self, text)
            .map(crate::replen_embed::Embedding::into_vector)
            .map_err(|error| RouterError::Embedding {
                model: Embedder::model(self),
                reason: error.to_string(),
            })
    }
}

/// How strongly a fused score says "this is the label".
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Strength {
    /// At or above the strong threshold: two independent signals agree, or an
    /// exact alias names the term.
    Strong,
    /// At or above the weak threshold and below strong: one signal found it.
    Weak,
    /// Below the weak threshold: not a candidate, and not returned.
    None,
}

impl Strength {
    /// The text a digest prints.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Strong => "strong",
            Self::Weak => "weak",
            Self::None => "none",
        }
    }

    /// Whether the candidate may be offered to a model.
    ///
    /// A weak candidate may be offered; it is never auto-assigned, because the
    /// router has no assignment path at all. The distinction exists so the
    /// caller can show a weak list without pretending it is a decision.
    #[must_use]
    pub const fn is_candidate(self) -> bool {
        matches!(self, Self::Strong | Self::Weak)
    }
}

impl fmt::Display for Strength {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// Where the fused score stops being strong, weak and a candidate.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Thresholds {
    strong: f64,
    weak: f64,
}

impl Thresholds {
    /// Thresholds on the normalised fused score.
    ///
    /// Both must be in `(0, 1]` and `weak < strong`, so every score has exactly
    /// one class and no band is empty or inverted.
    ///
    /// # Errors
    ///
    /// [`RouterError::Config`] when either threshold is not finite, outside
    /// `(0, 1]`, or when `weak` is not below `strong`.
    pub fn new(strong: f64, weak: f64) -> Result<Self, RouterError> {
        if !strong.is_finite() || !weak.is_finite() {
            return Err(RouterError::Config {
                field: "thresholds",
                reason: "a threshold is a finite fraction of the fused score",
            });
        }
        if strong <= 0.0 || strong > 1.0 || weak <= 0.0 || weak > 1.0 {
            return Err(RouterError::Config {
                field: "thresholds",
                reason: "both thresholds are above 0 and at most 1",
            });
        }
        if weak >= strong {
            return Err(RouterError::Config {
                field: "thresholds",
                reason: "the weak threshold is below the strong one",
            });
        }
        Ok(Self { strong, weak })
    }

    /// The strong threshold.
    #[must_use]
    pub const fn strong(&self) -> f64 {
        self.strong
    }

    /// The weak threshold.
    #[must_use]
    pub const fn weak(&self) -> f64 {
        self.weak
    }

    /// The class of a fused score.
    #[must_use]
    pub fn classify(&self, score: f64) -> Strength {
        if score >= self.strong {
            Strength::Strong
        } else if score >= self.weak {
            Strength::Weak
        } else {
            Strength::None
        }
    }
}

impl Default for Thresholds {
    /// The defaults measured by the golden test.
    ///
    /// `strong` is reachable only when both legs agree at the top, or an alias
    /// names the term and a leg agrees. `weak` is calibrated so that every
    /// correct answer in the golden set is at least weak; the calibration test
    /// fails if a committed answer falls below it.
    fn default() -> Self {
        Self {
            strong: 0.9,
            weak: 0.35,
        }
    }
}

/// The router's tuning, all of it configuration.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RouterConfig {
    /// The RRF damping constant.
    pub rrf_k: u32,
    /// How many candidates each leg contributes.
    pub pool: usize,
    /// How many alias expansions one query may add.
    pub max_alias_expansions: usize,
    /// How many parent expansions one query may add.
    pub max_parent_expansions: usize,
    /// The factor a parent inherits from its matching child.
    pub parent_weight: f64,
    /// The minimum cosine for the embedding leg.
    pub min_similarity: f64,
    /// BM25's term-frequency saturation.
    pub bm25_k1: f64,
    /// BM25's length normalisation.
    pub bm25_b: f64,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            rrf_k: RRF_K,
            pool: DEFAULT_POOL,
            max_alias_expansions: DEFAULT_MAX_ALIAS_EXPANSIONS,
            max_parent_expansions: DEFAULT_MAX_PARENT_EXPANSIONS,
            parent_weight: 0.8,
            min_similarity: DEFAULT_MIN_SIMILARITY,
            bm25_k1: 1.2,
            bm25_b: 0.75,
        }
    }
}

impl RouterConfig {
    /// Refuse a configuration the router cannot honour.
    ///
    /// # Errors
    ///
    /// [`RouterError::Config`] naming the first field outside its bound:
    /// `rrf_k`, `pool`, an expansion bound, `parent_weight`, `min_similarity`,
    /// `bm25_k1` or `bm25_b`.
    pub fn validate(&self) -> Result<(), RouterError> {
        if self.rrf_k == 0 {
            return Err(RouterError::Config {
                field: "rrf_k",
                reason: "the RRF constant is at least one",
            });
        }
        if self.pool == 0 || self.pool > MAX_POOL {
            return Err(RouterError::Config {
                field: "pool",
                reason: "the pool is between 1 and 128 candidates",
            });
        }
        for (field, value) in [
            ("max_alias_expansions", self.max_alias_expansions),
            ("max_parent_expansions", self.max_parent_expansions),
        ] {
            if value > MAX_EXPANSIONS {
                return Err(RouterError::Config {
                    field,
                    reason: "an expansion is bounded at 32 candidates",
                });
            }
        }
        if !self.parent_weight.is_finite() || self.parent_weight <= 0.0 || self.parent_weight > 1.0
        {
            return Err(RouterError::Config {
                field: "parent_weight",
                reason: "a parent inherits more than zero and at most one of its child's score",
            });
        }
        if !self.min_similarity.is_finite()
            || self.min_similarity < 0.0
            || self.min_similarity > 1.0
        {
            return Err(RouterError::Config {
                field: "min_similarity",
                reason: "a cosine floor is between 0 and 1",
            });
        }
        if !self.bm25_k1.is_finite() || self.bm25_k1 <= 0.0 {
            return Err(RouterError::Config {
                field: "bm25_k1",
                reason: "BM25's k1 is a finite number above zero",
            });
        }
        if !self.bm25_b.is_finite() || !(0.0..=1.0).contains(&self.bm25_b) {
            return Err(RouterError::Config {
                field: "bm25_b",
                reason: "BM25's b is between 0 and 1",
            });
        }
        Ok(())
    }
}

/// How often each term has been used, keyed by the term's registry id.
///
/// The router does not own usage: the graph does. A caller passes the counts in
/// so a suggestion can say "this term has been used eleven times" without the
/// router reading a database.
///
/// No caller fills one yet. Two places can: the labelling pass that will write
/// `node_labels` rows, and a bridge assembled with a workspace graph handle.
/// Either would walk the registry's entries, count the rows whose label name is
/// the entry's name, and call [`Usage::set`] with the entry's id; the router
/// itself takes `&Registry`, never a connection, and a library that opened one
/// would be a second reader of the graph's rows. The shipped `labels.suggest`
/// has no graph handle, so it passes an empty `Usage` and the result carries
/// `usage: null`. A `Usage` nobody filled reports zero for every term, which
/// means "the caller did not look", not "the term is unused"; a suggester that
/// printed the zero as a fact would erase that difference.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Usage {
    counts: BTreeMap<TermId, usize>,
}

impl Usage {
    /// No usage recorded.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `count` uses of `term`.
    pub fn set(&mut self, term: TermId, count: usize) {
        self.counts.insert(term, count);
    }

    /// Add `count` uses of `term`.
    pub fn add(&mut self, term: TermId, count: usize) {
        let entry = self.counts.entry(term).or_insert(0);
        *entry = entry.saturating_add(count);
    }

    /// How many times `term` has been used.
    #[must_use]
    pub fn of(&self, term: TermId) -> usize {
        self.counts.get(&term).copied().unwrap_or(0)
    }

    /// How many terms carry a count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.counts.len()
    }

    /// Whether no term carries a count.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
}

/// Which signals put a candidate on the list.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Signals {
    /// The term's place in the BM25 leg, 1-based.
    pub bm25_rank: Option<usize>,
    /// The term's BM25 score.
    pub bm25_score: f64,
    /// The term's place in the embedding leg, 1-based.
    pub embedding_rank: Option<usize>,
    /// The term's cosine similarity with the query.
    pub cosine: f64,
    /// Whether an alias spelling appeared in the query.
    pub alias: bool,
    /// The child whose expansion produced this candidate, when one did.
    pub parent_of: Option<TermId>,
}

impl Signals {
    /// How many independent signals matched.
    #[must_use]
    pub fn legs(&self) -> usize {
        let mut legs = usize::from(self.bm25_rank.is_some())
            + usize::from(self.embedding_rank.is_some())
            + usize::from(self.alias);
        if self.parent_of.is_some() {
            legs += 1;
        }
        legs
    }
}

/// One term the router offers for a prompt.
#[derive(Clone, PartialEq, Debug)]
pub struct Candidate {
    term: TermId,
    name: Name,
    definition: Option<String>,
    aliases: Vec<String>,
    usage: usize,
    score: f64,
    strength: Strength,
    signals: Signals,
    model: ModelIdentity,
}

impl Candidate {
    /// The term's registry id.
    #[must_use]
    pub const fn term(&self) -> TermId {
        self.term
    }

    /// The term's full name.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// The term's key.
    #[must_use]
    pub const fn key(&self) -> crate::replen_labels::key::Key {
        self.name.key()
    }

    /// The layer the term belongs to.
    #[must_use]
    pub const fn layer(&self) -> Layer {
        self.name.key().layer()
    }

    /// What the term means.
    #[must_use]
    pub fn definition(&self) -> Option<&str> {
        self.definition.as_deref()
    }

    /// Spellings that mean this term.
    #[must_use]
    pub fn aliases(&self) -> &[String] {
        &self.aliases
    }

    /// How many assignments the caller says this term already has.
    #[must_use]
    pub const fn usage(&self) -> usize {
        self.usage
    }

    /// The normalised fused score, in `[0, 1]`.
    #[must_use]
    pub const fn score(&self) -> f64 {
        self.score
    }

    /// How strongly the score says "this is the label".
    #[must_use]
    pub const fn strength(&self) -> Strength {
        self.strength
    }

    /// The signals that matched.
    #[must_use]
    pub const fn signals(&self) -> &Signals {
        &self.signals
    }

    /// The embedding model the cosine in [`Signals`] was measured under.
    ///
    /// Carried on the candidate as well as on [`Suggestions`] because a cosine
    /// is not comparable across models: a trace that printed one without the
    /// identity would be a number with no space.
    #[must_use]
    pub const fn model(&self) -> &ModelIdentity {
        &self.model
    }

    /// Why this candidate is on the list, in one line.
    ///
    /// The trace names the legs and their places, the alias when one matched,
    /// and the child when a parent expansion produced the candidate. It is
    /// built from [`Signals`] and never guesses: a leg that did not match is
    /// absent rather than printed with a zero.
    #[must_use]
    pub fn explain(&self) -> String {
        let mut parts = Vec::new();
        if let Some(rank) = self.signals.bm25_rank {
            parts.push(format!(
                "bm25 rank {rank} (score {:.3})",
                self.signals.bm25_score
            ));
        }
        if let Some(rank) = self.signals.embedding_rank {
            parts.push(format!(
                "embedding rank {rank} under `{}` (cosine {:.3})",
                self.model, self.signals.cosine
            ));
        }
        if self.signals.alias {
            parts.push(String::from("alias spelling in the query"));
        }
        if let Some(child) = self.signals.parent_of {
            parts.push(format!("parent of term {child}"));
        }
        if parts.is_empty() {
            parts.push(String::from("no signal matched"));
        }
        format!(
            "`{}`: {}; fused score {:.3}, {}",
            self.name,
            parts.join(", "),
            self.score,
            self.strength
        )
    }
}

/// The answers for one prompt, in the order a model should read them.
#[derive(Clone, PartialEq, Debug)]
pub struct Suggestions {
    query: String,
    model: ModelIdentity,
    registry: String,
    candidates: Vec<Candidate>,
}

impl Suggestions {
    /// The prompt the suggestions answer.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The model the index and the query were embedded under.
    #[must_use]
    pub const fn model(&self) -> &ModelIdentity {
        &self.model
    }

    /// The registry file that would have to accept a term outside this list.
    #[must_use]
    pub fn registry(&self) -> &str {
        &self.registry
    }

    /// The candidates, best first.
    #[must_use]
    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    /// Whether the prompt found nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    /// The candidate a model chose, by name.
    ///
    /// This is the selection boundary: the model picks from what it was shown.
    /// A term outside the list is refused by name, and the refusal names the
    /// registry that would have to accept it as a term before a model could
    /// select it. The refusal is an explanation for the model; the boundary is
    /// that the router offers no way to attach anything.
    ///
    /// # Errors
    ///
    /// [`RouterError::Choice`] when the choice's slug is not a valid name, and
    /// [`RouterError::NotASuggestion`] when the name is not in this
    /// suggestion list.
    pub fn select(&self, choice: &ModelChoice) -> Result<&Candidate, RouterError> {
        let name = choice
            .name()
            .map_err(|source| RouterError::Choice { source })?;
        self.candidates
            .iter()
            .find(|candidate| candidate.name == name)
            .ok_or_else(|| RouterError::NotASuggestion {
                term: name.to_string(),
                registry: self.registry.clone(),
            })
    }
}

/// What one refresh embedded, reused and dropped.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Reindex {
    /// Labels embedded because their content or model changed.
    pub embedded: usize,
    /// Labels whose vector was reused because their content was unchanged.
    pub reused: usize,
    /// Labels the previous index held whose name the registry no longer
    /// offers.
    pub removed: usize,
    /// The model change that forced a full re-embed, when there was one.
    pub model_changed: Option<ModelChange>,
}

/// A model change observed by [`Router::refresh`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelChange {
    from: ModelIdentity,
    to: ModelIdentity,
}

impl ModelChange {
    /// The model the index held.
    #[must_use]
    pub const fn from(&self) -> &ModelIdentity {
        &self.from
    }

    /// The model the index now holds.
    #[must_use]
    pub const fn to(&self) -> &ModelIdentity {
        &self.to
    }
}

impl fmt::Display for ModelChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the embedding model changed from `{}` to `{}`; every label was re-embedded and no \
             vector from the old model is served",
            self.from, self.to
        )
    }
}

/// One indexed label.
#[derive(Clone, PartialEq, Debug)]
struct Doc {
    term: TermId,
    name: Name,
    definition: Option<String>,
    aliases: Vec<String>,
    parent: Option<TermId>,
    /// The text that was embedded, compared on refresh so a hash collision can
    /// never reuse the wrong vector.
    text: String,
    /// Weighted term frequencies for BM25.
    tf: BTreeMap<String, usize>,
    /// The sum of `tf`'s values.
    length: usize,
}

/// The statistics BM25 needs, computed once per refresh.
#[derive(Clone, PartialEq, Debug, Default)]
struct Bm25 {
    idf: BTreeMap<String, f64>,
    average_length: f64,
}

impl Bm25 {
    fn build(docs: &[Doc]) -> Self {
        let mut document_frequency: BTreeMap<&str, usize> = BTreeMap::new();
        for doc in docs {
            for token in doc.tf.keys() {
                *document_frequency.entry(token.as_str()).or_insert(0) += 1;
            }
        }
        let total = usize_to_f64(docs.len());
        let idf = document_frequency
            .into_iter()
            .map(|(token, frequency)| {
                let frequency = usize_to_f64(frequency);
                (token.to_owned(), idf_of(total, frequency))
            })
            .collect();
        let length: usize = docs.iter().map(|doc| doc.length).sum();
        let average_length = if docs.is_empty() {
            1.0
        } else {
            usize_to_f64(length) / usize_to_f64(docs.len())
        };
        Self {
            idf,
            average_length,
        }
    }

    /// The BM25 score of every document with a matching term, best first.
    fn scores(&self, docs: &[Doc], tokens: &[String], config: &RouterConfig) -> Vec<(usize, f64)> {
        let mut scores = vec![0.0f64; docs.len()];
        for token in unique(tokens) {
            let Some(idf) = self.idf.get(token.as_str()) else {
                continue;
            };
            for (index, doc) in docs.iter().enumerate() {
                let Some(term_frequency) = doc.tf.get(token.as_str()) else {
                    continue;
                };
                let term_frequency = usize_to_f64(*term_frequency);
                let length = usize_to_f64(doc.length);
                let denominator =
                    bm25_denominator(term_frequency, length, self.average_length, config);
                scores[index] += idf * term_frequency * (config.bm25_k1 + 1.0) / denominator;
            }
        }
        let mut ranked: Vec<(usize, f64)> = scores
            .into_iter()
            .enumerate()
            .filter(|(_, score)| *score > 0.0)
            .collect();
        ranked.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
        ranked
    }
}

/// Version 1's inverse document frequency: `ln(1 + x)`, not `ln_1p(x)`.
///
/// The two spellings move 16 of the 162 golden idf values by 2.22e-16, which
/// the exact `total_cmp` rank sort can see.
fn idf_of(total: f64, frequency: f64) -> f64 {
    let ratio = (total - frequency + 0.5) / (frequency + 0.5);
    let shifted = 1.0 + ratio;
    shifted.ln()
}

/// Version 1's BM25 denominator: `tf + k1 * x`, not a fused multiply-add.
///
/// The fused form moves the committed golden set's scores by at most 5.33e-15,
/// which the exact rank sort can see.
fn bm25_denominator(
    term_frequency: f64,
    document_length: f64,
    mean_length: f64,
    config: &RouterConfig,
) -> f64 {
    let saturation = 1.0 - config.bm25_b + config.bm25_b * document_length / mean_length.max(1.0);
    let weighted = config.bm25_k1 * saturation;
    term_frequency + weighted
}

/// What the fusion accumulated for one document.
#[derive(Clone, PartialEq, Debug, Default)]
struct Fused {
    score: f64,
    rrf: f64,
    bm25_rank: Option<usize>,
    bm25_score: f64,
    embedding_rank: Option<usize>,
    cosine: f64,
    alias: bool,
    parent_of: Option<TermId>,
}

/// The router: an index of labels and the functions that query it.
#[derive(Clone, PartialEq, Debug)]
pub struct Router {
    source: String,
    docs: Vec<Doc>,
    vectors: Vec<Vec<f32>>,
    bm25: Bm25,
    model: Option<ModelIdentity>,
    /// The vectors of every label, keyed by content and model. This is the
    /// same cache the note index uses; a refresh reads it through
    /// [`EmbeddingCache::embed_all`], so a label that only moved is a hit.
    cache: EmbeddingCache,
    config: RouterConfig,
    thresholds: Thresholds,
}

impl Router {
    /// Build a router over the registry's model-writable terms.
    ///
    /// `source` is the registry file the terms came from, such as
    /// `labels.toml` under the marker. It is carried into every refusal that names a term
    /// outside the palette, so the message says which file would have to accept
    /// the term.
    ///
    /// # Errors
    ///
    /// [`RouterError::Config`] when the thresholds or configuration are
    /// invalid or `source` is blank, and [`Router::refresh`]'s embedding
    /// refusals for the first index pass.
    pub fn build(
        registry: &Registry,
        source: impl Into<String>,
        config: RouterConfig,
        thresholds: Thresholds,
        embedder: &dyn Embedder,
    ) -> Result<Self, RouterError> {
        config.validate()?;
        let source = source.into();
        if source.trim().is_empty() {
            return Err(RouterError::Config {
                field: "source",
                reason: "a refusal outside the palette names the registry file that would \
                         have to accept the term, so the source is not empty",
            });
        }
        let mut router = Self {
            source,
            docs: Vec::new(),
            vectors: Vec::new(),
            bm25: Bm25::default(),
            model: None,
            cache: EmbeddingCache::default(),
            config,
            thresholds,
        };
        router.refresh(registry, embedder)?;
        Ok(router)
    }

    /// How many labels the index holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.docs.len()
    }

    /// Whether the index holds no label.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// The registry file the labels came from.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The model the index is embedded under, once built.
    #[must_use]
    pub const fn model(&self) -> Option<&ModelIdentity> {
        self.model.as_ref()
    }

    /// The tuning.
    #[must_use]
    pub const fn config(&self) -> &RouterConfig {
        &self.config
    }

    /// The thresholds.
    #[must_use]
    pub const fn thresholds(&self) -> &Thresholds {
        &self.thresholds
    }

    /// Bring the index up to date with `registry`.
    ///
    /// A label whose text is unchanged keeps its vector; a label whose text
    /// changed is embedded again; a model change embeds every label and is
    /// reported. Reuse is by content, never by [`TermId`]: term ids are
    /// registration order, so reversing a registry renumbers every term and
    /// still finds every vector in the cache. The work is all done before
    /// `self` is touched - the cache is cloned, not edited in place - so a
    /// failed embed leaves the previous index and its cache intact rather than
    /// half-replaced.
    ///
    /// # Errors
    ///
    /// [`RouterError::Embedding`] when the embedder refuses a text, returns a
    /// vector of the wrong dimension or a non-finite one, or when the cache
    /// cannot hold a vector the batch accepted.
    pub fn refresh(
        &mut self,
        registry: &Registry,
        embedder: &dyn Embedder,
    ) -> Result<Reindex, RouterError> {
        let model = embedder.model();
        // The cache lives in `replen-embed`, whose identity is its own type. The
        // router's identity was accepted against the same three fields and the
        // same bounds, so this conversion cannot fail; it is still written as a
        // refusal rather than an unwrap.
        let cache_model = crate::replen_embed::ModelIdentity::new(
            model.id(),
            model.version(),
            model.dimensions(),
        )
        .map_err(|error| RouterError::Embedding {
            model: model.clone(),
            reason: error.to_string(),
        })?;
        let model_changed = self
            .model
            .as_ref()
            .filter(|previous| *previous != &model)
            .map(|previous| ModelChange {
                from: previous.clone(),
                to: model.clone(),
            });
        let docs = documents(registry);

        // The batch is larger than the default capacity can be expected to
        // hold once removed labels have left their slots behind, so reserve the
        // whole document set first. A hit advances the slot's recency, and the
        // stale slots are older than every hit, so no vector of this batch is
        // evicted before it is read back below.
        let mut cache = self.cache.clone();
        cache.reserve(docs.len());
        // `embed_all` speaks `EmbedError`; the router's own refusal carries the
        // embedder's model and reason, so the first one is kept here and
        // returned instead of the placeholder the cache saw. The placeholder
        // exists only to satisfy the signature and is never observed: `refused`
        // is returned before the batch error is read.
        let mut refused: Option<RouterError> = None;
        let batch = cache.embed_all(
            &cache_model,
            docs.iter().map(|doc| doc.text.as_str()),
            |text| {
                let vector = match embedder.embed(text) {
                    Ok(vector) => vector,
                    Err(error) => {
                        refused = Some(error);
                        return Err(EmbedError::ZeroCapacity);
                    }
                };
                Embedding::new(cache_model.clone(), vector)
            },
        );
        if let Some(error) = refused {
            return Err(error);
        }
        let batch = batch.map_err(|error| RouterError::Embedding {
            model: model.clone(),
            reason: error.to_string(),
        })?;

        let mut vectors: Vec<Vec<f32>> = Vec::with_capacity(docs.len());
        for doc in &docs {
            let Some(embedding) = cache.get(&cache_model, &doc.text) else {
                return Err(RouterError::Embedding {
                    model,
                    reason: format!(
                        "the cache did not hold the vector for `{}` after a batch that accepted it",
                        doc.name
                    ),
                });
            };
            vectors.push(embedding.into_vector());
        }

        // Removed by name, not by id: a registry rebuilt with the same terms in
        // another order has the same labels under different ids, and reporting
        // them as removed would be the same position-keyed mistake the reuse
        // above exists to avoid.
        let names: BTreeSet<&Name> = docs.iter().map(|doc| &doc.name).collect();
        let removed = self
            .docs
            .iter()
            .filter(|doc| !names.contains(&doc.name))
            .count();
        let bm25 = Bm25::build(&docs);
        let report = Reindex {
            embedded: batch.embedded,
            reused: batch.reused,
            removed,
            model_changed,
        };
        self.docs = docs;
        self.vectors = vectors;
        self.bm25 = bm25;
        self.model = Some(model);
        self.cache = cache;
        Ok(report)
    }

    /// The labels a prompt is close to, best first.
    ///
    /// At most `k` candidates are returned; each one is strong or weak, and a
    /// prompt with no relation to the vocabulary returns an empty list rather
    /// than a weak guess. `k` of zero is a caller mistake and is refused.
    ///
    /// # Errors
    ///
    /// [`RouterError::Config`] when `k` is zero, [`RouterError::NotBuilt`] when
    /// the router was never indexed, [`RouterError::ModelMismatch`] when the
    /// embedder's model is not the index's, [`RouterError::EmptyQuery`] when
    /// the text has no token or the query vector has no direction,
    /// [`RouterError::Embedding`] when the embedder refuses the text, and
    /// [`RouterError::Vector`] when its vector has the wrong dimension or a
    /// non-finite value.
    pub fn suggest(
        &self,
        text: &str,
        k: usize,
        usage: &Usage,
        embedder: &dyn Embedder,
    ) -> Result<Suggestions, RouterError> {
        if k == 0 {
            return Err(RouterError::Config {
                field: "k",
                reason: "a suggestion list of zero asks for nothing",
            });
        }
        let index_model = self.model.as_ref().ok_or(RouterError::NotBuilt)?;
        let model = embedder.model();
        if &model != index_model {
            return Err(RouterError::ModelMismatch {
                index: index_model.clone(),
                query: model,
            });
        }
        let query_tokens = tokens(text);
        if query_tokens.is_empty() {
            return Err(RouterError::EmptyQuery);
        }
        let query_vector = embedder.embed(text)?;
        check_vector(&query_vector, &model, "the query")?;
        let query_norm = norm(&query_vector);
        if query_norm == 0.0 {
            return Err(RouterError::EmptyQuery);
        }

        let bm25 = self.bm25.scores(&self.docs, &query_tokens, &self.config);
        let embedding = self.embedding_scores(&query_vector, query_norm);
        let aliases = alias_matches(&self.docs, &query_tokens, self.config.max_alias_expansions);

        let fused = self.fuse(&bm25, &embedding, &aliases);
        let fused = self.expand_parents(fused);
        let mut ranked: Vec<(usize, &Fused)> = fused.iter().map(|(index, f)| (*index, f)).collect();
        ranked.sort_by(|left, right| {
            right
                .1
                .score
                .total_cmp(&left.1.score)
                .then_with(|| self.term_at(left.0).cmp(&self.term_at(right.0)))
        });

        let mut candidates = Vec::new();
        for (index, fused) in ranked {
            let strength = self.thresholds.classify(fused.score);
            if !strength.is_candidate() {
                continue;
            }
            let Some(doc) = self.docs.get(index) else {
                continue;
            };
            candidates.push(Candidate {
                term: doc.term,
                name: doc.name.clone(),
                definition: doc.definition.clone(),
                aliases: doc.aliases.clone(),
                usage: usage.of(doc.term),
                score: fused.score,
                strength,
                signals: Signals {
                    bm25_rank: fused.bm25_rank,
                    bm25_score: fused.bm25_score,
                    embedding_rank: fused.embedding_rank,
                    cosine: fused.cosine,
                    alias: fused.alias,
                    parent_of: fused.parent_of,
                },
                model: model.clone(),
            });
            if candidates.len() == k {
                break;
            }
        }

        Ok(Suggestions {
            query: text.to_owned(),
            model,
            registry: self.source.clone(),
            candidates,
        })
    }

    /// The embedding leg, filtered by the cosine floor and sorted.
    fn embedding_scores(&self, query: &[f32], query_norm: f64) -> Vec<(usize, f64)> {
        let mut scored: Vec<(usize, f64)> = self
            .vectors
            .iter()
            .enumerate()
            .filter_map(|(index, vector)| {
                let cosine = cosine(query, query_norm, vector);
                (cosine >= self.config.min_similarity).then_some((index, cosine))
            })
            .collect();
        scored.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
        scored
    }

    /// Fuse the two legs and the alias expansion into one ranking.
    fn fuse(
        &self,
        bm25: &[(usize, f64)],
        embedding: &[(usize, f64)],
        aliases: &BTreeSet<usize>,
    ) -> BTreeMap<usize, Fused> {
        let rrf_k = self.config.rrf_k;
        let strongest = 2.0 / f64::from(rrf_k.saturating_add(1));
        let mut fused: BTreeMap<usize, Fused> = BTreeMap::new();
        for (position, (index, score)) in bm25.iter().take(self.config.pool).enumerate() {
            let rank = position.saturating_add(1);
            let entry = fused.entry(*index).or_default();
            entry.bm25_rank = Some(rank);
            entry.bm25_score = *score;
            entry.rrf += reciprocal(rrf_k, rank);
        }
        for (position, (index, similarity)) in embedding.iter().take(self.config.pool).enumerate() {
            let rank = position.saturating_add(1);
            let entry = fused.entry(*index).or_default();
            entry.embedding_rank = Some(rank);
            entry.cosine = *similarity;
            entry.rrf += reciprocal(rrf_k, rank);
        }
        for index in aliases {
            let entry = fused.entry(*index).or_default();
            entry.alias = true;
            entry.rrf += reciprocal(rrf_k, 1);
        }
        for entry in fused.values_mut() {
            entry.score = (entry.rrf / strongest).min(1.0);
        }
        fused
    }

    /// Add the parent of each strong-enough candidate, one bounded hop.
    ///
    /// Deterministic: the children are considered best first with a term-id
    /// tie-break, and a parent that already matched keeps the stronger of its
    /// own score and the inherited one. The number of expansions is capped by
    /// the configuration, and the registry guarantees a parent is in the same
    /// key, so an expansion can never cross layers.
    fn expand_parents(&self, mut fused: BTreeMap<usize, Fused>) -> BTreeMap<usize, Fused> {
        let mut children: Vec<(usize, f64)> = fused
            .iter()
            .map(|(index, entry)| (*index, entry.score))
            .filter(|(_, score)| *score >= self.thresholds.weak)
            .collect();
        children.sort_by(|left, right| {
            right
                .1
                .total_cmp(&left.1)
                .then_with(|| self.term_at(left.0).cmp(&self.term_at(right.0)))
        });
        children.truncate(self.config.max_parent_expansions);
        let index_of: BTreeMap<TermId, usize> = self
            .docs
            .iter()
            .enumerate()
            .map(|(index, doc)| (doc.term, index))
            .collect();
        for (child_index, child_score) in children {
            let Some(child) = self.docs.get(child_index) else {
                continue;
            };
            let Some(parent) = child.parent else {
                continue;
            };
            let Some(parent_index) = index_of.get(&parent).copied() else {
                continue;
            };
            let implied = (child_score * self.config.parent_weight).min(1.0);
            let entry = fused.entry(parent_index).or_default();
            if implied > entry.score {
                entry.score = implied;
                entry.parent_of = Some(child.term);
            }
        }
        fused
    }

    /// The term id at `index`, for a deterministic tie-break.
    fn term_at(&self, index: usize) -> TermId {
        self.docs
            .get(index)
            .map_or(TermId::from_value(u32::MAX), |doc| doc.term)
    }
}

/// The labels a registry exposes to the router: the curated and open layers.
///
/// A core facet is excluded on purpose. It cannot be the model's choice, and an
/// index that offered one would be a candidate nobody could select.
fn documents(registry: &Registry) -> Vec<Doc> {
    registry
        .entries()
        .filter(|entry| entry.key().is_model_writable())
        .map(|entry| {
            let name = entry.name().clone();
            let definition = entry.definition().map(str::to_owned);
            let aliases = entry.aliases().to_vec();
            let examples = entry.examples().to_vec();
            let text = document_text(&name, definition.as_deref(), &aliases, &examples);
            let mut tf = BTreeMap::new();
            add_tokens(&mut tf, &name.to_string(), NAME_WEIGHT);
            if let Some(definition) = &definition {
                add_tokens(&mut tf, definition, 1);
            }
            for alias in &aliases {
                add_tokens(&mut tf, alias, ALIAS_WEIGHT);
            }
            for example in &examples {
                add_tokens(&mut tf, example, 1);
            }
            let length = tf.values().copied().sum();
            Doc {
                term: entry.id(),
                name,
                definition,
                aliases,
                parent: entry.parent(),
                text,
                tf,
                length,
            }
        })
        .collect()
}

/// The text of a label, which both legs read.
///
/// One text, not two: a term described by its definition for BM25 and by
/// something else for the embedding would be two terms with one name.
fn document_text(
    name: &Name,
    definition: Option<&str>,
    aliases: &[String],
    examples: &[String],
) -> String {
    let mut text = name.to_string();
    if let Some(definition) = definition {
        text.push(' ');
        text.push_str(definition);
    }
    for alias in aliases {
        text.push(' ');
        text.push_str(alias);
    }
    for example in examples {
        text.push(' ');
        text.push_str(example);
    }
    text
}

/// Add the tokens of `text` to `frequencies`, `weight` times.
fn add_tokens(frequencies: &mut BTreeMap<String, usize>, text: &str, weight: usize) {
    for token in tokens(text) {
        let entry = frequencies.entry(token).or_insert(0);
        *entry = entry.saturating_add(weight);
    }
}

/// The lowercased alphanumeric tokens of `text`, in order.
fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            current.push(character.to_ascii_lowercase());
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// The distinct tokens of `tokens`, sorted, so a BM25 sum has one order.
fn unique(tokens: &[String]) -> Vec<&String> {
    let set: BTreeSet<&String> = tokens.iter().collect();
    set.into_iter().collect()
}

/// Whether the alias tokens appear as a contiguous run in the query tokens.
fn contains_run(query: &[String], alias: &[String]) -> bool {
    if alias.is_empty() || alias.len() > query.len() {
        return false;
    }
    query.windows(alias.len()).any(|window| window == alias)
}

/// The documents whose alias appears in the query, bounded and in term order.
fn alias_matches(docs: &[Doc], query: &[String], limit: usize) -> BTreeSet<usize> {
    let mut matches = BTreeSet::new();
    for (index, doc) in docs.iter().enumerate() {
        if matches.len() >= limit {
            break;
        }
        let hit = doc.aliases.iter().any(|alias| {
            let alias = tokens(alias);
            contains_run(query, &alias)
        });
        if hit {
            matches.insert(index);
        }
    }
    matches
}

/// `1 / (rrf_k + rank)`, the RRF contribution of one leg.
fn reciprocal(rrf_k: u32, rank: usize) -> f64 {
    let rank = u32::try_from(rank).unwrap_or(u32::MAX);
    1.0 / f64::from(rrf_k.saturating_add(rank))
}

/// The cosine of a query with a document vector, given the query's norm.
fn cosine(query: &[f32], query_norm: f64, document: &[f32]) -> f64 {
    if query.len() != document.len() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut document_squared = 0.0f64;
    for (left, right) in query.iter().zip(document.iter()) {
        let left = f64::from(*left);
        let right = f64::from(*right);
        dot = left.mul_add(right, dot);
        document_squared = right.mul_add(right, document_squared);
    }
    let document_norm = document_squared.sqrt();
    if document_norm == 0.0 {
        return 0.0;
    }
    dot / (query_norm * document_norm)
}

/// The L2 norm of a vector.
fn norm(vector: &[f32]) -> f64 {
    vector
        .iter()
        .map(|value| {
            let value = f64::from(*value);
            value * value
        })
        .sum::<f64>()
        .sqrt()
}

/// Check a vector against the model whose identity it will be stored under.
fn check_vector(vector: &[f32], model: &ModelIdentity, name: &str) -> Result<(), RouterError> {
    if vector.len() != model.dimensions() {
        return Err(RouterError::Vector {
            name: name.to_owned(),
            reason: format!(
                "the vector holds {} values and `{model}` declares {}",
                vector.len(),
                model.dimensions()
            ),
        });
    }
    if let Some(at) = vector.iter().position(|value| !value.is_finite()) {
        return Err(RouterError::Vector {
            name: name.to_owned(),
            reason: format!("the vector has a non-finite value at index {at}"),
        });
    }
    Ok(())
}

/// A `usize` as an `f64`, which every count in this module fits.
fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

/// Why the router refused a prompt, a choice or a configuration.
#[derive(Debug)]
pub enum RouterError {
    /// A configuration value the router cannot honour.
    Config {
        /// The field.
        field: &'static str,
        /// Why, in one clause.
        reason: &'static str,
    },
    /// A model identity is not well formed.
    Model {
        /// The id as written.
        id: String,
        /// Why it was refused.
        reason: &'static str,
    },
    /// The router has no index yet.
    NotBuilt,
    /// The prompt has no word to search for.
    EmptyQuery,
    /// The query was embedded under a different model than the index.
    ModelMismatch {
        /// The model the index holds.
        index: ModelIdentity,
        /// The model the query was embedded under.
        query: ModelIdentity,
    },
    /// The embedder refused.
    Embedding {
        /// The model the embedder declared.
        model: ModelIdentity,
        /// What the embedder said.
        reason: String,
    },
    /// A vector does not match its model's dimension or holds a non-finite
    /// value.
    Vector {
        /// The label, or `the query`.
        name: String,
        /// What is wrong with the vector.
        reason: String,
    },
    /// A model chose a term the prompt did not offer.
    NotASuggestion {
        /// The term as the model wrote it.
        term: String,
        /// The registry file that would have to accept it.
        registry: String,
    },
    /// A model choice could not be turned into a name.
    Choice {
        /// The registry's refusal.
        source: LabelError,
    },
}

impl RouterError {
    /// The router's own reason code, carried in a refusal's details.
    ///
    /// The model branches on the documented code the capability boundary
    /// attaches - `tool.invalid_argument` for a value the router cannot use and
    /// `tool.failed` for a router that ran and could not answer. This spelling
    /// names the family that refused inside that code. `docs/errors.md` has no
    /// row for it yet: `R2.10` owns the taxonomy, and the boundary does not emit
    /// a code the document has not accepted.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        "label.router"
    }

    /// The error class. Every variant is terminal.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        "terminal"
    }
}

impl fmt::Display for RouterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config { field, reason } => write!(f, "`{field}` is not valid: {reason}"),
            Self::Model { id, reason } => write!(f, "`{id}` is not a model identity: {reason}"),
            Self::NotBuilt => f.write_str("the router has no index: build it before suggesting"),
            Self::EmptyQuery => {
                f.write_str("the prompt has no letter or digit in it, so there is nothing to route")
            }
            Self::ModelMismatch { index, query } => write!(
                f,
                "the index was built under `{index}` and the query was embedded under `{query}`: \
                 vectors of two models are not comparable"
            ),
            Self::Embedding { model, reason } => {
                write!(f, "`{model}` refused to embed the text: {reason}")
            }
            Self::Vector { name, reason } => {
                write!(f, "the vector for {name} is not valid: {reason}")
            }
            Self::NotASuggestion { term, registry } => write!(
                f,
                "`{term}` is not among the candidates this prompt suggested; `{registry}` would \
                 have to accept it as a term before a model can select it"
            ),
            Self::Choice { source } => write!(f, "{source}"),
        }
    }
}

impl std::error::Error for RouterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Choice { source } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::replen_embed::{
        LOCAL_DIMENSIONS, LOCAL_MODEL_ID, LOCAL_MODEL_VERSION, LocalEmbedder,
    };
    use crate::replen_labels::choice::ModelScope;
    use crate::replen_labels::entry::TermSpec;

    /// The registry the golden set measures against, read from the checkout.
    fn registry_text() -> String {
        let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-labels"))
            .join("..")
            .join("..")
            .join(crate::replen_labels::WORKSPACE_MARKER)
            .join("labels.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => panic!("{} must be readable: {error}", path.display()),
        }
    }

    /// The file name carried into every palette refusal.
    fn source() -> String {
        format!("{}/labels.toml", crate::replen_labels::WORKSPACE_MARKER)
    }

    /// How many candidates a suggestion may return.
    const TOP_K: usize = 5;

    /// The accuracy the golden set must hold. A floor, not a hope: the control
    /// test proves that a degraded index scores below it. The measured run is
    /// 20 of 20, every answer inside the top three; the floor leaves two
    /// answers of slack before a change is a regression.
    const ACCURACY_FLOOR: f64 = 0.90;

    /// One task-phrased prompt and the term a human would choose for it.
    struct Case {
        prompt: &'static str,
        expected: &'static str,
    }

    /// The committed golden set.
    ///
    /// The prompts are task language, not definitions copied verbatim: a
    /// golden prompt that repeats the indexed text measures whether the index
    /// contains the label, not whether a caller's wording reaches it. They do
    /// share the vocabulary a caller would use, because the router is lexical
    /// at heart and a prompt with none of the label's words is a different
    /// test. Every expected term is curated or open, which is the only layer a
    /// model may choose; the well-formedness test below refuses a case that
    /// names anything else.
    const GOLDEN: &[Case] = &[
        Case {
            prompt: "where do I look for the passage that answers my question",
            expected: "category/retrieval",
        },
        Case {
            prompt: "reranking search results into one list",
            expected: "category/retrieval",
        },
        Case {
            prompt: "build a graph by scanning every file in the project",
            expected: "category/indexing",
        },
        Case {
            prompt: "drop a file that was deleted from the index",
            expected: "category/indexing",
        },
        Case {
            prompt: "who is allowed to change a label, and who records the change",
            expected: "category/governance",
        },
        Case {
            prompt: "turning a proposed label into an alias",
            expected: "category/governance",
        },
        Case {
            prompt: "a script that proves the tree does what it claims",
            expected: "category/testing",
        },
        Case {
            prompt: "replaying a recorded integration run",
            expected: "category/testing",
        },
        Case {
            prompt: "where the notes, the records and the graph meet",
            expected: "domain/knowledge",
        },
        Case {
            prompt: "what a client and the daemon agree on",
            expected: "domain/protocol",
        },
        Case {
            prompt: "keeping the event log and replaying it after a restart",
            expected: "domain/storage",
        },
        Case {
            prompt: "the structure of the code graph",
            expected: "subsystem/graph",
        },
        Case {
            prompt: "the supervised CPython process and its artifacts",
            expected: "subsystem/kernel",
        },
        Case {
            prompt: "a deny rule the broker applies to a scope",
            expected: "subsystem/permissions",
        },
        Case {
            prompt: "recording a decision that lasts beyond its item",
            expected: "doc_kind/adr",
        },
        Case {
            prompt: "the record of what an item found and left",
            expected: "doc_kind/report",
        },
        Case {
            prompt: "a page that explains the code to someone new",
            expected: "doc_kind/wiki",
        },
        Case {
            prompt: "spending work credits and refunding a cancelled turn",
            expected: "tag/budget",
        },
        Case {
            prompt: "what runs under scripts/gates before a release",
            expected: "tag/gate",
        },
        Case {
            prompt: "how much a turn costs",
            expected: "tag/budget",
        },
    ];

    /// The pinned local model, which is the embedder this item ships.
    ///
    /// The router's tests use `LocalEmbedder` rather than a stand-in, because
    /// the two halves of the item have to be proved together: a trait satisfied
    /// by a fake proves the trait, and an embedder tested alone proves the
    /// embedder, but neither shows that the pinned identity reaches a score.
    fn test_embedder() -> LocalEmbedder {
        LocalEmbedder::pinned()
    }

    /// The pinned algorithm under another version, for a model-change test.
    fn next_version(version: u32) -> Result<LocalEmbedder, Box<dyn std::error::Error>> {
        Ok(LocalEmbedder::with_model(
            crate::replen_embed::ModelIdentity::new(LOCAL_MODEL_ID, version, LOCAL_DIMENSIONS)?,
        ))
    }

    /// An embedder that counts its calls, so a refresh can be proved
    /// incremental instead of merely described as such.
    struct CountingEmbedder {
        inner: LocalEmbedder,
        calls: Cell<usize>,
    }

    impl CountingEmbedder {
        fn new(inner: LocalEmbedder) -> Self {
            Self {
                inner,
                calls: Cell::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.get()
        }
    }

    impl Embedder for CountingEmbedder {
        fn model(&self) -> ModelIdentity {
            Embedder::model(&self.inner)
        }

        fn embed(&self, text: &str) -> Result<Vec<f32>, RouterError> {
            self.calls.set(self.calls.get() + 1);
            Embedder::embed(&self.inner, text)
        }
    }

    fn registry() -> Result<Registry, LabelError> {
        crate::replen_labels::format::load(&registry_text())
    }

    fn router_with(
        config: RouterConfig,
        thresholds: Thresholds,
        embedder: &dyn Embedder,
        registry: &Registry,
    ) -> Result<Router, RouterError> {
        Router::build(registry, source(), config, thresholds, embedder)
    }

    fn router() -> Result<Router, Box<dyn std::error::Error>> {
        let registry = registry()?;
        let embedder = test_embedder();
        Ok(router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry,
        )?)
    }

    /// What one golden case measured.
    struct CaseResult {
        prompt: &'static str,
        expected: &'static str,
        rank: Option<usize>,
        score: Option<f64>,
        cosine: Option<f64>,
        strength: Option<Strength>,
    }

    /// Run every case and record where its expected term landed.
    fn measure(
        router: &Router,
        embedder: &dyn Embedder,
        cases: &[Case],
        k: usize,
    ) -> Result<Vec<CaseResult>, RouterError> {
        let usage = Usage::new();
        let mut results = Vec::new();
        for case in cases {
            let suggestions = router.suggest(case.prompt, k, &usage, embedder)?;
            let rank = suggestions
                .candidates()
                .iter()
                .position(|candidate| candidate.name().to_string() == case.expected);
            let candidate = rank.and_then(|index| suggestions.candidates().get(index));
            results.push(CaseResult {
                prompt: case.prompt,
                expected: case.expected,
                rank: rank.map(|index| index + 1),
                score: candidate.map(Candidate::score),
                cosine: candidate.map(|candidate| candidate.signals().cosine),
                strength: candidate.map(Candidate::strength),
            });
        }
        Ok(results)
    }

    fn hits(results: &[CaseResult]) -> usize {
        results
            .iter()
            .filter(|result| result.rank.is_some())
            .count()
    }

    /// The accuracy of a run, on the same scale the floor is written in.
    fn accuracy(results: &[CaseResult]) -> f64 {
        if results.is_empty() {
            return 0.0;
        }
        usize_to_f64(hits(results)) / usize_to_f64(results.len())
    }

    fn meets_floor(results: &[CaseResult]) -> bool {
        !results.is_empty() && accuracy(results) >= ACCURACY_FLOOR
    }

    #[test]
    fn router_indexes_only_model_writable_terms() -> Result<(), Box<dyn std::error::Error>> {
        let registry = registry()?;
        let router = router()?;
        let writable = registry
            .entries()
            .filter(|entry| entry.key().is_model_writable())
            .count();
        assert!(
            router.len() > 10,
            "the index is too thin to measure anything"
        );
        assert_eq!(router.len(), writable);
        assert!(
            router.len() < registry.len(),
            "the core facets were indexed, so the palette offers terms a model cannot choose"
        );
        assert_eq!(router.model().map(ModelIdentity::id), Some(LOCAL_MODEL_ID));
        assert_eq!(router.source(), source().as_str());
        Ok(())
    }

    #[test]
    fn router_an_empty_registry_has_no_candidates() -> Result<(), Box<dyn std::error::Error>> {
        let registry = Registry::new();
        let embedder = test_embedder();
        let router = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry,
        )?;
        assert!(router.is_empty());
        let suggestions = router.suggest(
            "the notes that answer a question",
            5,
            &Usage::new(),
            &embedder,
        )?;
        assert!(suggestions.is_empty());
        Ok(())
    }

    #[test]
    fn router_empty_query_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let router = router()?;
        let embedder = test_embedder();
        for prompt in ["", "!!!", "   ---   "] {
            assert!(
                matches!(
                    router.suggest(prompt, 5, &Usage::new(), &embedder),
                    Err(RouterError::EmptyQuery)
                ),
                "`{prompt}` was accepted as a prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn router_a_candidate_list_of_zero_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let router = router()?;
        let embedder = test_embedder();
        assert!(matches!(
            router.suggest("a label", 0, &Usage::new(), &embedder),
            Err(RouterError::Config { field: "k", .. })
        ));
        Ok(())
    }

    #[test]
    fn router_refuses_a_model_mismatch() -> Result<(), Box<dyn std::error::Error>> {
        let router = router()?;
        let next = next_version(LOCAL_MODEL_VERSION + 1)?;
        let error = router
            .suggest("the notes that answer a question", 5, &Usage::new(), &next)
            .err()
            .ok_or("a query embedded under another model was accepted")?;
        match &error {
            RouterError::ModelMismatch { index, query } => {
                assert_eq!(index.id(), LOCAL_MODEL_ID);
                assert_eq!(index.version(), LOCAL_MODEL_VERSION);
                assert_eq!(query.version(), LOCAL_MODEL_VERSION + 1);
                let message = error.to_string();
                assert!(message.contains(&format!("{LOCAL_MODEL_ID}@1/")));
                assert!(message.contains(&format!("{LOCAL_MODEL_ID}@2/")));
            }
            other => return Err(format!("unexpected refusal: {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn router_bm25_finds_a_near_verbatim_definition() -> Result<(), Box<dyn std::error::Error>> {
        let router = router()?;
        let embedder = test_embedder();
        let suggestions = router.suggest(
            "finding the notes and symbols that answer a question",
            TOP_K,
            &Usage::new(),
            &embedder,
        )?;
        let candidate = suggestions
            .candidates()
            .iter()
            .find(|candidate| candidate.name().to_string() == "category/retrieval")
            .ok_or("the near-verbatim definition did not find its term")?;
        assert_eq!(candidate.signals().bm25_rank, Some(1));
        assert!(candidate.signals().bm25_score > 0.0);
        Ok(())
    }

    #[test]
    fn the_bm25_score_is_bit_stable() -> Result<(), Box<dyn std::error::Error>> {
        // A fixed corpus whose idf and denominator both differ in the last bit
        // from their ln_1p and fused spellings. The pinned bits are the base
        // formula's score for document 0, so a change to either shows here.
        let lengths = [1usize, 1, 2, 2, 2];
        let mut docs = Vec::new();
        for (index, length) in lengths.into_iter().enumerate() {
            docs.push(Doc {
                term: TermId::nth(index),
                name: Name::new(crate::replen_labels::Key::Tag, format!("alpha-{index}"))?,
                definition: None,
                aliases: Vec::new(),
                parent: None,
                text: String::from("alpha"),
                tf: BTreeMap::from([(String::from("alpha"), 1)]),
                length,
            });
        }
        let bm25 = Bm25::build(&docs);
        let scores = bm25.scores(&docs, &[String::from("alpha")], &RouterConfig::default());
        let first = scores.first().ok_or("the corpus produced no score")?;
        assert_eq!(first.0, 0, "document 0 did not score first");
        assert_eq!(first.1.to_bits(), 0x3fba_4fb1_c0dd_692e);
        Ok(())
    }

    #[test]
    fn router_signals_explain_a_match() -> Result<(), Box<dyn std::error::Error>> {
        let router = router()?;
        let embedder = test_embedder();
        let suggestions = router.suggest(
            "walking a project and hashing its files into a graph",
            TOP_K,
            &Usage::new(),
            &embedder,
        )?;
        let candidate = suggestions
            .candidates()
            .first()
            .ok_or("the prompt returned no candidate")?;
        let signals = candidate.signals();
        assert!(
            signals.bm25_rank.is_some(),
            "the BM25 signal was not recorded"
        );
        assert!(
            signals.embedding_rank.is_some(),
            "the embedding signal was not recorded"
        );
        assert_eq!(signals.legs(), 2);
        let explanation = candidate.explain();
        assert!(explanation.contains("bm25 rank"), "{explanation}");
        assert!(explanation.contains("embedding rank"), "{explanation}");
        assert!(
            explanation.contains(candidate.name().value()),
            "{explanation}"
        );
        assert!(
            candidate.definition().is_some_and(|text| !text.is_empty()),
            "the candidate carries no definition"
        );
        Ok(())
    }

    #[test]
    fn router_the_pinned_model_is_the_identity_the_trace_carries()
    -> Result<(), Box<dyn std::error::Error>> {
        // The two halves of the item meet here. `replen-embed` owns the pinned
        // model; this crate owns the trait; the impl between them is what makes
        // the router's headline true. The assertion is not "a vector came
        // back": it is that the identity `replen-embed` pins is the identity the
        // index, the answer and the candidate's explanation all carry.
        let embedder = LocalEmbedder::pinned();
        let pinned = ModelIdentity::from(crate::replen_embed::ModelIdentity::local());
        let router = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry()?,
        )?;
        assert_eq!(router.model(), Some(&pinned));

        let suggestions = router.suggest(
            "find the notes and symbols that answer a question",
            TOP_K,
            &Usage::new(),
            &embedder,
        )?;
        assert_eq!(suggestions.model(), &pinned);
        let candidate = suggestions
            .candidates()
            .iter()
            .find(|candidate| candidate.name().to_string() == "category/retrieval")
            .ok_or("the pinned model did not retrieve the golden answer")?;
        assert!(
            candidate.signals().embedding_rank.is_some(),
            "the real embedder did not enter the embedding leg"
        );
        assert!(candidate.signals().cosine > 0.0);
        assert_eq!(candidate.model(), &pinned);
        let explained = candidate.explain();
        assert!(
            explained.contains(&format!("{LOCAL_MODEL_ID}@{LOCAL_MODEL_VERSION}/")),
            "the trace does not name the model that produced the cosine: {explained}"
        );
        Ok(())
    }

    #[test]
    fn router_alias_expansion_is_deterministic_and_bounded()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = Registry::new();
        registry.define(
            TermSpec::new(Name::parse("tag/alpha")?)
                .with_definition("the first test tag")
                .with_aliases(vec![String::from("work credits")]),
        )?;
        registry.define(
            TermSpec::new(Name::parse("tag/beta")?)
                .with_definition("the second test tag")
                .with_aliases(vec![String::from("spend")]),
        )?;
        let embedder = test_embedder();

        let bounded = RouterConfig {
            max_alias_expansions: 1,
            min_similarity: 0.99,
            ..RouterConfig::default()
        };
        let router = router_with(bounded, Thresholds::default(), &embedder, &registry)?;
        let suggestions = router.suggest("work credits spend", 5, &Usage::new(), &embedder)?;
        let alias_hits = suggestions
            .candidates()
            .iter()
            .filter(|candidate| candidate.signals().alias)
            .count();
        assert_eq!(
            alias_hits, 1,
            "one expansion was allowed and {alias_hits} ran"
        );

        let unbounded = RouterConfig {
            max_alias_expansions: 2,
            min_similarity: 0.99,
            ..RouterConfig::default()
        };
        let router = router_with(unbounded, Thresholds::default(), &embedder, &registry)?;
        let first = router.suggest("work credits spend", 5, &Usage::new(), &embedder)?;
        let second = router.suggest("work credits spend", 5, &Usage::new(), &embedder)?;
        assert_eq!(first, second, "two suggestions of one prompt disagreed");
        assert_eq!(
            first
                .candidates()
                .iter()
                .filter(|candidate| candidate.signals().alias)
                .count(),
            2
        );
        Ok(())
    }

    #[test]
    fn router_parent_expansion_is_one_bounded_hop() -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = Registry::new();
        let parent = Name::parse("category/governance")?;
        let child = Name::parse("category/agentic")?;
        let parent_id =
            registry.define(TermSpec::new(parent).with_definition("records of ownership"))?;
        let child_id = registry.define(
            TermSpec::new(child)
                .with_definition("routing a prompt to the closest label in the palette")
                .with_parent(Name::parse("category/governance")?),
        )?;
        let embedder = test_embedder();
        let prompt = "routing a prompt to the closest label";

        let without = RouterConfig {
            max_parent_expansions: 0,
            // Only the BM25 leg, so the parent cannot enter on a hashing
            // coincidence; its text shares no token with the prompt.
            min_similarity: 1.0,
            ..RouterConfig::default()
        };
        let router = router_with(without, Thresholds::default(), &embedder, &registry)?;
        let suggestions = router.suggest(prompt, 5, &Usage::new(), &embedder)?;
        assert!(
            suggestions
                .candidates()
                .iter()
                .all(|candidate| candidate.term() != parent_id),
            "a parent was expanded with the expansion switched off"
        );

        let with = RouterConfig {
            max_parent_expansions: 1,
            min_similarity: 1.0,
            ..RouterConfig::default()
        };
        let router = router_with(with, Thresholds::default(), &embedder, &registry)?;
        let first = router.suggest(prompt, 5, &Usage::new(), &embedder)?;
        let second = router.suggest(prompt, 5, &Usage::new(), &embedder)?;
        assert_eq!(first, second, "two parent expansions disagreed");
        let expanded = first
            .candidates()
            .iter()
            .find(|candidate| candidate.term() == parent_id)
            .ok_or("the parent of a matching term was not offered")?;
        assert_eq!(expanded.signals().parent_of, Some(child_id));
        Ok(())
    }

    #[test]
    fn router_golden_prompts_are_not_copied_from_the_registry()
    -> Result<(), Box<dyn std::error::Error>> {
        // The failure this closes is a golden set made of the indexed text: a
        // prompt that repeats the definition measures whether the label is in
        // the registry, not whether a caller's wording reaches it. Definitions
        // and examples are checked in both directions; an alias is not, because
        // a caller using the alias is exactly what the alias leg exists for.
        let registry = registry()?;
        for case in GOLDEN {
            let entry = registry
                .entries()
                .find(|entry| entry.name().to_string() == case.expected)
                .ok_or_else(|| format!("`{}` is not in the registry", case.expected))?;
            let prompt = case.prompt.to_lowercase();
            let texts = entry.definition().into_iter().map(str::to_lowercase).chain(
                entry
                    .examples()
                    .iter()
                    .map(|example| example.to_lowercase()),
            );
            for text in texts {
                assert!(
                    !text.contains(&prompt),
                    "the prompt `{}` is copied from the indexed text `{text}`",
                    case.prompt
                );
                assert!(
                    !prompt.contains(&text),
                    "the prompt `{}` contains the indexed text `{text}` verbatim",
                    case.prompt
                );
            }
        }
        Ok(())
    }

    #[test]
    fn router_thresholds_are_calibrated_on_the_golden_set() -> Result<(), Box<dyn std::error::Error>>
    {
        let router = router()?;
        let embedder = test_embedder();
        // Calibration reads the classification, not the ranking: every indexed
        // term is offered, so an expected answer being below the weak
        // threshold is visible even when a ranking defect has already pushed it
        // out of the top five.
        let results = measure(&router, &embedder, GOLDEN, router.len())?;

        // The weak threshold is calibrated to keep every committed answer: a
        // threshold that discarded a correct answer is a threshold set too
        // high, and this is where that shows.
        for result in &results {
            assert!(
                result.rank.is_some(),
                "the golden answer `{}` for `{}` is not in the full candidate list; it scored {:?}",
                result.expected,
                result.prompt,
                result.score
            );
            assert!(
                result.strength.is_some_and(Strength::is_candidate),
                "the golden answer `{}` was classified below the weak threshold",
                result.expected
            );
        }
        // The strong threshold is reachable, so it is a class rather than a
        // decoration.
        let strong = results
            .iter()
            .filter(|result| result.strength == Some(Strength::Strong))
            .count();
        assert!(
            strong > 0,
            "no golden answer was strong, so the strong threshold classifies nothing"
        );
        Ok(())
    }

    #[test]
    fn router_top5_accuracy_meets_the_golden_floor() -> Result<(), Box<dyn std::error::Error>> {
        let router = router()?;
        let embedder = test_embedder();
        let results = measure(&router, &embedder, GOLDEN, TOP_K)?;
        for result in &results {
            println!(
                "label router {:<44} expected {:<22} rank {:<3} score {:<6} cosine {:<6} {}",
                result.prompt,
                result.expected,
                result
                    .rank
                    .map_or_else(|| String::from("-"), |rank| rank.to_string()),
                result
                    .score
                    .map_or_else(|| String::from("-"), |score| format!("{score:.3}")),
                result
                    .cosine
                    .map_or_else(|| String::from("-"), |cosine| format!("{cosine:.3}")),
                result.strength.map_or_else(
                    || String::from("none"),
                    |strength| strength.tag().to_owned()
                )
            );
        }
        println!(
            "label router total accuracy {:.4} hits {} cases {} floor {:.4}",
            accuracy(&results),
            hits(&results),
            results.len(),
            ACCURACY_FLOOR
        );
        assert!(
            meets_floor(&results),
            "the golden set measured {:.4} against a floor of {:.4}",
            accuracy(&results),
            ACCURACY_FLOOR
        );
        Ok(())
    }

    #[test]
    fn router_top5_accuracy_floor_can_fail() -> Result<(), Box<dyn std::error::Error>> {
        // The control: the same measurement over an empty index must be below
        // the floor, so the floor above is a gate and not a constant that
        // happens to be true.
        let registry = Registry::new();
        let embedder = test_embedder();
        let router = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry,
        )?;
        let results = measure(&router, &embedder, GOLDEN, TOP_K)?;
        assert_eq!(hits(&results), 0);
        assert!(!meets_floor(&results));
        Ok(())
    }

    #[test]
    fn router_a_single_leg_is_never_strong() -> Result<(), Box<dyn std::error::Error>> {
        // With the embedding leg switched off by an impossible cosine floor,
        // every match is a BM25 match and none of them may be strong: strength
        // is agreement, and one leg is not agreement.
        let config = RouterConfig {
            min_similarity: 1.0,
            ..RouterConfig::default()
        };
        let router = router_with(
            config,
            Thresholds::default(),
            &test_embedder(),
            &registry()?,
        )?;
        let embedder = test_embedder();
        let suggestions = router.suggest(
            "walking a project and hashing its files into a graph",
            TOP_K,
            &Usage::new(),
            &embedder,
        )?;
        assert!(!suggestions.is_empty());
        for candidate in suggestions.candidates() {
            assert_eq!(candidate.strength(), Strength::Weak);
            assert!(candidate.signals().embedding_rank.is_none());
        }
        Ok(())
    }

    #[test]
    fn router_refresh_reembeds_only_changed_labels() -> Result<(), Box<dyn std::error::Error>> {
        let registry = registry()?;
        let embedder = CountingEmbedder::new(test_embedder());
        let mut router = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry,
        )?;
        assert_eq!(router.len(), embedder.calls());
        let first = embedder.calls();

        let unchanged = router.refresh(&registry, &embedder)?;
        println!(
            "label router unchanged embedded={} reused={} removed={}",
            unchanged.embedded, unchanged.reused, unchanged.removed
        );
        assert_eq!(unchanged.embedded, 0);
        assert_eq!(unchanged.reused, router.len());
        assert_eq!(embedder.calls(), first);

        // One changed definition, same terms in the same order, so the ids are
        // stable and the difference is only the content.
        let mut changed = Registry::new();
        for entry in registry.entries() {
            let mut spec = TermSpec::new(entry.name().clone());
            if let Some(definition) = entry.definition() {
                let definition = if entry.name().value() == "retrieval" {
                    format!("{definition} No longer true.")
                } else {
                    definition.to_owned()
                };
                spec = spec.with_definition(definition);
            }
            spec = spec.with_aliases(entry.aliases().to_vec());
            spec = spec.with_examples(entry.examples().to_vec());
            spec = spec.with_status(entry.status());
            spec = spec.in_scope(entry.scope()).owned_by(entry.owner().clone());
            if let Some(parent) = entry.parent()
                && let Some(parent) = registry.entry(parent)
            {
                spec = spec.with_parent(parent.name().clone());
            }
            changed.define(spec)?;
        }
        let report = router.refresh(&changed, &embedder)?;
        assert_eq!(report.embedded, 1, "a reindex embedded more than the edit");
        assert_eq!(report.reused, router.len() - 1);
        assert_eq!(report.removed, 0);
        assert_eq!(embedder.calls(), first + 1);
        assert!(report.model_changed.is_none());

        // A term the registry no longer offers is reported as removed, not as
        // a stale vector nobody can see.
        let mut one = Registry::new();
        one.define(TermSpec::new(Name::parse("tag/one")?).with_definition("a single tag"))?;
        let mut small = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &one,
        )?;
        let empty = Registry::new();
        let dropped = small.refresh(&empty, &embedder)?;
        assert_eq!(dropped.removed, 1);
        assert!(small.is_empty());
        Ok(())
    }

    #[test]
    fn router_refresh_reuses_vectors_across_a_reordered_registry()
    -> Result<(), Box<dyn std::error::Error>> {
        // `TermId` is registration order, so a registry that offers the same
        // terms in reverse renumbers every one of them. A refresh keyed by id
        // re-embeds all fifteen and reports fifteen removed; a refresh keyed by
        // content reuses all fifteen and removes none. This is the claim the
        // module documentation makes, and the one the test above leaves open
        // with "same terms in the same order, so the ids are stable".
        let registry = registry()?;
        let embedder = CountingEmbedder::new(test_embedder());
        let mut router = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry,
        )?;
        let first = embedder.calls();
        assert_eq!(first, router.len(), "the first build embedded every label");

        let mut specs = Vec::new();
        for entry in registry
            .entries()
            .filter(|entry| entry.key().is_model_writable())
        {
            let mut spec = TermSpec::new(entry.name().clone());
            if let Some(definition) = entry.definition() {
                spec = spec.with_definition(definition.to_owned());
            }
            spec = spec
                .with_aliases(entry.aliases().to_vec())
                .with_examples(entry.examples().to_vec())
                .with_status(entry.status());
            spec = spec.in_scope(entry.scope()).owned_by(entry.owner().clone());
            specs.push(spec);
        }
        specs.reverse();
        let mut reordered = Registry::new();
        for spec in specs {
            reordered.define(spec)?;
        }
        assert_eq!(reordered.len(), router.len());

        // The reordering is real: the first writable label has another id in
        // the two registries, so a reuse below cannot be a lucky id.
        let id_of = |registry: &Registry| {
            registry
                .entries()
                .find(|entry| entry.name().to_string() == "category/retrieval")
                .map(crate::replen_labels::entry::Entry::id)
        };
        assert_ne!(
            id_of(&registry),
            id_of(&reordered),
            "the two registries assigned the same ids, so the reorder probes nothing"
        );

        let report = router.refresh(&reordered, &embedder)?;
        println!(
            "label router reorder embedded={} reused={} removed={}",
            report.embedded, report.reused, report.removed
        );
        assert_eq!(report.embedded, 0, "a reordered registry re-embedded");
        assert_eq!(
            report.reused, first,
            "a reordered registry did not reuse every vector"
        );
        assert_eq!(report.removed, 0, "a reordered registry reported a removal");
        assert_eq!(
            embedder.calls(),
            first,
            "a reordered refresh reached the embedder"
        );
        assert!(report.model_changed.is_none());
        Ok(())
    }

    #[test]
    fn router_refresh_reports_a_model_change() -> Result<(), Box<dyn std::error::Error>> {
        let registry = registry()?;
        let first = CountingEmbedder::new(test_embedder());
        let mut router = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &first,
            &registry,
        )?;
        let next = CountingEmbedder::new(next_version(LOCAL_MODEL_VERSION + 1)?);
        let report = router.refresh(&registry, &next)?;
        let change = report
            .model_changed
            .as_ref()
            .ok_or("a model change was not reported")?;
        assert_eq!(change.from().version(), LOCAL_MODEL_VERSION);
        assert_eq!(change.to().version(), LOCAL_MODEL_VERSION + 1);
        assert_eq!(report.embedded, router.len());
        assert_eq!(report.reused, 0);
        assert_eq!(report.removed, 0, "a model change reported a removed label");
        assert_eq!(next.calls(), router.len());
        let message = change.to_string();
        assert!(message.contains(&format!("{LOCAL_MODEL_ID}@1/")));
        assert!(message.contains(&format!("{LOCAL_MODEL_ID}@2/")));
        Ok(())
    }

    #[test]
    fn router_select_refuses_a_term_outside_the_palette() -> Result<(), Box<dyn std::error::Error>>
    {
        let router = router()?;
        let embedder = test_embedder();
        let suggestions = router.suggest(
            "find the notes and symbols that answer a question",
            TOP_K,
            &Usage::new(),
            &embedder,
        )?;
        let offered = suggestions
            .candidates()
            .first()
            .ok_or("the prompt returned no candidate")?;
        let choice = ModelChoice::parse(&offered.name().to_string(), ModelScope::Project)?;
        assert_eq!(suggestions.select(&choice)?.name(), offered.name());

        let outside = ModelChoice::parse("category/not-a-term", ModelScope::Project)?;
        let error = suggestions
            .select(&outside)
            .err()
            .ok_or("a term outside the palette was selected")?;
        let message = error.to_string();
        assert!(message.contains("category/not-a-term"), "{message}");
        assert!(message.contains(source().as_str()), "{message}");
        assert!(matches!(error, RouterError::NotASuggestion { .. }));
        Ok(())
    }

    #[test]
    fn router_select_refuses_a_protected_facet() -> Result<(), Box<dyn std::error::Error>> {
        // The router inherits the registry's string door. A model that spells a
        // core facet is refused by name before a choice can be built, so no
        // palette path can ever offer `audience`.
        let error = ModelChoice::parse("audience/public", ModelScope::Project)
            .err()
            .ok_or("a protected facet was accepted as a model choice")?;
        assert!(matches!(&error, LabelError::ProtectedFacet { found } if found == "audience"));
        assert!(error.to_string().contains("audience"));
        Ok(())
    }

    #[test]
    fn router_configuration_is_validated() -> Result<(), Box<dyn std::error::Error>> {
        for (config, field) in [
            (
                RouterConfig {
                    rrf_k: 0,
                    ..RouterConfig::default()
                },
                "rrf_k",
            ),
            (
                RouterConfig {
                    pool: 0,
                    ..RouterConfig::default()
                },
                "pool",
            ),
            (
                RouterConfig {
                    pool: MAX_POOL + 1,
                    ..RouterConfig::default()
                },
                "pool",
            ),
            (
                RouterConfig {
                    max_parent_expansions: MAX_EXPANSIONS + 1,
                    ..RouterConfig::default()
                },
                "max_parent_expansions",
            ),
            (
                RouterConfig {
                    parent_weight: 0.0,
                    ..RouterConfig::default()
                },
                "parent_weight",
            ),
            (
                RouterConfig {
                    min_similarity: 1.5,
                    ..RouterConfig::default()
                },
                "min_similarity",
            ),
        ] {
            assert!(
                matches!(config.validate(), Err(RouterError::Config { field: found, .. }) if found == field),
                "{field} was not validated"
            );
        }
        for (strong, weak) in [(0.5, 0.5), (0.0, 0.1), (1.5, 0.2), (0.9, 0.0)] {
            assert!(
                Thresholds::new(strong, weak).is_err(),
                "thresholds ({strong}, {weak}) were accepted"
            );
        }
        assert!(ModelIdentity::new("bad id", 1, 8).is_err());
        assert!(ModelIdentity::new("model", 1, 0).is_err());
        let empty = Registry::new();
        let embedder = test_embedder();
        assert!(matches!(
            Router::build(
                &empty,
                "  ",
                RouterConfig::default(),
                Thresholds::default(),
                &embedder
            ),
            Err(RouterError::Config {
                field: "source",
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn router_usage_counts_are_returned() -> Result<(), Box<dyn std::error::Error>> {
        let registry = registry()?;
        let router = router()?;
        let embedder = test_embedder();
        let retrieval = registry
            .find(&Name::parse("category/retrieval")?)
            .ok_or("the registry has no category/retrieval")?
            .id();
        let mut usage = Usage::new();
        usage.set(retrieval, 7);
        assert_eq!(usage.of(retrieval), 7);
        assert_eq!(usage.of(TermId::from_value(999)), 0);
        let suggestions = router.suggest(
            "find the notes and symbols that answer a question",
            TOP_K,
            &usage,
            &embedder,
        )?;
        let candidate = suggestions
            .candidates()
            .iter()
            .find(|candidate| candidate.term() == retrieval)
            .ok_or("the usage test lost its candidate")?;
        assert_eq!(candidate.usage(), 7);
        Ok(())
    }

    #[test]
    fn router_two_builds_answer_identically() -> Result<(), Box<dyn std::error::Error>> {
        let embedder = test_embedder();
        let first = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry()?,
        )?;
        let second = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &embedder,
            &registry()?,
        )?;
        for prompt in [
            "a decision that outlives the item that made it",
            "the event log and a replay from the beginning",
            "spending work credits and refunding a cancelled turn",
            "a prompt nobody registered",
        ] {
            let left = first.suggest(prompt, TOP_K, &Usage::new(), &embedder)?;
            let right = second.suggest(prompt, TOP_K, &Usage::new(), &embedder)?;
            assert_eq!(left, right, "two builds disagreed on `{prompt}`");
        }
        Ok(())
    }

    #[test]
    fn router_an_unrelated_prompt_returns_no_candidate() -> Result<(), Box<dyn std::error::Error>> {
        // The negative case the module documentation promises: a prompt whose
        // words appear in no definition is below the weak threshold on both
        // legs, so it returns nothing rather than the least bad guess.
        let router = router()?;
        let embedder = test_embedder();
        for prompt in [
            "zzzz qqqq xyzzy plugh",
            "lorem ipsum dolor sit amet consectetur",
        ] {
            let suggestions = router.suggest(prompt, TOP_K, &Usage::new(), &embedder)?;
            assert!(
                suggestions.is_empty(),
                "`{prompt}` returned {:?}",
                suggestions
                    .candidates()
                    .iter()
                    .map(|candidate| (
                        candidate.name().to_string(),
                        candidate.score(),
                        candidate.signals().cosine,
                        candidate.signals().embedding_rank,
                    ))
                    .collect::<Vec<_>>()
            );
        }
        Ok(())
    }

    #[test]
    fn router_a_failed_refresh_keeps_the_previous_index() -> Result<(), Box<dyn std::error::Error>>
    {
        // `refresh` promises that the work happens before the index is
        // replaced. A failing embed on the first changed label is the cheapest
        // way to falsify that promise if it were false.
        struct Flaky {
            inner: LocalEmbedder,
            fail: Cell<bool>,
        }

        impl Embedder for Flaky {
            fn model(&self) -> ModelIdentity {
                Embedder::model(&self.inner)
            }

            fn embed(&self, text: &str) -> Result<Vec<f32>, RouterError> {
                if self.fail.get() {
                    return Err(RouterError::Embedding {
                        model: Embedder::model(&self.inner),
                        reason: String::from("planted by the failed-refresh control"),
                    });
                }
                Embedder::embed(&self.inner, text)
            }
        }

        let registry = registry()?;
        let flaky = Flaky {
            inner: test_embedder(),
            fail: Cell::new(false),
        };
        let mut router = router_with(
            RouterConfig::default(),
            Thresholds::default(),
            &flaky,
            &registry,
        )?;
        let prompt = "find the notes and symbols that answer a question";
        let before = router.suggest(prompt, TOP_K, &Usage::new(), &flaky)?;
        let length = router.len();

        // Change one definition, so the refresh must call the embedder.
        let mut changed = Registry::new();
        for entry in registry.entries() {
            let mut spec = TermSpec::new(entry.name().clone());
            if let Some(definition) = entry.definition() {
                let definition = if entry.name().value() == "retrieval" {
                    format!("{definition} Planted edit.")
                } else {
                    definition.to_owned()
                };
                spec = spec.with_definition(definition);
            }
            spec = spec.with_aliases(entry.aliases().to_vec());
            spec = spec.with_examples(entry.examples().to_vec());
            spec = spec.with_status(entry.status());
            spec = spec.in_scope(entry.scope()).owned_by(entry.owner().clone());
            changed.define(spec)?;
        }
        flaky.fail.set(true);
        assert!(router.refresh(&changed, &flaky).is_err());
        assert_eq!(router.len(), length);
        assert_eq!(router.model(), Some(&flaky.model()));
        flaky.fail.set(false);
        let after = router.suggest(prompt, TOP_K, &Usage::new(), &flaky)?;
        assert_eq!(before, after, "a failed refresh changed an answer");
        Ok(())
    }
}
