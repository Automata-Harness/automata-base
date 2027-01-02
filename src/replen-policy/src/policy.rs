//! The [`Policy`] trait and the [`PolicySet`] that walks the rungs in order.
//!
//! A policy is a pure function of a [`Context`] and an [`Event`]. It may not
//! read the clock, open a socket or mint a random identifier, and this crate
//! gives it nothing to do any of the three with. That is the whole point: a
//! decision that a function can compute is never given to a model, and the
//! function has to be computable twice from the same inputs.
//!
//! # The three deterministic rungs, concretely
//!
//! - [`Rule`] is rung 1: a table a human can read. It matches a kind and,
//!   optionally, a subject, and answers with an action or a refusal.
//! - [`FnPolicy`] is the seam for rungs 2 and 3: an algorithm or a heuristic is
//!   a closure that claims its rung. The algorithm itself lands with the item
//!   that needs it; what is fixed here is that it must name its rung, so the
//!   ladder cannot run a heuristic before a rule.
//! - [`ModelRung`] is rung 4: it hands over the request, and the only thing it
//!   contributes is the current state.
//! - [`HumanRung`] is rung 5: it asks a person.
//!
//! # Ordering is not the caller's problem
//!
//! [`PolicySet::with`] reads the rung from the policy itself and files it
//! there. The set iterates the rungs in order and stops at the first policy
//! whose [`Outcome`] is not [`Outcome::Undecided`]. Within a rung, insertion
//! order is kept, so two rules that both match resolve the same way every time.

use std::collections::BTreeMap;

use crate::replen_policy::action::Action;
use crate::replen_policy::event::Event;
use crate::replen_policy::name::Tag;
use crate::replen_policy::outcome::{Outcome, Question, Reason, Ruling, Rung};
use crate::replen_policy::request::DecisionRequest;
use crate::replen_policy::state::Context;

/// One rung of the ladder, as a value.
pub trait Policy {
    /// The rung this policy belongs to. The set files the policy by this, so a
    /// policy cannot be run out of order by mistake.
    fn rung(&self) -> Rung;

    /// A stable name, for the audit trail.
    fn name(&self) -> &str;

    /// Answer, or decline with [`Outcome::Undecided`].
    fn decide(&self, context: &Context, event: &Event) -> Outcome;
}

/// A policy that is a closure, for rungs 2 and 3.
pub struct FnPolicy<F> {
    rung: Rung,
    name: String,
    decide: F,
}

impl<F> FnPolicy<F>
where
    F: Fn(&Context, &Event) -> Outcome,
{
    /// Wrap a closure that claims a rung.
    #[must_use]
    pub fn new(rung: Rung, name: impl Into<String>, decide: F) -> Self {
        Self {
            rung,
            name: name.into(),
            decide,
        }
    }
}

impl<F> Policy for FnPolicy<F>
where
    F: Fn(&Context, &Event) -> Outcome,
{
    fn rung(&self) -> Rung {
        self.rung
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn decide(&self, context: &Context, event: &Event) -> Outcome {
        (self.decide)(context, event)
    }
}

/// What a [`Rule`] matches on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum When {
    /// Every event.
    Any,
    /// Any event of this kind.
    Kind(Tag),
    /// An event of this kind about this subject.
    About {
        /// The kind of fact.
        kind: Tag,
        /// The subject it must be about.
        subject: String,
    },
}

impl When {
    /// Whether the rule applies to this event.
    #[must_use]
    pub fn matches(&self, event: &Event) -> bool {
        match self {
            Self::Any => true,
            Self::Kind(kind) => event.kind() == kind,
            Self::About { kind, subject } => {
                event.kind() == kind && event.subject() == Some(subject.as_str())
            }
        }
    }
}

/// What a [`Rule`] answers when it matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleThen {
    /// Take this action.
    Determine(Action),
    /// Refuse, with this reason.
    Reject(Reason),
}

/// Rung 1: a rule or a lookup.
pub struct Rule {
    name: String,
    when: When,
    then: RuleThen,
}

impl Rule {
    /// Write one rule down.
    #[must_use]
    pub fn new(name: impl Into<String>, when: When, then: RuleThen) -> Self {
        Self {
            name: name.into(),
            when,
            then,
        }
    }

    /// What the rule matches on.
    #[must_use]
    pub const fn when(&self) -> &When {
        &self.when
    }
}

impl Policy for Rule {
    fn rung(&self) -> Rung {
        Rung::Rule
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn decide(&self, _context: &Context, event: &Event) -> Outcome {
        if !self.when.matches(event) {
            return Outcome::Undecided;
        }
        match &self.then {
            RuleThen::Determine(action) => Outcome::Determined(action.clone()),
            RuleThen::Reject(reason) => Outcome::Rejected(reason.clone()),
        }
    }
}

/// Rung 4: hand the question to the model, with a request it must answer.
///
/// The rung contributes one thing: the facts in force at decide time. The
/// request fixes everything else, including the default that keeps an
/// unreachable model from deadlocking the decision.
pub struct ModelRung {
    request: DecisionRequest,
}

impl ModelRung {
    /// Close the ladder with a model rung.
    #[must_use]
    pub const fn new(request: DecisionRequest) -> Self {
        Self { request }
    }

    /// The request this rung will hand over.
    #[must_use]
    pub const fn request(&self) -> &DecisionRequest {
        &self.request
    }
}

impl Policy for ModelRung {
    fn rung(&self) -> Rung {
        Rung::Model
    }

    fn name(&self) -> &'static str {
        "model"
    }

    fn decide(&self, context: &Context, _event: &Event) -> Outcome {
        Outcome::NeedsLlm(self.request.clone().with_state(context.state().clone()))
    }
}

/// Rung 5: ask a person.
pub struct HumanRung {
    question: Question,
}

impl HumanRung {
    /// Close the ladder with a person.
    #[must_use]
    pub const fn new(question: Question) -> Self {
        Self { question }
    }

    /// The question this rung will ask.
    #[must_use]
    pub const fn question(&self) -> &Question {
        &self.question
    }
}

impl Policy for HumanRung {
    fn rung(&self) -> Rung {
        Rung::Human
    }

    fn name(&self) -> &'static str {
        "human"
    }

    fn decide(&self, _context: &Context, _event: &Event) -> Outcome {
        Outcome::NeedsHuman(self.question.clone())
    }
}

/// The ladder: every policy, filed by the rung it claims.
#[derive(Default)]
pub struct PolicySet {
    by_rung: BTreeMap<Rung, Vec<Box<dyn Policy>>>,
}

impl PolicySet {
    /// An empty ladder, which answers [`Outcome::Undecided`] to everything.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a policy to the rung it claims.
    #[must_use]
    pub fn with(mut self, policy: impl Policy + 'static) -> Self {
        self.push(policy);
        self
    }

    /// Add a policy to the rung it claims.
    pub fn push(&mut self, policy: impl Policy + 'static) {
        self.by_rung
            .entry(policy.rung())
            .or_default()
            .push(Box::new(policy));
    }

    /// How many policies there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_rung.values().map(Vec::len).sum()
    }

    /// Whether there are no policies.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every rung that has at least one policy, in decision order.
    pub fn rungs(&self) -> impl Iterator<Item = Rung> + '_ {
        self.by_rung.keys().copied()
    }

    /// Walk the rungs in order and stop at the first answer.
    #[must_use]
    pub fn decide(&self, context: &Context, event: &Event) -> Ruling {
        for (rung, policies) in &self.by_rung {
            for policy in policies {
                let outcome = policy.decide(context, event);
                if !outcome.is_undecided() {
                    return Ruling::ruled(*rung, policy.name().to_owned(), outcome);
                }
            }
        }
        Ruling::undecided()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_policy::action::{Action, ActionSpec, Target};
    use crate::replen_policy::name::{ActionName, RequestId, Tag};
    use crate::replen_policy::state::{Budget, Permissions, State};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn name(text: &str) -> Result<ActionName, Box<dyn std::error::Error>> {
        Ok(ActionName::parse(text)?)
    }

    fn tag(text: &str) -> Result<Tag, Box<dyn std::error::Error>> {
        Ok(Tag::parse(text)?)
    }

    fn action(name_text: &str, target: &str) -> Result<Action, Box<dyn std::error::Error>> {
        Ok(ActionSpec::new(name(name_text)?).act(Target::parse(target)?))
    }

    fn rule(claiming: &str, then: RuleThen) -> Result<Rule, Box<dyn std::error::Error>> {
        Ok(Rule::new(
            claiming,
            When::Kind(tag("tool.requested")?),
            then,
        ))
    }

    #[test]
    fn a_rule_matches_its_kind_and_declines_anything_else() -> Fallible {
        let rule = rule("reads", RuleThen::Determine(action("tool.read", "x")?))?;
        let context = Context::default();
        let matching = rule.decide(&context, &Event::new(tag("tool.requested")?));
        assert!(matches!(matching, Outcome::Determined(_)));
        let other = rule.decide(&context, &Event::new(tag("tool.finished")?));
        assert!(other.is_undecided());
        Ok(())
    }

    #[test]
    fn a_rule_about_a_subject_needs_the_subject() -> Fallible {
        let when = When::About {
            kind: tag("tool.requested")?,
            subject: String::from("crates/replen-core"),
        };
        assert!(when.matches(&Event::about(tag("tool.requested")?, "crates/replen-core")));
        assert!(!when.matches(&Event::about(
            tag("tool.requested")?,
            "crates/replen-decide"
        )));
        assert!(!when.matches(&Event::new(tag("tool.requested")?)));
        Ok(())
    }

    #[test]
    fn the_set_walks_the_rungs_in_order_whatever_the_insertion_order() -> Fallible {
        let by_heuristic = action("tool.read", "heuristic")?;
        let by_algorithm = action("tool.read", "algorithm")?;
        let heuristic = FnPolicy::new(Rung::Heuristic, "heuristic", move |_context, _event| {
            Outcome::Determined(by_heuristic.clone())
        });
        let algorithm = FnPolicy::new(Rung::Algorithm, "algorithm", move |_context, _event| {
            Outcome::Determined(by_algorithm.clone())
        });
        let ladder = PolicySet::new().with(heuristic).with(algorithm).with(rule(
            "rule",
            RuleThen::Reject(Reason::new("no", "refused")),
        )?);
        let ruling = ladder.decide(&Context::default(), &Event::new(tag("tool.requested")?));
        assert_eq!(ruling.rung(), Some(Rung::Rule));
        assert_eq!(
            ruling
                .ruled_by()
                .map(|(rung, policy)| (rung, policy.to_owned())),
            Some((Rung::Rule, String::from("rule")))
        );
        assert!(matches!(ruling.outcome(), Outcome::Rejected(_)));
        Ok(())
    }

    #[test]
    fn the_set_moves_on_past_a_rung_that_declines() -> Fallible {
        let declining = FnPolicy::new(Rung::Rule, "nothing to say", |_context, _event| {
            Outcome::Undecided
        });
        let answer = action("tool.read", "heuristic")?;
        let always = FnPolicy::new(Rung::Heuristic, "always", move |_context, _event| {
            Outcome::Determined(answer.clone())
        });
        let ladder = PolicySet::new().with(declining).with(always);
        let ruling = ladder.decide(&Context::default(), &Event::new(tag("tool.requested")?));
        assert_eq!(ruling.rung(), Some(Rung::Heuristic));
        Ok(())
    }

    #[test]
    fn an_empty_set_is_undecided() -> Fallible {
        let ladder = PolicySet::new();
        assert!(ladder.is_empty());
        let ruling = ladder.decide(&Context::default(), &Event::new(tag("tool.requested")?));
        assert!(ruling.is_undecided());
        Ok(())
    }

    #[test]
    fn a_model_rung_carries_the_state_in_force_at_decide_time() -> Fallible {
        let default = ActionSpec::new(name("tool.skip")?).act(Target::parse("none")?);
        let request =
            DecisionRequest::builder(RequestId::parse("req_1")?, tag("tool.select")?, default)
                .allow(ActionSpec::new(name("tool.skip")?))
                .build()?;
        let rung = ModelRung::new(request);
        let context = Context::new(
            State::new().with("gate", "offline"),
            Permissions::new(),
            Budget::new(1),
        );
        match rung.decide(&context, &Event::new(tag("tool.requested")?)) {
            Outcome::NeedsLlm(request) => {
                assert_eq!(request.state().get("gate"), Some("offline"));
            }
            other => panic!("expected a request, got {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn a_human_rung_asks_the_question_it_was_built_with() -> Fallible {
        let question = Question::new(
            "publish?",
            vec![String::from("yes"), String::from("no")],
            Reason::new("publication", "the owner decides publication"),
        );
        let rung = HumanRung::new(question.clone());
        assert_eq!(rung.rung(), Rung::Human);
        match rung.decide(&Context::default(), &Event::new(tag("tool.requested")?)) {
            Outcome::NeedsHuman(asked) => assert_eq!(asked, question),
            other => panic!("expected a question, got {other:?}"),
        }
        Ok(())
    }
}
