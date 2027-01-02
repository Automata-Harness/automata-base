//! What a model is allowed to answer, and how it is parsed.
//!
//! A proposal is the *only* thing a model may produce. It names an action from
//! the request's closed set, names a target, and says why; it does not name a
//! cost, a capability or a permission, because those belong to the action's
//! spec, which the caller fixed before the model was asked.
//!
//! Parsing is strict on purpose. `deny_unknown_fields` means a member the
//! struct does not have is a refusal rather than a field that is silently
//! dropped, and every name is validated by its own type, so an action outside
//! the alphabet fails here rather than reaching the validator. A model that
//! invents a field is a model that has stopped answering the question, and the
//! cheapest place to notice that is the parser.

use crate::replen_policy::{Action, ActionName, ActionSpec, EvidenceId, Target};
use serde::{Deserialize, Serialize};

use crate::replen_decide::source::ProposalError;

/// A typed answer to a [`DecisionRequest`].
///
/// [`DecisionRequest`]: crate::replen_policy::DecisionRequest
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    action: ActionName,
    target: Target,
    rationale: String,
    #[serde(default)]
    evidence: Vec<EvidenceId>,
    confidence: f64,
    #[serde(default)]
    expected_effects: Vec<String>,
}

impl Proposal {
    /// Build a proposal. Confidence is an argument because it is a claim, not a
    /// default.
    #[must_use]
    pub fn new(
        action: ActionName,
        target: Target,
        rationale: impl Into<String>,
        confidence: f64,
    ) -> Self {
        Self {
            action,
            target,
            rationale: rationale.into(),
            evidence: Vec::new(),
            confidence,
            expected_effects: Vec::new(),
        }
    }

    /// Cite evidence the request offered.
    #[must_use]
    pub fn with_evidence(mut self, evidence: Vec<EvidenceId>) -> Self {
        self.evidence = evidence;
        self
    }

    /// Say what the action is expected to change.
    #[must_use]
    pub fn with_effects(mut self, effects: Vec<String>) -> Self {
        self.expected_effects = effects;
        self
    }

    /// The action name the proposal chose.
    #[must_use]
    pub const fn action(&self) -> &ActionName {
        &self.action
    }

    /// What the action is aimed at.
    #[must_use]
    pub const fn target(&self) -> &Target {
        &self.target
    }

    /// Why.
    #[must_use]
    pub fn rationale(&self) -> &str {
        &self.rationale
    }

    /// The evidence ids the proposal cites.
    #[must_use]
    pub fn evidence(&self) -> &[EvidenceId] {
        &self.evidence
    }

    /// How sure the model says it is, in `[0, 1]`. Checked by the validator, not
    /// here: a number outside the range is a violation to report, not a parse
    /// error to hide.
    #[must_use]
    pub const fn confidence(&self) -> f64 {
        self.confidence
    }

    /// What the action is expected to change.
    #[must_use]
    pub fn expected_effects(&self) -> &[String] {
        &self.expected_effects
    }

    /// The concrete action, if the spec is one this caller supplies.
    ///
    /// A proposal does not carry a cost or a capability; they come from the
    /// spec the caller fixed, so a proposal cannot make an expensive action
    /// look cheap.
    #[must_use]
    pub fn act(&self, spec: &ActionSpec) -> Action {
        spec.act(self.target.clone())
    }

    /// Parse the model's answer.
    ///
    /// # Errors
    ///
    /// [`ProposalError::Malformed`] when the text is not a proposal.
    pub fn from_json(text: &str) -> Result<Self, ProposalError> {
        serde_json::from_str(text).map_err(|error| ProposalError::Malformed {
            detail: error.to_string(),
        })
    }

    /// Render the proposal as JSON, for a recording or an event body.
    ///
    /// # Errors
    ///
    /// [`ProposalError::Malformed`] when the proposal fails to serialize.
    pub fn to_json(&self) -> Result<String, ProposalError> {
        serde_json::to_string(self).map_err(|error| ProposalError::Malformed {
            detail: error.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_well_formed_proposal_round_trips() -> Fallible {
        let proposal = Proposal::new(
            ActionName::parse("tool.read")?,
            Target::parse("crates/replen-decide")?,
            "the item names this crate",
            0.8,
        )
        .with_evidence(vec![EvidenceId::parse("ev-1")?])
        .with_effects(vec![String::from("the file is read")]);
        let text = proposal.to_json()?;
        assert_eq!(Proposal::from_json(&text)?, proposal);
        Ok(())
    }

    #[test]
    fn an_unknown_member_is_a_refusal() -> Fallible {
        let text = r#"{
            "action": "tool.read",
            "target": "crates/x",
            "rationale": "because",
            "confidence": 0.5,
            "expected_effects": [],
            "cost": 0
        }"#;
        let parsed = Proposal::from_json(text);
        assert!(
            matches!(parsed, Err(ProposalError::Malformed { .. })),
            "unexpected: {parsed:?}"
        );
        Ok(())
    }

    #[test]
    fn a_missing_field_is_a_refusal() {
        let text = r#"{"action":"tool.read","target":"crates/x","confidence":0.5}"#;
        assert!(Proposal::from_json(text).is_err());
    }

    #[test]
    fn an_action_outside_the_alphabet_is_a_refusal() {
        let text = r#"{
            "action": "Tool Read",
            "target": "crates/x",
            "rationale": "because",
            "confidence": 0.5
        }"#;
        assert!(Proposal::from_json(text).is_err());
    }

    #[test]
    fn an_empty_target_is_a_refusal() {
        let text = r#"{
            "action": "tool.read",
            "target": "",
            "rationale": "because",
            "confidence": 0.5
        }"#;
        assert!(Proposal::from_json(text).is_err());
    }

    #[test]
    fn optional_members_may_be_absent() -> Fallible {
        let text = r#"{
            "action": "tool.read",
            "target": "crates/x",
            "rationale": "because",
            "confidence": 0.5
        }"#;
        let proposal = Proposal::from_json(text)?;
        assert_eq!(proposal.evidence().len(), 0);
        assert_eq!(proposal.expected_effects().len(), 0);
        Ok(())
    }
}
