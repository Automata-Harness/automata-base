//! The proposal cycle for the three judged facets.
//!
//! `category`, `domain` and `subsystem` are judgements. The suggester offers the
//! model a bounded list with scores, the model answers with one selection or a
//! new term, a validator checks the answer, and a human confirms it before
//! anything is attached. That is SPEC section 4's rung 4, and the shape is
//! `replen-decide`'s: a proposal, a validator, a human gate.
//!
//! ```text
//! suggester (replen-labels)  ->  Palette: at most k candidates, with scores
//!         |
//!         +-> model answers   ->  AssignmentProposal (a ModelChoice)
//!                                     |
//!                                 LabelValidator  ->  Reviewed, or every violation
//!                                     |
//!                                 HumanGate       ->  Confirmed
//!                                     |
//!                                 Registry::assign_confirmed -> Assignment
//! ```
//!
//! # The wall is still the type
//!
//! The proposal holds a [`ModelChoice`], whose key is a [`ModelKey`].
//! `audience` is not a value that type can carry, so no step in this cycle can
//! be handed a core facet to attach. The validator is not the boundary: it
//! checks the *judgement* - is the selection one of the candidates, is the list
//! the size the suggester returned - and a future writer who deleted it would
//! still be unable to name a facet.
//!
//! # The cycle is the only public model path
//!
//! The raw door, `Registry::assign_from_model`, is crate-private. Outside this
//! crate, [`Registry::assign_confirmed`] is the only function that attaches a
//! model's answer, and its argument is a [`Confirmed`], which only
//! [`HumanGate::confirm`] can build from a [`Reviewed`], which only
//! [`LabelValidator::validate`] returns. A judged facet therefore cannot be
//! attached from a bare [`ModelChoice`]:
//!
//! ```compile_fail,E0308
//! use replen_base::replen_labels::{ModelChoice, ModelScope, Registry, Timestamp};
//!
//! // `assign_confirmed` takes a `Confirmed`, not a bare choice: the validator
//! // and the named human are the argument's type, not a step a caller may skip.
//! let registry = Registry::new();
//! let choice = ModelChoice::parse("category/retrieval", ModelScope::Project).unwrap();
//! let _ = registry.assign_confirmed(&choice, Timestamp::unix(0));
//! ```
//!
//! # A new term starts proposed
//!
//! [`Registry::assign_confirmed`] runs the choice through
//! [`Registry::propose`] first. A term nobody registered is created with
//! [`Status::Proposed`](crate::replen_labels::Status::Proposed), a duplicate becomes an alias,
//! and an exact duplicate is the same term. Only then is the assignment built,
//! so the graph never holds a label the vocabulary has not admitted.
//!
//! # The cycle is data, not an engine
//!
//! This crate cannot depend on `replen-decide` - the census fixes the dependency
//! set, and `replen-decide` owns the engine that asks a model and records the
//! events. What is here is the four typed pieces the engine drives: the
//! proposal, the validator, the gate and the assignment. A caller holding a
//! `Confirmed` is the only thing that can reach the attach step.

use core::fmt;

use crate::replen_graph::NodeRef;

use crate::replen_labels::assignment::{Assignment, Confidence, Evidence};
use crate::replen_labels::choice::{ModelChoice, ModelKey};
use crate::replen_labels::entry::Timestamp;
use crate::replen_labels::error::LabelError;
use crate::replen_labels::key::{CuratedKey, Name};
use crate::replen_labels::registry::{Proposal, Registry};
use crate::replen_labels::router::{Candidate, Strength, Suggestions};

/// The three curated keys a model may be asked to judge.
///
/// `doc_kind` is curated too, but its value is the document's own kind - an ADR
/// versus a report - and this cycle is about what the work is. A model that
/// wants a new kind proposes a term like any other curator; it does not answer
/// this question.
pub const JUDGED_KEYS: [CuratedKey; 3] = [
    CuratedKey::Category,
    CuratedKey::Domain,
    CuratedKey::Subsystem,
];

/// The largest candidate list a proposal may carry.
///
/// The suggester's `k` is a caller's number, so it is bounded here as well: a
/// proposal that recorded a thousand candidates would not be a proposal a human
/// can read, and the bound belongs with the type that has to be read.
pub const MAX_OFFERED: usize = 16;

/// Whether `key` is one of the three judged facets.
#[must_use]
pub fn is_judged(key: ModelKey) -> bool {
    matches!(key, ModelKey::Curated(curated) if JUDGED_KEYS.contains(&curated))
}

/// One candidate the suggester put in front of the model.
///
/// Kept rather than summarised: a proposal has to show what the model was
/// actually offered, with the score and strength the suggester computed, so a
/// human can see whether the answer was reasonable and a later reviewer can see
/// why the label exists.
#[derive(Clone, PartialEq, Debug)]
pub struct Offered {
    name: Name,
    score: f64,
    strength: Strength,
}

impl Offered {
    /// Record `name` as a candidate with `score` and `strength`.
    ///
    /// # Errors
    ///
    /// Returns [`LabelError::Score`] when `score` is not a number in `[0, 1]`.
    /// The router normalises its scores, so this only refuses a palette a caller
    /// assembled by hand.
    pub fn new(name: Name, score: f64, strength: Strength) -> Result<Self, LabelError> {
        if !score.is_finite() || !(0.0..=1.0).contains(&score) {
            return Err(LabelError::Score { value: score });
        }
        Ok(Self {
            name,
            score,
            strength,
        })
    }

    /// Record a candidate the router produced.
    ///
    /// Infallible in practice: a [`Candidate`] carries the router's own
    /// normalised score, which is in `[0, 1]` by construction.
    ///
    /// # Errors
    ///
    /// Returns [`LabelError::Score`] if the candidate carries a score outside
    /// `[0, 1]`, which would be a router bug rather than a proposal one.
    pub fn from_candidate(candidate: &Candidate) -> Result<Self, LabelError> {
        Self::new(
            candidate.name().clone(),
            candidate.score(),
            candidate.strength(),
        )
    }

    /// The term offered.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// The suggester's fused score, in `[0, 1]`.
    #[must_use]
    pub const fn score(&self) -> f64 {
        self.score
    }

    /// How strongly the score says "this is the label".
    #[must_use]
    pub const fn strength(&self) -> Strength {
        self.strength
    }
}

/// The bounded list a model was shown, kept with the proposal.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Palette {
    k: usize,
    offered: Vec<Offered>,
}

impl Palette {
    /// A palette of at most `k` candidates.
    ///
    /// # Errors
    ///
    /// Returns [`LabelError::Palette`] when `k` is zero or above
    /// [`MAX_OFFERED`], or when more candidates were recorded than `k` allows.
    pub fn new(k: usize, offered: Vec<Offered>) -> Result<Self, LabelError> {
        if k == 0 {
            return Err(LabelError::Palette {
                reason: "a list of zero candidates asks the model for nothing",
            });
        }
        if k > MAX_OFFERED {
            return Err(LabelError::Palette {
                reason: "the candidate list is capped at `MAX_OFFERED`",
            });
        }
        if offered.len() > k {
            return Err(LabelError::Palette {
                reason: "more candidates were recorded than the suggester was asked for",
            });
        }
        Ok(Self { k, offered })
    }

    /// The palette the suggester actually returned for a request of `k`.
    ///
    /// # Errors
    ///
    /// Returns [`LabelError::Score`] for a candidate the router could not have
    /// produced, and [`LabelError::Palette`] when the list is longer than `k`.
    pub fn from_suggestions(suggestions: &Suggestions, k: usize) -> Result<Self, LabelError> {
        let offered = suggestions
            .candidates()
            .iter()
            .map(Offered::from_candidate)
            .collect::<Result<Vec<Offered>, LabelError>>()?;
        Self::new(k, offered)
    }

    /// How many candidates the model was asked for.
    #[must_use]
    pub const fn k(&self) -> usize {
        self.k
    }

    /// How many candidates were returned.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.offered.len()
    }

    /// Whether the suggester found nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.offered.is_empty()
    }

    /// The candidates, best first.
    #[must_use]
    pub fn offered(&self) -> &[Offered] {
        &self.offered
    }

    /// Whether `name` is one of the candidates, by name.
    #[must_use]
    pub fn contains(&self, name: &Name) -> bool {
        self.offered.iter().any(|offered| &offered.name == name)
    }

    /// The candidate line a record carries: `name (0.812, strong), ...`.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.offered.is_empty() {
            return String::from("no candidate");
        }
        self.offered
            .iter()
            .map(|offered| {
                format!(
                    "{} ({:.3}, {})",
                    offered.name, offered.score, offered.strength
                )
            })
            .collect::<Vec<String>>()
            .join(", ")
    }
}

/// What a model answers for one judged facet of one node.
///
/// The only key it can carry is a [`ModelChoice`]'s, so a core facet is not a
/// value this type can hold. The rest is the record: which node, what was
/// offered, who answered, how sure it said it was, and why.
#[derive(Clone, PartialEq, Debug)]
pub struct AssignmentProposal {
    node: NodeRef,
    palette: Palette,
    choice: ModelChoice,
    model: String,
    confidence: Confidence,
    rationale: String,
}

impl AssignmentProposal {
    /// A model's answer for `node`, chosen from `palette`.
    ///
    /// # Errors
    ///
    /// Returns [`LabelError::NotJudged`] when the choice names a key this cycle
    /// does not judge, and [`LabelError::Empty`] when the model or the rationale
    /// is blank. The rationale is not decoration: it is the only part of the
    /// record a human can disagree with before confirming.
    pub fn new(
        node: NodeRef,
        palette: Palette,
        choice: ModelChoice,
        model: impl Into<String>,
        confidence: Confidence,
        rationale: impl Into<String>,
    ) -> Result<Self, LabelError> {
        if !is_judged(choice.key()) {
            return Err(LabelError::NotJudged {
                key: choice.key().key(),
            });
        }
        let model = model.into();
        if model.trim().is_empty() {
            return Err(LabelError::Empty { field: "model" });
        }
        let rationale = rationale.into();
        if rationale.trim().is_empty() {
            return Err(LabelError::Empty { field: "rationale" });
        }
        Ok(Self {
            node,
            palette,
            choice,
            model,
            confidence,
            rationale,
        })
    }

    /// The node the answer is about.
    #[must_use]
    pub const fn node(&self) -> &NodeRef {
        &self.node
    }

    /// What the model was shown.
    #[must_use]
    pub const fn palette(&self) -> &Palette {
        &self.palette
    }

    /// What the model chose or proposed.
    #[must_use]
    pub const fn choice(&self) -> &ModelChoice {
        &self.choice
    }

    /// The model that answered, by the provider's identifier for it.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// How sure the model said it was.
    #[must_use]
    pub const fn confidence(&self) -> Confidence {
        self.confidence
    }

    /// Why, in the model's words.
    #[must_use]
    pub fn rationale(&self) -> &str {
        &self.rationale
    }
}

/// One reason a proposal was not accepted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Violation {
    /// The palette names more candidates than the cap allows.
    PaletteTooLarge {
        /// How many were asked for.
        k: usize,
        /// The cap.
        max: usize,
    },
    /// The palette carries more candidates than were asked for.
    MoreOfferedThanAsked {
        /// How many were recorded.
        offered: usize,
        /// How many were asked for.
        k: usize,
    },
    /// The model selected a term that exists but was not in the palette.
    ///
    /// A new term is allowed - the model may propose one - but a term the
    /// registry already holds and the suggester did not show is a selection
    /// nobody offered, and accepting it would let a model reach past the list it
    /// was given.
    SelectionOutsidePalette {
        /// The term the choice names.
        name: String,
    },
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PaletteTooLarge { k, max } => {
                write!(f, "the palette asks for {k} candidates; the cap is {max}")
            }
            Self::MoreOfferedThanAsked { offered, k } => {
                write!(f, "{offered} candidates were recorded for a list of {k}")
            }
            Self::SelectionOutsidePalette { name } => write!(
                f,
                "`{name}` was not among the candidates the suggester offered: select one of them, \
                 or propose a new term"
            ),
        }
    }
}

/// Every reason a proposal was not accepted.
///
/// Every violation, not the first, for the same reason `replen-decide` lists all
/// six checks: one retry should be able to fix them all.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Violations(Vec<Violation>);

impl Violations {
    /// The violations, in the order they were found.
    #[must_use]
    pub fn as_slice(&self) -> &[Violation] {
        &self.0
    }

    /// Whether there were none, which cannot happen for a value that exists.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<Violation>> for Violations {
    fn from(violations: Vec<Violation>) -> Self {
        Self(violations)
    }
}

impl fmt::Display for Violations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, violation) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{violation}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Violations {}

/// The validator: the checks a model's answer has to pass.
///
/// One instance exists for the process; it holds the cap and nothing else, so it
/// cannot depend on the answer it is checking.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LabelValidator {
    max_offered: usize,
}

impl Default for LabelValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl LabelValidator {
    /// The validator with the standard cap.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_offered: MAX_OFFERED,
        }
    }

    /// The validator with a tighter cap, for a caller that wants fewer
    /// candidates in a record.
    #[must_use]
    pub const fn with_max_offered(mut self, max_offered: usize) -> Self {
        self.max_offered = max_offered;
        self
    }

    /// Check `proposal` against `registry`.
    ///
    /// # Errors
    ///
    /// Returns every [`Violation`] found. An empty list is impossible: a
    /// `Violations` value exists only when there is at least one, because
    /// `Ok` is the other arm.
    pub fn validate(
        &self,
        registry: &Registry,
        proposal: &AssignmentProposal,
    ) -> Result<Reviewed, Violations> {
        let mut violations = Vec::new();
        let palette = proposal.palette();
        if palette.k() > self.max_offered {
            violations.push(Violation::PaletteTooLarge {
                k: palette.k(),
                max: self.max_offered,
            });
        }
        if palette.len() > palette.k() {
            violations.push(Violation::MoreOfferedThanAsked {
                offered: palette.len(),
                k: palette.k(),
            });
        }

        // The suggester's ids are the authority, not the spellings: a model may
        // answer with an alias the router showed beside the canonical name.
        if let Some(chosen) =
            registry.lookup(proposal.choice().key().key(), proposal.choice().slug())
        {
            let offered = palette.offered().iter().any(|candidate| {
                registry.lookup(candidate.name().key(), candidate.name().value()) == Some(chosen)
            });
            if !offered {
                violations.push(Violation::SelectionOutsidePalette {
                    name: proposal.choice().name().map_or_else(
                        |_| format!("{}/{}", proposal.choice().key(), proposal.choice().raw()),
                        |name| name.to_string(),
                    ),
                });
            }
        }

        if violations.is_empty() {
            Ok(Reviewed {
                proposal: proposal.clone(),
            })
        } else {
            Err(Violations(violations))
        }
    }
}

/// A proposal that passed the validator.
///
/// Private fields and no public constructor: [`LabelValidator::validate`] is the
/// only function that returns one, so the gate cannot be reached without the
/// checks.
#[derive(Clone, PartialEq, Debug)]
pub struct Reviewed {
    proposal: AssignmentProposal,
}

impl Reviewed {
    /// The proposal that passed.
    #[must_use]
    pub const fn proposal(&self) -> &AssignmentProposal {
        &self.proposal
    }
}

/// The human gate: the one thing that turns a reviewed proposal into an
/// assignment.
///
/// A named human, not a role and not a boolean. A `Confirmed` value exists only
/// as the return of [`HumanGate::confirm`], so "the model assigned it" is not a
/// state this crate can reach.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HumanGate {
    human: String,
}

impl HumanGate {
    /// A gate for `human`.
    ///
    /// # Errors
    ///
    /// Returns [`LabelError::Empty`] when the name is blank: a gate nobody is
    /// behind is not a gate.
    pub fn new(human: impl Into<String>) -> Result<Self, LabelError> {
        let human = human.into();
        if human.trim().is_empty() {
            return Err(LabelError::Empty {
                field: "confirming human",
            });
        }
        Ok(Self { human })
    }

    /// The human who will be recorded.
    #[must_use]
    pub fn human(&self) -> &str {
        &self.human
    }

    /// Confirm a reviewed proposal.
    #[must_use]
    pub fn confirm(&self, reviewed: Reviewed) -> Confirmed {
        Confirmed {
            proposal: reviewed.proposal,
            reviewer: self.human.clone(),
        }
    }
}

/// A proposal a human has confirmed.
#[derive(Clone, PartialEq, Debug)]
pub struct Confirmed {
    proposal: AssignmentProposal,
    reviewer: String,
}

impl Confirmed {
    /// The confirmed proposal.
    #[must_use]
    pub const fn proposal(&self) -> &AssignmentProposal {
        &self.proposal
    }

    /// The human who confirmed it.
    #[must_use]
    pub fn reviewer(&self) -> &str {
        &self.reviewer
    }
}

/// What the cycle attached, and what it did to the vocabulary.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct JudgedAssignment {
    assignment: Assignment,
    outcome: Proposal,
}

impl JudgedAssignment {
    /// The label that was attached.
    #[must_use]
    pub const fn assignment(&self) -> &Assignment {
        &self.assignment
    }

    /// Whether the term was created, aliased or already present.
    #[must_use]
    pub const fn outcome(&self) -> &Proposal {
        &self.outcome
    }
}

impl Registry {
    /// Attach a confirmed proposal.
    ///
    /// The term is proposed first, so a new value starts
    /// [`Status::Proposed`](crate::replen_labels::Status::Proposed) and a duplicate becomes an
    /// alias rather than a second label. The assignment is then built through
    /// the crate-private `assign_from_model`, the only door that records
    /// [`Provenance::AiProposed`](crate::replen_labels::Provenance::AiProposed); its evidence
    /// carries the palette with its scores, the model's rationale, and the
    /// human who confirmed it.
    ///
    /// # Errors
    ///
    /// Returns the registry's refusal when the term cannot be created or
    /// attached, and [`LabelError::Empty`] when an evidence note would be blank.
    pub fn assign_confirmed(
        &mut self,
        confirmed: &Confirmed,
        at: Timestamp,
    ) -> Result<JudgedAssignment, LabelError> {
        let proposal = confirmed.proposal();
        let outcome = self.propose(proposal.choice())?;
        let term = self.live(outcome.term())?.name().to_string();
        let note = format!(
            "`{}` answered `{}` for {} from {} candidate(s) [{}]; {} confirmed: {}",
            proposal.model(),
            proposal.choice(),
            describe(proposal.node()),
            proposal.palette().len(),
            proposal.palette().describe(),
            confirmed.reviewer(),
            proposal.rationale(),
        );
        let evidence = Evidence::new(note)?.with_source(format!("term {term}"));
        let assignment = self.assign_from_model(
            proposal.node().clone(),
            proposal.choice(),
            proposal.model(),
            proposal.confidence(),
            evidence,
            at,
        )?;
        Ok(JudgedAssignment {
            assignment,
            outcome,
        })
    }
}

/// A node in one clause, for an evidence note.
fn describe(node: &NodeRef) -> String {
    match node {
        NodeRef::Symbol(symbol) => format!("symbol `{symbol}`"),
        NodeRef::File { project, path } => format!("file `{project}:{path}`"),
        NodeRef::Note { path } => format!("note `{path}`"),
    }
}
