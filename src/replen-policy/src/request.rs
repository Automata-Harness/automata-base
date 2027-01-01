//! The request a model is given, and the default that keeps it from deadlocking.
//!
//! A [`DecisionRequest`] is the whole contract with a model: the state it may
//! reason about, the closed set of actions it may choose from, the constraints
//! it must respect, the evidence it may cite, the JSON schema its answer must
//! match, and - mandatory - the action to take when no model is available.
//!
//! # Why the default is not optional
//!
//! A request without a default is a request that can deadlock: the model is
//! unreachable, the retry budget is spent, and there is no action left to take
//! while a person is found. So the default is a positional argument of
//! [`DecisionRequest::builder`] and a non-optional field of the struct. There is
//! no constructor that omits it, no `Option` to unwrap, and no serde default to
//! fill it in: a request that cannot name a fallback cannot be built.
//!
//! # Why the schema is derived, not stored
//!
//! [`DecisionRequest::schema`] renders the JSON schema a model must answer
//! against, from the same closed set the validator enforces. A stored schema
//! string could disagree with the set; a derived one cannot. The rendering is
//! safe without an escaping routine because every name in it was validated to
//! `[a-z0-9._-]` by [`crate::replen_policy::name`].

use core::fmt;

use serde::Serialize;

use crate::replen_policy::action::{Action, ActionSpec, AllowedActions};
use crate::replen_policy::check::Check;
use crate::replen_policy::name::ActionName;
use crate::replen_policy::name::{EvidenceId, RequestId, Tag};
use crate::replen_policy::state::State;

/// One piece of evidence a request offers, and a proposal may cite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Evidence {
    id: EvidenceId,
    summary: String,
}

impl Evidence {
    /// Offer one piece of evidence.
    #[must_use]
    pub fn new(id: EvidenceId, summary: impl Into<String>) -> Self {
        Self {
            id,
            summary: summary.into(),
        }
    }

    /// The identifier a proposal cites.
    #[must_use]
    pub const fn id(&self) -> &EvidenceId {
        &self.id
    }

    /// What the evidence is.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

/// A constraint on the answer, tagged with the check it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Constraint {
    check: Check,
    text: String,
}

impl Constraint {
    /// State one constraint.
    #[must_use]
    pub fn new(check: Check, text: impl Into<String>) -> Self {
        Self {
            check,
            text: text.into(),
        }
    }

    /// Which check this constraint belongs to.
    #[must_use]
    pub const fn check(&self) -> Check {
        self.check
    }

    /// The constraint, in the words a model is given.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// Why a request could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestError {
    /// The request allows no action, so nothing could ever be proposed.
    NoAllowedActions {
        /// The request that was being built.
        id: RequestId,
    },
    /// The default action is not one the request allows, so the fallback could
    /// never be taken.
    DefaultNotAllowed {
        /// The request that was being built.
        id: RequestId,
        /// The name that was offered as a default.
        default: ActionName,
    },
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAllowedActions { id } => {
                write!(f, "request `{id}` allows no action")
            }
            Self::DefaultNotAllowed { id, default } => write!(
                f,
                "request `{id}` names `{default}` as its default, which it does not allow"
            ),
        }
    }
}

impl std::error::Error for RequestError {}

/// Everything a model is told, and everything the validator needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DecisionRequest {
    id: RequestId,
    kind: Tag,
    state: State,
    allowed: AllowedActions,
    constraints: Vec<Constraint>,
    evidence: Vec<Evidence>,
    default: Action,
}

impl DecisionRequest {
    /// Start a request.
    ///
    /// The default is an argument here rather than a later call because it is
    /// not optional: see the module documentation.
    #[must_use]
    pub fn builder(id: RequestId, kind: Tag, default: Action) -> RequestBuilder {
        RequestBuilder {
            id,
            kind,
            state: State::new(),
            allowed: AllowedActions::new(),
            constraints: Vec::new(),
            evidence: Vec::new(),
            default,
        }
    }

    /// The identifier a recording is keyed by.
    #[must_use]
    pub const fn id(&self) -> &RequestId {
        &self.id
    }

    /// The kind of decision this is.
    #[must_use]
    pub const fn kind(&self) -> &Tag {
        &self.kind
    }

    /// The facts the answer may rest on.
    #[must_use]
    pub const fn state(&self) -> &State {
        &self.state
    }

    /// The closed set of actions.
    #[must_use]
    pub const fn allowed(&self) -> &AllowedActions {
        &self.allowed
    }

    /// The constraints on the answer.
    #[must_use]
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }

    /// The evidence the answer may cite.
    #[must_use]
    pub fn evidence(&self) -> &[Evidence] {
        &self.evidence
    }

    /// The action taken when no model is available. Always present.
    #[must_use]
    pub const fn default(&self) -> &Action {
        &self.default
    }

    /// Whether an evidence id was offered by this request.
    #[must_use]
    pub fn offers(&self, id: &EvidenceId) -> bool {
        self.evidence.iter().any(|evidence| evidence.id() == id)
    }

    /// The same request, against a fresh set of facts.
    ///
    /// A rung that hands the question to the model does this at decide time:
    /// the request fixes the contract, the context fixes the facts.
    #[must_use]
    pub fn with_state(mut self, state: State) -> Self {
        self.state = state;
        self
    }

    /// The JSON schema the answer must match.
    ///
    /// Derived from the closed set and the offered evidence, so it cannot drift
    /// from what the validator enforces.
    ///
    /// `required` names exactly the members the proposal parser refuses to
    /// default. `evidence` and `expected_effects` are in `properties` and not
    /// in `required`, because the parser defaults them to empty and a model
    /// that has nothing to cite should say nothing rather than invent an empty
    /// list to satisfy a schema. A required member the parser defaults is a
    /// schema that rejects a document the parser accepts, which is the drift
    /// this rendering exists to prevent; `replen-decide`'s
    /// `the_schema_requires_exactly_what_the_parser_refuses_to_default` pins
    /// the two together.
    ///
    /// This crate cannot name the parser: `replen-policy` is the layer beneath
    /// `replen-decide` and does not depend on it.
    #[must_use]
    pub fn schema(&self) -> String {
        let actions = quoted_list(self.allowed.names().map(ActionName::as_str));
        let evidence = quoted_list(self.evidence.iter().map(|entry| entry.id().as_str()));
        format!(
            concat!(
                r#"{{"type":"object","additionalProperties":false,"#,
                r#""required":["action","target","rationale","confidence"],"#,
                r#""properties":{{"#,
                r#""action":{{"type":"string","enum":[{actions}]}},"#,
                r#""target":{{"type":"string","minLength":1}},"#,
                r#""rationale":{{"type":"string","minLength":1}},"#,
                r#""evidence":{{"type":"array","items":{{"type":"string","enum":[{evidence}]}}}},"#,
                r#""confidence":{{"type":"number","minimum":0,"maximum":1}},"#,
                r#""expected_effects":{{"type":"array","items":{{"type":"string"}}}}"#,
                r#"}}}}"#
            ),
            actions = actions,
            evidence = evidence
        )
    }
}

/// A comma-separated run of double-quoted strings.
///
/// No escaping: the caller's names were validated to `[a-z0-9._-]`.
fn quoted_list<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(item);
        out.push('"');
    }
    out
}

/// The builder behind [`DecisionRequest::builder`].
///
/// Every method consumes and returns the builder, so a request is assembled in
/// one expression and `build` is the only way to get one out.
#[derive(Clone, Debug)]
pub struct RequestBuilder {
    id: RequestId,
    kind: Tag,
    state: State,
    allowed: AllowedActions,
    constraints: Vec<Constraint>,
    evidence: Vec<Evidence>,
    default: Action,
}

impl RequestBuilder {
    /// Fix the facts the answer may rest on.
    #[must_use]
    pub fn state(mut self, state: State) -> Self {
        self.state = state;
        self
    }

    /// Allow one action.
    #[must_use]
    pub fn allow(mut self, spec: ActionSpec) -> Self {
        self.allowed = self.allowed.allow(spec);
        self
    }

    /// State one constraint.
    #[must_use]
    pub fn constrain(mut self, constraint: Constraint) -> Self {
        self.constraints.push(constraint);
        self
    }

    /// Offer one piece of evidence.
    #[must_use]
    pub fn evidence(mut self, evidence: Evidence) -> Self {
        self.evidence.push(evidence);
        self
    }

    /// Finish the request.
    ///
    /// The default is rebuilt from the allowed spec of the same name, so its
    /// cost and capability are the set's and not the caller's.
    ///
    /// # Errors
    ///
    /// [`RequestError::NoAllowedActions`] when the request allows no action,
    /// and [`RequestError::DefaultNotAllowed`] when the default's name is not
    /// in the allowed set.
    pub fn build(self) -> Result<DecisionRequest, RequestError> {
        if self.allowed.is_empty() {
            return Err(RequestError::NoAllowedActions { id: self.id });
        }
        let spec = self.allowed.get(self.default.name()).ok_or_else(|| {
            RequestError::DefaultNotAllowed {
                id: self.id.clone(),
                default: self.default.name().clone(),
            }
        })?;
        let default = spec.act(self.default.target().clone());
        Ok(DecisionRequest {
            id: self.id,
            kind: self.kind,
            state: self.state,
            allowed: self.allowed,
            constraints: self.constraints,
            evidence: self.evidence,
            default,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_policy::action::Target;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn name(text: &str) -> Result<ActionName, Box<dyn std::error::Error>> {
        Ok(ActionName::parse(text)?)
    }

    fn fixture() -> Result<DecisionRequest, Box<dyn std::error::Error>> {
        let spec = ActionSpec::new(name("tool.skip")?).costing(0);
        let default = spec.act(Target::parse("none")?);
        Ok(DecisionRequest::builder(
            RequestId::parse("req_1")?,
            Tag::parse("tool.select")?,
            default,
        )
        .allow(
            ActionSpec::new(name("tool.read")?)
                .requiring("fs.read")
                .costing(5),
        )
        .allow(
            ActionSpec::new(name("tool.write")?)
                .requiring("fs.write")
                .costing(50),
        )
        .allow(ActionSpec::new(name("tool.skip")?).costing(0))
        .constrain(Constraint::new(
            Check::Permission,
            "do not write outside the worktree",
        ))
        .evidence(Evidence::new(EvidenceId::parse("ev-1")?, "the tool list"))
        .evidence(Evidence::new(
            EvidenceId::parse("ev-2")?,
            "the failing gate",
        ))
        .state(State::new().with("gate", "offline"))
        .build()?)
    }

    #[test]
    fn a_request_carries_its_default_and_the_set_canonicalises_it() -> Fallible {
        let request = fixture()?;
        assert_eq!(request.default().name().as_str(), "tool.skip");
        assert_eq!(request.default().target().as_str(), "none");
        assert_eq!(request.default().cost(), 0);
        assert_eq!(request.kind().as_str(), "tool.select");
        assert_eq!(request.state().get("gate"), Some("offline"));
        assert_eq!(request.constraints().len(), 1);
        assert_eq!(request.evidence().len(), 2);
        assert!(request.offers(&EvidenceId::parse("ev-1")?));
        assert!(!request.offers(&EvidenceId::parse("ev-3")?));
        Ok(())
    }

    #[test]
    fn a_default_outside_the_set_is_refused() -> Fallible {
        let spec = ActionSpec::new(name("tool.read")?).costing(5);
        let default = spec.act(Target::parse("crates/x")?);
        let built = DecisionRequest::builder(
            RequestId::parse("req_2")?,
            Tag::parse("tool.select")?,
            default,
        )
        .allow(ActionSpec::new(name("tool.write")?))
        .build();
        assert!(
            matches!(
                built,
                Err(RequestError::DefaultNotAllowed { ref default, .. })
                    if default.as_str() == "tool.read"
            ),
            "unexpected: {built:?}"
        );
        Ok(())
    }

    #[test]
    fn a_request_with_no_allowed_action_is_refused() -> Fallible {
        let spec = ActionSpec::new(name("tool.skip")?);
        let default = spec.act(Target::parse("none")?);
        let built = DecisionRequest::builder(
            RequestId::parse("req_3")?,
            Tag::parse("tool.select")?,
            default,
        )
        .build();
        assert!(
            matches!(built, Err(RequestError::NoAllowedActions { .. })),
            "unexpected: {built:?}"
        );
        Ok(())
    }

    #[test]
    fn the_default_is_rebuilt_from_the_allowed_spec() -> Fallible {
        // The caller claims the default costs nothing; the set says it costs 7.
        let cheap = ActionSpec::new(name("tool.read")?).costing(0);
        let default = cheap.act(Target::parse("crates/x")?);
        let request = DecisionRequest::builder(
            RequestId::parse("req_4")?,
            Tag::parse("tool.select")?,
            default,
        )
        .allow(ActionSpec::new(name("tool.read")?).costing(7))
        .build()?;
        assert_eq!(request.default().cost(), 7);
        Ok(())
    }

    #[test]
    fn the_schema_names_exactly_the_allowed_actions_and_offered_evidence() -> Fallible {
        let request = fixture()?;
        let schema = request.schema();
        assert!(
            schema.contains(r#""enum":["tool.read","tool.skip","tool.write"]"#),
            "{schema}"
        );
        assert!(schema.contains(r#""enum":["ev-1","ev-2"]"#), "{schema}");
        assert!(
            schema.contains(r#""additionalProperties":false"#),
            "{schema}"
        );
        for field in [
            "action",
            "target",
            "rationale",
            "evidence",
            "confidence",
            "expected_effects",
        ] {
            assert!(schema.contains(&format!(r#""{field}""#)), "{field} missing");
        }
        assert!(
            !schema.contains("tool.delete"),
            "a name outside the set leaked"
        );
        Ok(())
    }
}
