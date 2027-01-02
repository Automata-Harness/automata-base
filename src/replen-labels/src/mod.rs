//! The label registry and the semantic router.
//!
//! This crate is the vocabulary every later query and every model annotation
//! reads. It answers three questions and refuses to answer a fourth:
//!
//! 1. what may be said about a node, as a term with a definition and instances;
//! 2. who may say it, by layer;
//! 3. what a spelling means now, after aliases and merges.
//!
//! The fourth - "what does this word mean" for a word nobody registered - has no
//! answer here on purpose. A vocabulary that quietly accepts a new word is a
//! vocabulary nobody can query.
//!
//! The [`router`] is how a prompt finds the terms: two retrieval legs over the
//! same text, fused by rank, with a threshold band and an explanation per
//! candidate. It proposes and never assigns - it takes `&Registry` and returns
//! no [`Assignment`] - so it cannot become a second, ungoverned vocabulary.
//!
//! # Three layers, and the boundary is the point
//!
//! | Layer | Keys | Who writes it |
//! |---|---|---|
//! | core | `kind`, `audience`, `doc_status`, `language`, `project`, `origin`, `confidence`, `state` | a derivation or a human, never a model |
//! | curated | `category`, `domain`, `subsystem`, `doc_kind` | a human; a model selects from [`Registry::candidates`] and proposes |
//! | open | `tag/<slug>` | a model, immediately, in session or project scope |
//!
//! ## The core facets are unassignable from the model path, not merely checked
//!
//! The public model path is [`Registry::assign_confirmed`], and its argument is
//! a [`Confirmed`], which only a [`LabelValidator`] and a [`HumanGate`] can
//! produce. Under it, the crate-private `assign_from_model` takes a
//! [`ModelChoice`]. A `ModelChoice` holds a [`ModelKey`], which has exactly two
//! variants - [`ModelKey::Curated`] and [`ModelKey::Tag`]. There is no facet
//! variant, no `From<Facet>` and no public field, so **there is no expression
//! that builds a model choice naming `audience`**. A future writer cannot
//! forget to check, because there is nothing to check: the type has no room for
//! the value.
//!
//! The other half is the assignment. Each door fixes its own provenance, and
//! [`Provenance::AiProposed`] is produced by the crate-private
//! `assign_from_model` alone, which only [`Registry::assign_confirmed`] calls.
//! So a core facet is never attached with an `ai_proposed` provenance, a judged
//! facet never without a human, and a derived facet is never attributed to a
//! model: not because a rule says so, but because no public function pairs
//! them.
//!
//! [`ModelChoice::parse`] does refuse a facet by name, with
//! [`LabelError::ProtectedFacet`]. That refusal is an explanation for the model,
//! not the boundary - see the [`choice`] module, which states the difference and
//! carries the `compile_fail` examples that hold it.
//!
//! # The projection and the proposal cycle
//!
//! Five core facets are columns a writer already holds, and they are projected
//! by [`Registry::assign_derived_facts`]: deterministic, no model, no suggester,
//! in the same pass that writes the node's rows. The other three judged facets -
//! `category`, `domain`, `subsystem` - go through [`LabelValidator`] and
//! [`HumanGate`] before [`Registry::assign_confirmed`] attaches anything.
//!
//! Neither path can attach a core facet on a model's word. The projection reads
//! a column; the proposal holds a [`ModelChoice`], whose key has no facet in it.
//! The two are not interchangeable, and that is the point.
//!
//! # A duplicate becomes an alias
//!
//! [`Registry::propose`] is rung 3 of the determinism boundary (SPEC section 4):
//! a function decides, never a model. A proposal whose value folds to an
//! existing term's value is a duplicate; a proposal whose *definition* matches
//! an existing term's is the same idea under another word. Both record the
//! proposed spelling as an alias of the existing term. Neither creates a second
//! label, and the spelling is kept as written because it is the evidence of what
//! the model meant.
//!
//! # History is an edge, never a delete
//!
//! [`Registry::merge`] retires the term it absorbs, points its `replaced_by` at
//! the successor, copies its spellings onto the successor as aliases, and
//! records the absorbed term on the successor's `merged_from`. The registry's
//! entries are an append-only vector, so the old id keeps resolving to its own
//! row - status `deprecated`, definition intact - and keeps naming what replaced
//! it. A lookup by the old name finds the live successor.
//!
//! # A canonical label has earned it
//!
//! [`Status::Canonical`] is not a mood: a canonical term has a definition and at
//! least [`EXAMPLES_REQUIRED`] examples, and [`Entry`]'s only constructor
//! refuses anything else. There is no warning path and no flag that skips it, so
//! "canonical without examples" is not a state this crate can hold.
//!
//! # There is no clock and no database here
//!
//! Every timestamp is a parameter, so a replay of the same events produces the
//! same registry twice. The registry decides whether and how a term may be
//! attached and returns the [`crate::replen_graph::NodeLabelSpec`] to write; the graph
//! owns the row.
//!
//! # Example
//!
//! ```no_run
//! use replen_base::replen_graph::NodeRef;
//! use replen_base::replen_labels::{
//!     AssignmentProposal, Confidence, HumanGate, LabelValidator, ModelChoice, ModelScope, Name,
//!     Offered, Palette, Registry, Strength, Timestamp,
//! };
//!
//! let manifest = std::path::Path::new(replen_base::replen_labels::WORKSPACE_MARKER).join("labels.toml");
//! let mut registry = replen_base::replen_labels::format::load(&std::fs::read_to_string(manifest)?)?;
//! let choice = ModelChoice::parse("category/retrieval", ModelScope::Project)?;
//! let palette = Palette::new(
//!     1,
//!     vec![Offered::new(choice.name()?, 0.812, Strength::Strong)?],
//! )?;
//! let node = NodeRef::Note {
//!     path: String::from("records/adr/0003.md"),
//! };
//! let proposal = AssignmentProposal::new(
//!     node,
//!     palette,
//!     choice,
//!     "deepseek-v4.1-flash",
//!     Confidence::permille(700)?,
//!     "the note names the retrieval pipeline",
//! )?;
//! let reviewed = LabelValidator::new().validate(&registry, &proposal)?;
//! let confirmed = HumanGate::new("alice")?.confirm(reviewed);
//! let judged = registry.assign_confirmed(&confirmed, Timestamp::unix(1_763_000_000))?;
//! let row = judged.assignment().node_label();
//! let name = Name::parse("audience/public")?;
//! # let _ = (row, name);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod assignment;
pub mod choice;
pub mod entry;
pub mod error;
pub mod format;
pub mod judgement;
pub mod key;
pub mod projection;
pub mod registry;
pub mod router;

/// The workspace marker's name, re-exported so a reader can build a path
/// without spelling the directory again.
pub use crate::replen_core::WORKSPACE_MARKER;
pub use assignment::{Actor, Assignment, Confidence, Evidence, Provenance};
pub use choice::{ModelChoice, ModelKey, ModelScope};
pub use entry::{
    Cardinality, EXAMPLES_REQUIRED, Entry, Owner, Retirement, Scope, Status, TermId, TermSpec,
    Timestamp,
};
pub use error::{LabelError, Missing};
pub use judgement::{
    AssignmentProposal, Confirmed, HumanGate, JUDGED_KEYS, JudgedAssignment, LabelValidator,
    MAX_OFFERED, Offered, Palette, Reviewed, Violation, Violations,
};
pub use key::{CuratedKey, Facet, Key, Layer, MAX_SLUG, Name, is_slug, slugify};
pub use projection::{PROJECTED_FACETS, projected, projected_facet};
pub use registry::{Merge, Proposal, Registry};

pub use router::{
    Candidate, Embedder, ModelChange, ModelIdentity, Reindex, Router, RouterConfig, RouterError,
    Signals, Strength, Suggestions, Thresholds, Usage,
};
