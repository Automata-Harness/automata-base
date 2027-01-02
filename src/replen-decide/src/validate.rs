//! The validator: six checks, every violation, no first-only short circuit.
//!
//! `SPEC.md` section 4 says the model never mutates state. It emits a proposal,
//! and this module is what stands between the proposal and the event log:
//! preconditions, policy, permissions, budget, schema and invariants, all of
//! them reported.
//!
//! # Every violation, not the first
//!
//! A validator that stops at the first failure turns a bounded retry into a
//! guessing game: the model fixes the schema and is told about the budget, then
//! fixes the budget and is told about the permission. So the checks accumulate
//! into [`Violations`], and a retry is handed the whole list at once. That is
//! the property `invalid_proposal_rejected` pins down.
//!
//! # The order of the list
//!
//! The checks *run* in the order the code needs them - a proposal's action has
//! to be resolved before the permission that action needs can be looked up - and
//! the list is sorted into [`Check::ALL`] order before it is returned, so a
//! caller reads preconditions, policy, permissions, budget, schema, invariants,
//! which is the order the design names them. The sort is stable, so two
//! violations of one check keep the order the check found them in.
//!
//! One consequence is worth stating: a proposal naming an action outside the
//! closed set has no spec, so no permission, budget or precondition can be
//! checked against it. Such a rejection lists the schema violation and the
//! invariants, and nothing else, because nothing else is knowable.
//!
//! # Two entry points, because there are two kinds of action
//!
//! [`Validator::check_action`] checks an action that did not come from a model:
//! a rung's determination, or a request's default. Preconditions, permissions
//! and budget apply. Schema and evidence invariants do not, because there is no
//! proposal to parse and no citation to invent.
//!
//! [`Validator::check_proposal`] checks a model's answer and adds the three
//! checks that only make sense there: the action is in the closed set, no
//! deterministic rung of the ladder would have decided otherwise, and the
//! proposal's claims about itself hold.

use crate::replen_policy::{
    Action, Check, Context, DecisionRequest, Event, Outcome, PolicySet, Rung,
};

use crate::replen_decide::proposal::Proposal;

/// A rule that must hold before an action may be taken.
///
/// Data, not a closure: a precondition that can be read is a precondition that
/// can be printed in an audit line and stored in a config file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Precondition {
    code: String,
    requirement: Requirement,
}

impl Precondition {
    /// State a precondition under a stable code.
    #[must_use]
    pub fn new(code: impl Into<String>, requirement: Requirement) -> Self {
        Self {
            code: code.into(),
            requirement,
        }
    }

    /// The code a violation reports.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// What must hold.
    #[must_use]
    pub const fn requirement(&self) -> &Requirement {
        &self.requirement
    }

    /// Whether the precondition holds for this action in this context.
    #[must_use]
    pub fn holds(&self, context: &Context, action: &Action) -> bool {
        match &self.requirement {
            Requirement::FactEquals { key, value } => context.state().get(key) == Some(value),
            Requirement::FactPresent { key } => context.state().get(key).is_some(),
            Requirement::TargetUnder { prefix } => under(action.target().as_str(), prefix.as_str()),
        }
    }
}

/// Whether `target` is under `prefix`, comparing path components.
///
/// A string prefix is not containment: `crates/x/../../../etc/passwd` starts
/// with `crates/x`, and so does `crates/xy`. Both are outside the directory the
/// prefix names, and the first is outside it by climbing out of it. So:
///
/// - the separator is `/`, and `.` and empty components are dropped (the
///   normalisation that makes `crates//x/./y` and `crates/x/y` the same path);
/// - any `..` component makes the target not contained, in either the target
///   or the prefix, because a path that climbs cannot be checked by looking at
///   its beginning;
/// - an absolute target is never under a relative prefix;
/// - the prefix's components must be a *prefix of the target's components*, so
///   `crates/replen-corex` is not under `crates/replen-core`;
/// - an empty prefix contains nothing, because a precondition that always holds
///   is a precondition somebody forgot to write.
///
/// This is a comparison of text, not a filesystem operation: it does not
/// resolve symlinks, and it says nothing about whether the path exists. It is
/// the guard that stops a proposal naming a path outside its scope before any
/// code opens it; the permission broker and landlock are the containment that
/// survives a symlink.
fn under(target: &str, prefix: &str) -> bool {
    if target.starts_with('/') || prefix.starts_with('/') {
        return false;
    }
    match (components(target), components(prefix)) {
        (Some(target), Some(prefix)) => !prefix.is_empty() && target.starts_with(&prefix),
        _ => false,
    }
}

/// The path components of a relative path, or `None` if it climbs.
fn components(path: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            other => parts.push(other),
        }
    }
    Some(parts)
}

/// The shape of a precondition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Requirement {
    /// A fact must be present with this value.
    FactEquals {
        /// The fact's name.
        key: String,
        /// The value it must have.
        value: String,
    },
    /// A fact must be present at all.
    FactPresent {
        /// The fact's name.
        key: String,
    },
    /// The action's target must be under this directory, comparing path
    /// components rather than characters.
    ///
    /// `crates/replen-core` contains `crates/replen-core/src/lib.rs` and does not
    /// contain `crates/replen-corex` or `crates/replen-core/../../etc/passwd`. See
    /// `under` for the rules.
    TargetUnder {
        /// The directory the target must be under, relative.
        prefix: String,
    },
}

/// One reason a proposal or an action was refused.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Violation {
    check: Check,
    code: String,
    detail: String,
}

impl Violation {
    /// Record one violation.
    #[must_use]
    pub fn new(check: Check, code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            check,
            code: code.into(),
            detail: detail.into(),
        }
    }

    /// Which of the six checks failed.
    #[must_use]
    pub const fn check(&self) -> Check {
        self.check
    }

    /// A stable dotted code.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The sentence a retry is given.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// Everything that was wrong, in check order.
///
/// A list, never a single failure: see the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Violations {
    items: Vec<Violation>,
}

impl Violations {
    /// No violation.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one.
    pub fn push(&mut self, violation: Violation) {
        self.items.push(violation);
    }

    /// Add every violation of another list.
    pub fn extend(&mut self, other: Self) {
        self.items.extend(other.items);
    }

    /// Whether the action was accepted.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// How many violations there are.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.items.len()
    }

    /// The violations, in the order they were found.
    #[must_use]
    pub fn as_slice(&self) -> &[Violation] {
        &self.items
    }

    /// The codes, for a test that wants the set rather than the sentences.
    pub fn codes(&self) -> impl Iterator<Item = &str> {
        self.items.iter().map(Violation::code)
    }

    /// Sort into [`Check::ALL`] order, keeping discovery order within a check.
    ///
    /// The checks run in an order that suits the code - a proposal's action is
    /// resolved before the permission that action needs can be looked up - but
    /// the list a caller reads is in the order `SPEC.md` section 4 names them.
    /// The sort is stable, so two violations of the same check stay in the
    /// order they were found, which is the order they should be fixed in.
    ///
    /// The key is [`Check::rank`], the position in `ALL`, and not the derived
    /// `Ord`: the two agree only while the variants happen to be declared in
    /// `ALL` order, and a sort that silently changes order when two
    /// declarations are swapped is not a sort into the documented order.
    pub fn sort_by_check(&mut self) {
        self.items.sort_by_key(|violation| violation.check().rank());
    }

    /// Consume the list, for the retry that hands it to a source.
    #[must_use]
    pub fn into_vec(self) -> Vec<Violation> {
        self.items
    }
}

impl core::fmt::Display for Violations {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (index, violation) in self.items.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{}: {}", violation.code(), violation.detail())?;
        }
        Ok(())
    }
}

/// An action that passed every check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Validated {
    action: Action,
}

impl Validated {
    /// The action that may now be written as an event.
    #[must_use]
    pub const fn action(&self) -> &Action {
        &self.action
    }
}

/// Everything a proposal is checked against.
pub struct Review<'a> {
    request: &'a DecisionRequest,
    context: &'a Context,
    event: &'a Event,
    policies: &'a PolicySet,
}

impl<'a> Review<'a> {
    /// Assemble the review.
    #[must_use]
    pub const fn new(
        request: &'a DecisionRequest,
        context: &'a Context,
        event: &'a Event,
        policies: &'a PolicySet,
    ) -> Self {
        Self {
            request,
            context,
            event,
            policies,
        }
    }

    /// The request the proposal answers.
    #[must_use]
    pub const fn request(&self) -> &DecisionRequest {
        self.request
    }

    /// The facts in force.
    #[must_use]
    pub const fn context(&self) -> &Context {
        self.context
    }

    /// The trigger.
    #[must_use]
    pub const fn event(&self) -> &Event {
        self.event
    }

    /// The ladder that handed the question over.
    #[must_use]
    pub const fn policies(&self) -> &PolicySet {
        self.policies
    }
}

/// The six checks, applied.
#[derive(Default)]
pub struct Validator {
    preconditions: Vec<Precondition>,
}

impl Validator {
    /// No precondition beyond the five built-in checks.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Require one more precondition.
    #[must_use]
    pub fn require(mut self, precondition: Precondition) -> Self {
        self.preconditions.push(precondition);
        self
    }

    /// The preconditions in force.
    #[must_use]
    pub fn preconditions(&self) -> &[Precondition] {
        &self.preconditions
    }

    /// Check an action that did not come from a model.
    ///
    /// Preconditions, permissions and budget. An action carries the capability
    /// and the cost of the spec it was built from, so no request is needed.
    ///
    /// # Errors
    ///
    /// [`Violations`] listing every precondition that does not hold, a
    /// capability the context does not grant, and a cost above the remaining
    /// budget.
    pub fn check_action(
        &self,
        context: &Context,
        action: &Action,
    ) -> Result<Validated, Violations> {
        let mut violations = Violations::new();
        for precondition in &self.preconditions {
            if !precondition.holds(context, action) {
                violations.push(Violation::new(
                    Check::Precondition,
                    precondition.code(),
                    format!(
                        "`{}` does not hold for `{}` in this context",
                        precondition.code(),
                        action.name()
                    ),
                ));
            }
        }
        if let Some(capability) = action.capability()
            && !context.permissions().allows(capability)
        {
            violations.push(Violation::new(
                Check::Permission,
                "permission.denied",
                format!(
                    "`{}` needs `{capability}`, which is not granted",
                    action.name()
                ),
            ));
        }
        let remaining = context.budget().remaining();
        if !context.budget().allows(action.cost()) {
            violations.push(Violation::new(
                Check::Budget,
                "budget.exhausted",
                format!(
                    "`{}` costs {} and {remaining} remains",
                    action.name(),
                    action.cost()
                ),
            ));
        }
        if violations.is_empty() {
            Ok(Validated {
                action: action.clone(),
            })
        } else {
            Err(violations)
        }
    }

    /// Check a proposal: the six checks, every violation reported.
    ///
    /// # Errors
    ///
    /// [`Violations`] listing every failed check across schema, preconditions,
    /// policy, permission, budget and the proposal's invariants.
    pub fn check_proposal(
        &self,
        review: &Review<'_>,
        proposal: &Proposal,
    ) -> Result<Validated, Violations> {
        let mut violations = Violations::new();
        let request = review.request();

        // Schema: the action is one of the closed set the request fixed.
        let spec = request.allowed().get(proposal.action());
        if spec.is_none() {
            violations.push(Violation::new(
                Check::Schema,
                "schema.action_not_allowed",
                format!(
                    "`{}` is not one of the {} actions the request allows",
                    proposal.action(),
                    request.allowed().len()
                ),
            ));
        }

        // Policy: no deterministic rung of the ladder may be overridden.
        violations.extend(Self::check_policy(review, proposal));

        // Preconditions, permissions and budget, when the spec is known.
        if let Some(spec) = spec {
            let action = proposal.act(spec);
            if let Err(more) = self.check_action(review.context(), &action) {
                violations.extend(more);
            }
        }

        // Invariants: the proposal's claims about itself.
        violations.extend(Self::check_invariants(request, proposal));

        // The checks above run in the order the code needs them - the spec has
        // to be resolved before the action it describes can be checked - and
        // the list is then put in the order `SPEC.md` names the checks, so a
        // caller reads the same order it documents.
        violations.sort_by_check();

        match spec {
            Some(spec) if violations.is_empty() => Ok(Validated {
                action: proposal.act(spec),
            }),
            _ => Err(violations),
        }
    }

    /// The determinism boundary, enforced from the validator's side.
    ///
    /// The engine only reaches a proposal when the ladder said
    /// [`Outcome::NeedsLlm`], so this check is defence in depth: it catches a
    /// caller that validates a proposal against a ladder that would have
    /// decided it deterministically, or refused it, or given it to a person.
    fn check_policy(review: &Review<'_>, proposal: &Proposal) -> Violations {
        let mut violations = Violations::new();
        let ruling = review.policies().decide(review.context(), review.event());
        match ruling.outcome() {
            Outcome::Determined(action) => {
                if action.name() != proposal.action() {
                    violations.push(Violation::new(
                        Check::Policy,
                        "policy.deterministic_rung",
                        format!(
                            "the ladder already determined `{}` at rung {} (`{}`)",
                            action.name(),
                            ruling.rung().map_or(0, Rung::position),
                            ruling.ruled_by().map_or("", |(_, name)| name)
                        ),
                    ));
                }
            }
            Outcome::Rejected(reason) => violations.push(Violation::new(
                Check::Policy,
                "policy.refused",
                format!("the ladder refused this decision: {reason}"),
            )),
            Outcome::NeedsHuman(_) => violations.push(Violation::new(
                Check::Policy,
                "policy.human_required",
                "the ladder gives this decision to a person",
            )),
            Outcome::NeedsLlm(_) | Outcome::Undecided => {}
        }
        violations
    }

    /// Rules about the proposal itself: cited evidence exists, confidence is a
    /// probability, the rationale says something.
    fn check_invariants(request: &DecisionRequest, proposal: &Proposal) -> Violations {
        let mut violations = Violations::new();
        for cited in proposal.evidence() {
            if !request.offers(cited) {
                violations.push(Violation::new(
                    Check::Invariant,
                    "invariant.evidence_unknown",
                    format!("`{cited}` was not offered by the request"),
                ));
            }
        }
        let confidence = proposal.confidence();
        if !(0.0..=1.0).contains(&confidence) {
            violations.push(Violation::new(
                Check::Invariant,
                "invariant.confidence_out_of_range",
                format!("confidence {confidence} is not a probability"),
            ));
        }
        if proposal.rationale().trim().is_empty() {
            violations.push(Violation::new(
                Check::Invariant,
                "invariant.rationale_empty",
                "the proposal gives no reason",
            ));
        }
        violations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_precondition_reads_the_context_and_the_target() -> Fallible {
        use crate::replen_policy::{ActionName, ActionSpec, State, Target};

        let spec = ActionSpec::new(ActionName::parse("tool.read")?);
        let action = spec.act(Target::parse("crates/replen-decide")?);
        let context = Context::new(
            State::new().with("gate", "green"),
            crate::replen_policy::Permissions::new(),
            crate::replen_policy::Budget::new(0),
        );
        let equals = Precondition::new(
            "gate.green",
            Requirement::FactEquals {
                key: String::from("gate"),
                value: String::from("green"),
            },
        );
        assert!(equals.holds(&context, &action));
        let present = Precondition::new(
            "gate.known",
            Requirement::FactPresent {
                key: String::from("gate"),
            },
        );
        assert!(present.holds(&context, &action));
        let under = Precondition::new(
            "target.under",
            Requirement::TargetUnder {
                prefix: String::from("crates/"),
            },
        );
        assert!(under.holds(&context, &action));
        let outside = Precondition::new(
            "target.outside",
            Requirement::TargetUnder {
                prefix: String::from("docs/"),
            },
        );
        assert!(!outside.holds(&context, &action));
        Ok(())
    }

    #[test]
    fn an_absent_fact_does_not_satisfy_a_present_requirement() -> Fallible {
        use crate::replen_policy::{ActionName, ActionSpec, State, Target};

        let spec = ActionSpec::new(ActionName::parse("tool.read")?);
        let action = spec.act(Target::parse("crates/replen-decide")?);
        let empty = Context::new(
            State::new(),
            crate::replen_policy::Permissions::new(),
            crate::replen_policy::Budget::new(0),
        );
        let present = Precondition::new(
            "gate.known",
            Requirement::FactPresent {
                key: String::from("gate"),
            },
        );
        assert!(
            !present.holds(&empty, &action),
            "an absent fact must not satisfy a present requirement"
        );

        let known = Context::new(
            State::new().with("gate", "green"),
            crate::replen_policy::Permissions::new(),
            crate::replen_policy::Budget::new(0),
        );
        assert!(present.holds(&known, &action));
        Ok(())
    }

    #[test]
    fn a_violation_list_renders_every_entry() {
        let mut violations = Violations::new();
        violations.push(Violation::new(Check::Budget, "budget.exhausted", "cost 5"));
        violations.push(Violation::new(
            Check::Schema,
            "schema.action_not_allowed",
            "no",
        ));
        assert_eq!(violations.len(), 2);
        assert_eq!(
            violations.to_string(),
            "budget.exhausted: cost 5; schema.action_not_allowed: no"
        );
    }
}
