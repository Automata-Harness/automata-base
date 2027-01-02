//! An assignment: one term attached to one node, with its provenance.
//!
//! Every assignment records *why* the label is there: a confidence, a
//! provenance, the actor that wrote it, the evidence it rests on, and the
//! instant it was written. A label a model chose and a label a human wrote are
//! not equally trustworthy, and the difference has to survive the write - the
//! graph keeps a three-value summary ([`crate::replen_graph::LabelOrigin`]) and this crate
//! keeps the four-value provenance and the evidence behind it.
//!
//! # Provenance is chosen by the door, not by the caller
//!
//! There are four ways to attach a term, one per provenance, and each is a
//! function on [`Registry`](crate::replen_labels::Registry) rather than a flag:
//!
//! | Door | Provenance | Actor |
//! |---|---|---|
//! | `assign_derived` | `derived` | the system |
//! | `assign_inferred` | `inferred` | the system |
//! | `assign_authored` | `authored` | a named human |
//! | `assign_confirmed` | `ai_proposed` | a model, after a human confirmed |
//!
//! So no caller picks a provenance, and the model door cannot reach a core
//! facet because its argument type has no facet in it. `assign_from_model` is
//! the crate-private half of the last row: the public door is
//! [`assign_confirmed`](crate::replen_labels::Registry::assign_confirmed), which needs a
//! reviewed proposal and a named human, so a judged facet cannot be attached
//! raw. `derived` and `inferred`
//! both collapse to the graph's `rule` origin: neither involved a model, and the
//! registry is where the finer distinction is kept.
//!
//! # There is no clock here
//!
//! The timestamp is a parameter. A replay of the same events must produce the
//! same registry twice, so nothing in this crate reads the time.

use core::fmt;

use crate::replen_graph::{LabelOrigin, NodeLabelSpec, NodeRef};
use serde::{Deserialize, Serialize};

use crate::replen_labels::entry::{Entry, TermId, Timestamp};
use crate::replen_labels::error::LabelError;
use crate::replen_labels::key::Name;

/// Where a label came from, in four values.
///
/// The graph's [`LabelOrigin`] has three; this has four, because `derived` (a
/// function read the fact off an authoritative source) and `inferred` (a
/// heuristic guessed it) are both rule-shaped and are not the same evidence.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Provenance {
    /// A human wrote it.
    Authored,
    /// A function read it off an authoritative source.
    Derived,
    /// A heuristic guessed it from context.
    Inferred,
    /// A model proposed it and a validator accepted it.
    AiProposed,
}

impl Provenance {
    /// The text stored on the row.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Authored => "authored",
            Self::Derived => "derived",
            Self::Inferred => "inferred",
            Self::AiProposed => "ai_proposed",
        }
    }

    /// Read a provenance back.
    #[must_use]
    pub fn from_tag(text: &str) -> Option<Self> {
        match text {
            "authored" => Some(Self::Authored),
            "derived" => Some(Self::Derived),
            "inferred" => Some(Self::Inferred),
            "ai_proposed" => Some(Self::AiProposed),
            _ => None,
        }
    }

    /// The graph's three-value summary of this provenance.
    #[must_use]
    pub const fn origin(self) -> LabelOrigin {
        match self {
            Self::Authored => LabelOrigin::Human,
            // Neither of these involved a model, and the graph's summary has no
            // finer word for "a function decided it".
            Self::Derived | Self::Inferred => LabelOrigin::Rule,
            Self::AiProposed => LabelOrigin::Model,
        }
    }

    /// Whether a model chose it.
    #[must_use]
    pub const fn is_model(self) -> bool {
        matches!(self, Self::AiProposed)
    }
}

impl fmt::Display for Provenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// Who wrote a label.
///
/// The stored form has a `Model` variant, which is what an assignment needs to
/// record. The *input* to the two non-model doors is [`Assigner`], which does
/// not: a derivation cannot be attributed to a model because there is no value
/// of that type to attribute it to.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Actor {
    /// A derivation: a function of the tree.
    System,
    /// A named human.
    Human(String),
    /// A model, named by the provider's identifier for it.
    Model(String),
}

impl Actor {
    /// The text stored on the row.
    #[must_use]
    pub fn tag(&self) -> String {
        match self {
            Self::System => String::from("system"),
            Self::Human(name) => format!("human:{name}"),
            Self::Model(name) => format!("model:{name}"),
        }
    }

    /// Read an actor back.
    ///
    /// # Errors
    ///
    /// [`LabelError::InvalidName`] when the text is not `system`,
    /// `human:<name>` or `model:<name>`, or when the name after the prefix is
    /// blank.
    pub fn parse(text: &str) -> Result<Self, LabelError> {
        if text == "system" {
            return Ok(Self::System);
        }
        for (prefix, build) in [
            ("human:", Self::Human as fn(String) -> Self),
            ("model:", Self::Model as fn(String) -> Self),
        ] {
            if let Some(name) = text.strip_prefix(prefix) {
                if name.trim().is_empty() {
                    return Err(LabelError::InvalidName {
                        found: text.to_owned(),
                        reason: "an actor names who acted",
                    });
                }
                return Ok(build(name.to_owned()));
            }
        }
        Err(LabelError::InvalidName {
            found: text.to_owned(),
            reason: "an actor is `system`, `human:<name>` or `model:<name>`",
        })
    }
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.tag())
    }
}

/// Who may write a non-model label.
///
/// Exactly two actors, and neither is a model. This is the type the derivation
/// and authoring doors accept, so "a derived facet was attributed to a model" is
/// not a state those doors can express.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Assigner {
    /// A derivation.
    System,
    /// A named human.
    Human(String),
}

impl Assigner {
    /// A named human.
    ///
    /// # Errors
    ///
    /// [`LabelError::Empty`] when `name` is blank.
    pub fn human(name: impl Into<String>) -> Result<Self, LabelError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(LabelError::Empty {
                field: "assigner name",
            });
        }
        Ok(Self::Human(name))
    }

    /// The provenance this assigner implies.
    #[must_use]
    pub const fn provenance(&self) -> Provenance {
        match self {
            Self::System => Provenance::Derived,
            Self::Human(_) => Provenance::Authored,
        }
    }

    /// The actor to record.
    #[must_use]
    pub fn actor(&self) -> Actor {
        match self {
            Self::System => Actor::System,
            Self::Human(name) => Actor::Human(name.clone()),
        }
    }
}

/// How strongly the assignment is believed, in permille.
///
/// An integer rather than a float: a confidence ends up in a database, in an
/// event and in a comparison, and `0.7` in three of those is three values.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct Confidence(u16);

impl Confidence {
    /// The whole of it: a fact, not an estimate.
    pub const CERTAIN: Self = Self(1000);

    /// The confidence `permille`, which is a fraction of a whole.
    ///
    /// # Errors
    ///
    /// [`LabelError::Confidence`] when `permille` is above 1000.
    pub const fn permille(permille: u16) -> Result<Self, LabelError> {
        if permille > 1000 {
            return Err(LabelError::Confidence { permille });
        }
        Ok(Self(permille))
    }

    /// The permille value.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }
}

impl fmt::Display for Confidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What an assignment rests on.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Evidence {
    note: String,
    source: Option<String>,
}

impl Evidence {
    /// Evidence that says, in one clause, why the label is there.
    ///
    /// # Errors
    ///
    /// [`LabelError::Empty`] when `note` is blank.
    pub fn new(note: impl Into<String>) -> Result<Self, LabelError> {
        let note = note.into();
        if note.trim().is_empty() {
            return Err(LabelError::Empty { field: "evidence" });
        }
        Ok(Self { note, source: None })
    }

    /// Where the evidence can be read: a path, a symbol, a query.
    #[must_use]
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    /// Why the label is there.
    #[must_use]
    pub fn note(&self) -> &str {
        &self.note
    }

    /// Where to read it.
    #[must_use]
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }
}

/// One term attached to one node, with everything needed to defend it.
///
/// Not `Serialize`: the node is an [`crate::replen_graph::NodeRef`], which the graph owns
/// and does not serialise, and an event that carries a label carries the term's
/// name and the node's own identity rather than this struct's shape.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Assignment {
    node: NodeRef,
    term: TermId,
    name: Name,
    confidence: Confidence,
    provenance: Provenance,
    actor: Actor,
    evidence: Evidence,
    at: Timestamp,
}

impl Assignment {
    /// Attach `entry` to `node` with a provenance the door chose.
    ///
    /// Crate-private on purpose: the public doors are on the registry, one per
    /// provenance, so a caller cannot pair a core facet with an `ai_proposed`
    /// provenance by asking this function nicely.
    ///
    /// # Errors
    ///
    /// [`LabelError::Retired`] when `entry` is not assignable, so a retired
    /// term cannot gain a new row.
    pub(crate) fn build(
        entry: &Entry,
        node: NodeRef,
        provenance: Provenance,
        actor: Actor,
        confidence: Confidence,
        evidence: Evidence,
        at: Timestamp,
    ) -> Result<Self, LabelError> {
        if !entry.status().is_assignable() {
            return Err(LabelError::Retired {
                name: entry.name().to_string(),
                replaced_by: None,
            });
        }
        Ok(Self {
            node,
            term: entry.id(),
            name: entry.name().clone(),
            confidence,
            provenance,
            actor,
            evidence,
            at,
        })
    }

    /// The node the term is attached to.
    #[must_use]
    pub const fn node(&self) -> &NodeRef {
        &self.node
    }

    /// The term's identity.
    #[must_use]
    pub const fn term(&self) -> TermId {
        self.term
    }

    /// The term's full name, which is the label name the graph stores.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// How strongly the assignment is believed.
    #[must_use]
    pub const fn confidence(&self) -> Confidence {
        self.confidence
    }

    /// Where the label came from.
    #[must_use]
    pub const fn provenance(&self) -> Provenance {
        self.provenance
    }

    /// Who wrote it.
    #[must_use]
    pub const fn actor(&self) -> &Actor {
        &self.actor
    }

    /// What it rests on.
    #[must_use]
    pub const fn evidence(&self) -> &Evidence {
        &self.evidence
    }

    /// When it was written.
    #[must_use]
    pub const fn at(&self) -> Timestamp {
        self.at
    }

    /// Whether a model chose it.
    #[must_use]
    pub const fn is_model_chosen(&self) -> bool {
        self.provenance.is_model()
    }

    /// The origin the graph records for this assignment.
    #[must_use]
    pub const fn label_origin(&self) -> LabelOrigin {
        self.provenance.origin()
    }

    /// The `node_labels` row for this assignment.
    ///
    /// The registry decides whether and how a term may be attached; the graph
    /// stores the row. Returning the row rather than writing it keeps this
    /// crate free of a database handle and lets a caller write the whole batch
    /// in one [`crate::replen_graph::Snapshot`].
    #[must_use]
    pub fn node_label(&self) -> NodeLabelSpec {
        NodeLabelSpec::new(
            self.node.clone(),
            self.name.to_string(),
            self.label_origin(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_confidence_is_a_fraction_of_a_whole() {
        assert_eq!(
            Confidence::permille(1000).ok().map(Confidence::value),
            Some(1000)
        );
        assert_eq!(Confidence::permille(0).ok().map(Confidence::value), Some(0));
        assert!(Confidence::permille(1001).is_err());
        assert_eq!(Confidence::CERTAIN.value(), 1000);
    }

    #[test]
    fn evidence_says_why() {
        assert!(Evidence::new("   ").is_err());
        let evidence = Evidence::new("the file ends in .rs").ok();
        assert_eq!(
            evidence.as_ref().map(Evidence::note),
            Some("the file ends in .rs")
        );
        assert_eq!(
            evidence
                .map(|evidence| evidence.with_source("crates/replen-core/src/lib.rs"))
                .and_then(|evidence| evidence.source().map(str::to_owned)),
            Some(String::from("crates/replen-core/src/lib.rs"))
        );
    }

    #[test]
    fn an_actor_round_trips_and_names_no_other_kind() {
        for text in ["system", "human:alice", "model:deepseek"] {
            let actor = Actor::parse(text);
            assert_eq!(
                actor.as_ref().map(ToString::to_string).ok(),
                Some(String::from(text))
            );
        }
        for bad in ["model:", "", "human", "robot:x"] {
            assert!(Actor::parse(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn the_assigner_is_the_two_non_model_actors() {
        assert_eq!(Assigner::System.provenance(), Provenance::Derived);
        assert_eq!(Assigner::System.actor(), Actor::System);
        let human = Assigner::human("alice");
        assert_eq!(
            human.as_ref().ok().map(Assigner::provenance),
            Some(Provenance::Authored)
        );
        assert!(Assigner::human("  ").is_err());
    }

    #[test]
    fn the_graph_keeps_three_origins_and_this_crate_keeps_four() {
        assert_eq!(Provenance::Authored.origin(), LabelOrigin::Human);
        assert_eq!(Provenance::Derived.origin(), LabelOrigin::Rule);
        assert_eq!(Provenance::Inferred.origin(), LabelOrigin::Rule);
        assert_eq!(Provenance::AiProposed.origin(), LabelOrigin::Model);
        assert!(Provenance::AiProposed.is_model());
        assert!(!Provenance::Derived.is_model());
        for provenance in [
            Provenance::Authored,
            Provenance::Derived,
            Provenance::Inferred,
            Provenance::AiProposed,
        ] {
            assert_eq!(Provenance::from_tag(provenance.tag()), Some(provenance));
        }
    }
}
