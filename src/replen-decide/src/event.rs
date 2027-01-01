//! Every decision is an event: request, proposal, validation, action.
//!
//! The harness is event-sourced, and a decision is not exempt. `SPEC.md`
//! section 4 says the model never mutates state: it emits a proposal, the
//! validator checks it, and the runtime applies it *as an event*. This module
//! defines those events as types.
//!
//! # Why the payloads live here and not in `replen-events`
//!
//! `replen-events` owns the event vocabulary, and `replen-decide` may not depend on
//! `replen-store`; it may not depend on `replen-events` either, because this crate's
//! manifest is fixed by the census and a dependency is a plan amendment. So the
//! payloads are defined here, with a tag and a body each, in the shape
//! `replen-events` uses, and a later item maps them across without changing a
//! single field name.
//!
//! # The six facts
//!
//! | Tag | When |
//! |---|---|
//! | `decision.requested` | the ladder handed the question to a model |
//! | `decision.proposed` | the model answered |
//! | `decision.validated` | the answer passed, or failed with every violation |
//! | `decision.rejected` | a rung refused outright |
//! | `decision.applied` | the action became a fact |
//! | `decision.escalated` | a person is being asked |
//!
//! A deterministic decision has no request and no proposal, and its transcript
//! says so: `decision.validated` then `decision.applied`, and nothing else.
//! That is what "no model was asked" looks like in a log.

use crate::replen_policy::{Action, DecisionRequest, Question, Reason, Rung};
use serde::Serialize;

use crate::replen_decide::proposal::Proposal;
use crate::replen_decide::validate::Violations;

/// The tags this build writes.
pub mod kinds {
    /// The ladder handed the question to a model.
    pub const REQUESTED: &str = "decision.requested";
    /// The model answered.
    pub const PROPOSED: &str = "decision.proposed";
    /// An action was checked: accepted when it carries no violation.
    pub const VALIDATED: &str = "decision.validated";
    /// A rung refused the decision outright.
    pub const REJECTED: &str = "decision.rejected";
    /// The action became a fact.
    pub const APPLIED: &str = "decision.applied";
    /// A person is being asked.
    pub const ESCALATED: &str = "decision.escalated";
}

/// Every tag this build writes.
pub const KNOWN_KINDS: &[&str] = &[
    kinds::REQUESTED,
    kinds::PROPOSED,
    kinds::VALIDATED,
    kinds::REJECTED,
    kinds::APPLIED,
    kinds::ESCALATED,
];

/// Who said the action may be taken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ValidatedBy {
    /// A deterministic rung. No model was asked and no attempt was made.
    Rung {
        /// The rung that ruled.
        rung: Rung,
        /// The policy's name.
        policy: String,
    },
    /// A model's proposal, on this attempt.
    Proposal {
        /// The attempt number, 1-based.
        attempt: u32,
    },
    /// The request's default action, because no model was available.
    Default,
}

/// The result of checking one action.
///
/// One payload for both outcomes: `violations` is empty when the action was
/// accepted, and a rejection is the same fact with the list filled in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Validation {
    action: Option<Action>,
    by: ValidatedBy,
    violations: Violations,
}

impl Validation {
    /// The action was accepted.
    #[must_use]
    pub fn accepted(action: Action, by: ValidatedBy) -> Self {
        Self {
            action: Some(action),
            by,
            violations: Violations::new(),
        }
    }

    /// The action was refused, with every violation.
    ///
    /// The action is `None` when the request's closed set did not contain the
    /// name that was proposed: there is no spec, so there is no action.
    #[must_use]
    pub const fn refused(action: Option<Action>, by: ValidatedBy, violations: Violations) -> Self {
        Self {
            action,
            by,
            violations,
        }
    }

    /// The action that was checked, when it had a spec.
    #[must_use]
    pub const fn action(&self) -> Option<&Action> {
        self.action.as_ref()
    }

    /// Who said so.
    #[must_use]
    pub const fn by(&self) -> &ValidatedBy {
        &self.by
    }

    /// Everything that was wrong. Empty means accepted.
    #[must_use]
    pub const fn violations(&self) -> &Violations {
        &self.violations
    }

    /// Whether the action was accepted.
    #[must_use]
    pub const fn is_accepted(&self) -> bool {
        self.violations.is_empty()
    }
}

/// A model answered.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Proposed {
    attempt: u32,
    proposal: Proposal,
}

impl Proposed {
    /// Record an answer.
    #[must_use]
    pub const fn new(attempt: u32, proposal: Proposal) -> Self {
        Self { attempt, proposal }
    }

    /// The attempt number, 1-based.
    #[must_use]
    pub const fn attempt(&self) -> u32 {
        self.attempt
    }

    /// What was proposed.
    #[must_use]
    pub const fn proposal(&self) -> &Proposal {
        &self.proposal
    }
}

/// A rung refused the decision outright.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rejected {
    rung: Rung,
    policy: String,
    reason: Reason,
}

impl Rejected {
    /// Record a refusal.
    #[must_use]
    pub fn new(rung: Rung, policy: impl Into<String>, reason: Reason) -> Self {
        Self {
            rung,
            policy: policy.into(),
            reason,
        }
    }

    /// The rung that refused.
    #[must_use]
    pub const fn rung(&self) -> Rung {
        self.rung
    }

    /// The policy's name.
    #[must_use]
    pub fn policy(&self) -> &str {
        &self.policy
    }

    /// Why.
    #[must_use]
    pub const fn reason(&self) -> &Reason {
        &self.reason
    }
}

/// One fact of a decision.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum DecisionEvent {
    /// The ladder handed the question to a model.
    Requested(DecisionRequest),
    /// The model answered.
    Proposed(Proposed),
    /// An action was checked.
    Validated(Validation),
    /// A rung refused.
    Rejected(Rejected),
    /// The action became a fact.
    Applied(Action),
    /// A person is being asked.
    Escalated(Question),
}

impl DecisionEvent {
    /// The tag this fact is written under.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Requested(_) => kinds::REQUESTED,
            Self::Proposed(_) => kinds::PROPOSED,
            Self::Validated(_) => kinds::VALIDATED,
            Self::Rejected(_) => kinds::REJECTED,
            Self::Applied(_) => kinds::APPLIED,
            Self::Escalated(_) => kinds::ESCALATED,
        }
    }

    /// The body, as JSON.
    ///
    /// Deterministic, because every map in it is ordered and `serde_json` writes
    /// struct fields in declaration order. It is not yet the canonical
    /// encoding `replen-events` defines - that crate owns canonicalisation - so a
    /// later item re-encodes the body it maps rather than trusting this string.
    ///
    /// # Errors
    ///
    /// [`serde_json::Error`] when a payload fails to serialize to JSON.
    pub fn body(&self) -> Result<String, serde_json::Error> {
        match self {
            Self::Requested(payload) => serde_json::to_string(payload),
            Self::Proposed(payload) => serde_json::to_string(payload),
            Self::Validated(payload) => serde_json::to_string(payload),
            Self::Rejected(payload) => serde_json::to_string(payload),
            Self::Applied(payload) => serde_json::to_string(payload),
            Self::Escalated(payload) => serde_json::to_string(payload),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_decide::validate::Violation;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_kind_is_distinct_and_known() -> Fallible {
        use crate::replen_policy::{ActionName, ActionSpec, Target};

        let spec = ActionSpec::new(ActionName::parse("tool.read")?);
        let action = spec.act(Target::parse("crates/x")?);
        let events = vec![
            DecisionEvent::Applied(action.clone()),
            DecisionEvent::Validated(Validation::accepted(
                action,
                ValidatedBy::Proposal { attempt: 1 },
            )),
            DecisionEvent::Rejected(Rejected::new(
                Rung::Rule,
                "reads",
                Reason::new("no", "refused"),
            )),
        ];
        let mut seen = Vec::new();
        for event in &events {
            let kind = event.kind();
            assert!(KNOWN_KINDS.contains(&kind), "{kind} is not in KNOWN_KINDS");
            assert!(!seen.contains(&kind), "duplicate kind {kind}");
            seen.push(kind);
            assert!(event.body().is_ok(), "{kind} has no body");
        }
        Ok(())
    }

    #[test]
    fn a_validation_without_violations_is_accepted() -> Fallible {
        use crate::replen_policy::{ActionName, ActionSpec, Target};

        let spec = ActionSpec::new(ActionName::parse("tool.read")?);
        let action = spec.act(Target::parse("crates/x")?);
        let accepted = Validation::accepted(action.clone(), ValidatedBy::Default);
        assert!(accepted.is_accepted());
        assert_eq!(accepted.action(), Some(&action));
        assert_eq!(accepted.violations().len(), 0);

        let mut violations = Violations::new();
        violations.push(Violation::new(
            crate::replen_policy::Check::Budget,
            "budget.exhausted",
            "cost 5",
        ));
        let refused = Validation::refused(Some(action), ValidatedBy::Default, violations);
        assert!(!refused.is_accepted());
        assert_eq!(refused.violations().len(), 1);
        Ok(())
    }
}
