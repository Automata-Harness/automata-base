//! The ladder: five rungs, four terminal answers and one refusal.
//!
//! `SPEC.md` section 4 fixes the order and this module makes it a type:
//!
//! | Rung | Mechanism | Answers with |
//! |---|---|---|
//! | [`Rung::Rule`] | rule or lookup | a determined action, or a rejection |
//! | [`Rung::Algorithm`] | algorithm | a determined action, or a rejection |
//! | [`Rung::Heuristic`] | deterministic heuristic | a determined action |
//! | [`Rung::Model`] | a typed, validated proposal | a [`DecisionRequest`] |
//! | [`Rung::Human`] | a person | a [`Question`] |
//!
//! [`Rung`] derives its ordering from the table above, so a [`PolicySet`] never
//! has to know the order: it sorts by the rung each policy claims.
//!
//! [`Outcome`] has five variants, not four. The four terminal shapes are
//! `Determined`, `Rejected`, `NeedsLlm` and `NeedsHuman`; the fifth,
//! [`Outcome::Undecided`], is what a rung says when the question is not its
//! business, and it is what makes the ladder a ladder instead of a single
//! policy: the set walks the rungs in order and stops at the first answer that
//! is not `Undecided`.
//!
//! [`PolicySet`]: crate::replen_policy::PolicySet

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_policy::action::Action;
use crate::replen_policy::request::DecisionRequest;

/// One rung of the ladder.
///
/// The declaration order is the decision order, and `Ord` is derived from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rung {
    /// Rung 1: a rule or a lookup.
    Rule,
    /// Rung 2: an algorithm.
    Algorithm,
    /// Rung 3: a deterministic heuristic.
    Heuristic,
    /// Rung 4: the model, through a typed and validated proposal.
    Model,
    /// Rung 5: a person.
    Human,
}

impl Rung {
    /// The wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Algorithm => "algorithm",
            Self::Heuristic => "heuristic",
            Self::Model => "model",
            Self::Human => "human",
        }
    }

    /// The position, counting from one, as `SPEC.md` numbers them.
    #[must_use]
    pub const fn position(self) -> u8 {
        match self {
            Self::Rule => 1,
            Self::Algorithm => 2,
            Self::Heuristic => 3,
            Self::Model => 4,
            Self::Human => 5,
        }
    }

    /// Whether this rung is a deterministic one: it answers from the context
    /// and the event alone, with no model and no person.
    #[must_use]
    pub const fn is_deterministic(self) -> bool {
        matches!(self, Self::Rule | Self::Algorithm | Self::Heuristic)
    }
}

/// Why a rung refused, or why a person is being asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    code: String,
    detail: String,
}

impl Reason {
    /// A reason, as a stable dotted code and a sentence.
    #[must_use]
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
        }
    }

    /// The code, for grouping in an audit trail.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The sentence, for a person.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

/// A question for a person, with the choices that were on the table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    prompt: String,
    #[serde(default)]
    options: Vec<String>,
    reason: Reason,
}

impl Question {
    /// Ask a person.
    #[must_use]
    pub fn new(prompt: impl Into<String>, options: Vec<String>, reason: Reason) -> Self {
        Self {
            prompt: prompt.into(),
            options,
            reason,
        }
    }

    /// What is being asked.
    #[must_use]
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// The choices, in the order they should be shown.
    #[must_use]
    pub fn options(&self) -> &[String] {
        &self.options
    }

    /// Why the ladder could not settle it.
    #[must_use]
    pub const fn reason(&self) -> &Reason {
        &self.reason
    }
}

/// How a decision ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// No rung answered. Only a [`PolicySet`] produces this; a single policy
    /// that has nothing to say also returns it, and the set moves on.
    ///
    /// [`PolicySet`]: crate::replen_policy::PolicySet
    Undecided,
    /// A rung computed the action. Nothing was asked of a model.
    Determined(Action),
    /// A rung refused. This is not a failed validation: it is the ladder
    /// saying no.
    Rejected(Reason),
    /// The question goes to the model, with a request it must answer.
    NeedsLlm(DecisionRequest),
    /// The question goes to a person.
    NeedsHuman(Question),
}

impl Outcome {
    /// Whether the ladder has more rungs to try.
    #[must_use]
    pub const fn is_undecided(&self) -> bool {
        matches!(self, Self::Undecided)
    }

    /// Whether a model is being asked.
    #[must_use]
    pub const fn needs_llm(&self) -> bool {
        matches!(self, Self::NeedsLlm(_))
    }

    /// The action, when the outcome is a determined one.
    #[must_use]
    pub const fn action(&self) -> Option<&Action> {
        match self {
            Self::Determined(action) => Some(action),
            _ => None,
        }
    }
}

/// The answer of a whole ladder: which rung ruled, and what it ruled.
///
/// Two states only, and the two constructors are private, so "ruled" always
/// carries the rung that ruled and "undecided" never does. It is a struct
/// rather than an enum because the outcome it carries is large - it can hold a
/// whole [`DecisionRequest`] - and one variant would dwarf the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ruling {
    rung: Option<Rung>,
    policy: Option<String>,
    outcome: Outcome,
}

impl Ruling {
    /// A rung answered.
    pub(crate) const fn ruled(rung: Rung, policy: String, outcome: Outcome) -> Self {
        Self {
            rung: Some(rung),
            policy: Some(policy),
            outcome,
        }
    }

    /// Every rung declined.
    pub(crate) const fn undecided() -> Self {
        Self {
            rung: None,
            policy: None,
            outcome: Outcome::Undecided,
        }
    }

    /// What was decided, or [`Outcome::Undecided`].
    #[must_use]
    pub const fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// The rung that answered, if one did.
    #[must_use]
    pub const fn rung(&self) -> Option<Rung> {
        self.rung
    }

    /// The rung and the name of the policy that answered, if one did.
    #[must_use]
    pub fn ruled_by(&self) -> Option<(Rung, &str)> {
        match (self.rung, self.policy.as_deref()) {
            (Some(rung), Some(policy)) => Some((rung, policy)),
            _ => None,
        }
    }

    /// Whether the ladder ran out.
    #[must_use]
    pub const fn is_undecided(&self) -> bool {
        self.rung.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rungs_are_ordered_rule_algorithm_heuristic_model_human() {
        let ordered = [
            Rung::Rule,
            Rung::Algorithm,
            Rung::Heuristic,
            Rung::Model,
            Rung::Human,
        ];
        for (index, rung) in ordered.iter().enumerate() {
            assert_eq!(rung.position(), u8::try_from(index + 1).unwrap_or(u8::MAX));
        }
        let mut shuffled = vec![
            Rung::Human,
            Rung::Heuristic,
            Rung::Rule,
            Rung::Model,
            Rung::Algorithm,
        ];
        shuffled.sort();
        assert_eq!(shuffled, ordered);
    }

    #[test]
    fn only_the_first_three_rungs_are_deterministic() {
        assert!(Rung::Rule.is_deterministic());
        assert!(Rung::Algorithm.is_deterministic());
        assert!(Rung::Heuristic.is_deterministic());
        assert!(!Rung::Model.is_deterministic());
        assert!(!Rung::Human.is_deterministic());
    }

    #[test]
    fn an_undecided_ruling_has_no_authority() {
        let ruling = Ruling::undecided();
        assert!(ruling.is_undecided());
        assert!(ruling.outcome().is_undecided());
        assert_eq!(ruling.rung(), None);
        assert_eq!(ruling.ruled_by(), None);
    }
}
