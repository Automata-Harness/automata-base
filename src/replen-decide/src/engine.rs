//! The cycle: ladder, proposal, validation, retry, escalation.
//!
//! One call to [`Engine::run`] takes a context and an event and returns a
//! [`Decision`]: the outcome, and the events that justify it. Nothing here
//! mutates state. The engine borrows everything, writes nothing, and hands back
//! the events a caller appends to the log; the projection is what changes.
//!
//! # The shape of a run
//!
//! 1. The ladder decides. A deterministic rung that answers ends the run: the
//!    action is checked against preconditions, permissions and budget, and the
//!    transcript is `validated` then `applied`. No model is involved and the
//!    transcript says so.
//! 2. A rung that refuses ends the run with `rejected`.
//! 3. A rung that hands over a request starts the model path: `requested`,
//!    then up to [`RetryBudget::attempts`] rounds of `proposed` and
//!    `validated`. A rejection carries every violation into the next attempt,
//!    and a malformed answer consumes an attempt and hands back the parse
//!    complaint: malformed JSON is the most common model failure, and a retry
//!    that was not told its JSON was wrong cannot fix it.
//! 4. Attempts exhausted, or a refusal nobody can fix: `escalated`, and a
//!    person is asked.
//! 5. No model available: the request's default action is checked and applied.
//!    This is why the default is mandatory - the alternative is a deadlock.
//!
//! # Replay is a type, not a flag
//!
//! There is no `Engine::new(mode, source)`. There are two constructors, and
//! each accepts exactly one kind of source:
//!
//! - [`Engine::live`] takes a `&LiveSource<M>`, the only source that can reach
//!   a model.
//! - [`Engine::replay`] takes a `&Recorded`, which has no model to reach.
//!
//! So the bad pairing - a replay wired to something that calls out - does not
//! compile, and it is a compile error rather than a runtime refusal because a
//! refusal is a check that can be forgotten, bypassed by a new constructor, or
//! defeated by a source that lies about itself. The trait is sealed as well
//! ([`crate::replen_decide::source`] says why), so there is no third implementation to lie
//! with. `Mode` still exists, but only as a *report* of what the engine is:
//! [`Engine::mode`] answers it, nothing takes it as an argument.
//!
//! ```compile_fail,E0308
//! use replen_base::replen_decide::{
//!     Attempt, Engine, LiveSource, Proposal, ProposalError, ProposalModel, RetryBudget, Validator,
//! };
//! use replen_base::replen_policy::PolicySet;
//!
//! struct Model;
//!
//! impl ProposalModel for Model {
//!     fn propose(&self, _attempt: &Attempt<'_>) -> Result<Proposal, ProposalError> {
//!         Err(ProposalError::Model { detail: String::from("a real call") })
//!     }
//! }
//!
//! let policies = PolicySet::new();
//! let validator = Validator::new();
//! let live = LiveSource::new(Model);
//! // error[E0308]: expected `&Recorded`, found `&LiveSource<Model>`
//! let engine = Engine::replay(&live, &policies, &validator, RetryBudget::default());
//! ```
//!
//! The other direction is refused for the same reason: a live engine that is
//! handed a recording would never call anything, and would look like a live run
//! that silently took every default. A `Recorded` is a source, not a model, so
//! it cannot be wrapped in the `LiveSource` that `Engine::live` takes.
//!
//! ```compile_fail,E0277
//! use replen_base::replen_decide::{Engine, LiveSource, Recorded, RetryBudget, Validator};
//! use replen_base::replen_policy::PolicySet;
//!
//! let policies = PolicySet::new();
//! let validator = Validator::new();
//! let recording = Recorded::new();
//! // error[E0277]: the trait bound `Recorded: ProposalModel` is not satisfied
//! let source = LiveSource::new(recording);
//! let engine = Engine::live(&source, &policies, &validator, RetryBudget::default());
//! ```
//!
//! # A failed replay keeps its transcript
//!
//! A recording that does not describe the run is [`DecisionError::NotRecorded`],
//! never a model call and never an escalation: inventing an answer would make
//! the replay produce a state the original never had. The error carries the
//! events the run had already produced, because a decision that is not in the
//! log did not happen, and a half-finished decision is exactly the one an
//! operator needs to read.

use crate::replen_policy::{
    Action, Check, Context, DecisionRequest, Event, Outcome, PolicySet, Question, Rung,
};

use crate::replen_decide::event::{DecisionEvent, Proposed, Rejected, ValidatedBy, Validation};
use crate::replen_decide::proposal::Proposal;
use crate::replen_decide::source::{
    Attempt, LiveSource, ProposalError, ProposalModel, ProposalSource, Recorded,
};
use crate::replen_decide::validate::{Review, Validated, Validator, Violation, Violations};

/// Whether a run may reach a model.
///
/// Reported by [`Engine::mode`], never taken as an argument: the constructors
/// decide it. See the module documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A model may be asked.
    Live,
    /// A model may not be asked: every answer comes from a recording.
    Replay,
}

impl Mode {
    /// Whether this is a replay.
    #[must_use]
    pub const fn is_replay(self) -> bool {
        matches!(self, Self::Replay)
    }
}

/// The largest retry count a budget may carry.
///
/// A bound that is itself unbounded is not a bound. Nine attempts is already
/// more than a model has ever needed to fix a violation list; four billion is a
/// configuration mistake that costs four billion model calls, so it is refused
/// rather than clamped.
pub const MAX_RETRIES: u32 = 8;

/// Why a retry budget was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryBudgetError {
    /// The count is above [`MAX_RETRIES`].
    TooMany {
        /// What was asked for.
        requested: u32,
        /// The largest accepted count.
        max: u32,
    },
}

impl core::fmt::Display for RetryBudgetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooMany { requested, max } => write!(
                f,
                "a retry budget of {requested} is above the maximum of {max}"
            ),
        }
    }
}

impl std::error::Error for RetryBudgetError {}

/// How many times a rejection may be retried.
///
/// Data, not a constant inside the loop: a request that needs two rounds of
/// feedback says so, and an audit can print the number it was given. The value
/// is bounded by [`MAX_RETRIES`] at construction, so the loop's worst case is
/// [`MAX_RETRIES`] + 1 model calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryBudget {
    retries: u32,
}

impl RetryBudget {
    /// No retry: one attempt.
    pub const NONE: Self = Self { retries: 0 };

    /// `retries` retries after the first attempt.
    ///
    /// # Errors
    ///
    /// [`RetryBudgetError::TooMany`] when `retries` is above [`MAX_RETRIES`].
    pub const fn new(retries: u32) -> Result<Self, RetryBudgetError> {
        if retries > MAX_RETRIES {
            return Err(RetryBudgetError::TooMany {
                requested: retries,
                max: MAX_RETRIES,
            });
        }
        Ok(Self { retries })
    }

    /// How many retries are allowed.
    #[must_use]
    pub const fn retries(self) -> u32 {
        self.retries
    }

    /// How many attempts that is, counting the first.
    #[must_use]
    pub const fn attempts(self) -> u32 {
        self.retries.saturating_add(1)
    }
}

impl Default for RetryBudget {
    fn default() -> Self {
        // One retry: the item's bound. A rejection is answered with the whole
        // violation list once, and a second rejection goes to a person.
        Self { retries: 1 }
    }
}

/// Why a decision could not be completed.
///
/// Every variant carries the transcript the run had produced before it stopped.
/// A failure that discards its partial transcript loses the `requested`,
/// `proposed` and `validated` facts of the attempts that did happen, and those
/// are precisely what an operator needs in order to see why the replay and the
/// recording disagree.
#[derive(Clone, Debug, PartialEq)]
pub enum DecisionError {
    /// A replay has no recorded answer for this request body and attempt.
    NotRecorded {
        /// The request that was asked about.
        request: String,
        /// The attempt number, 1-based.
        attempt: u32,
        /// What the run had produced before it stopped.
        events: Vec<DecisionEvent>,
    },
    /// The ladder ran out without determining, refusing or asking anything.
    Undecided {
        /// The event the ladder could not decide.
        event: String,
        /// What the run had produced before it stopped.
        events: Vec<DecisionEvent>,
    },
}

impl DecisionError {
    /// What the run had produced before it stopped.
    #[must_use]
    pub fn events(&self) -> &[DecisionEvent] {
        match self {
            Self::NotRecorded { events, .. } | Self::Undecided { events, .. } => events,
        }
    }
}

impl core::fmt::Display for DecisionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotRecorded {
                request, attempt, ..
            } => write!(
                f,
                "the recording has no proposal for request `{request}` attempt {attempt}"
            ),
            Self::Undecided { event, .. } => write!(
                f,
                "no rung answered `{event}` and the ladder offered no request"
            ),
        }
    }
}

impl std::error::Error for DecisionError {}

/// A finished decision: what was decided, how, and in what order.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    outcome: Outcome,
    events: Vec<DecisionEvent>,
    attempts: u32,
}

impl Decision {
    const fn new(outcome: Outcome, events: Vec<DecisionEvent>, attempts: u32) -> Self {
        Self {
            outcome,
            events,
            attempts,
        }
    }

    /// How the decision ended.
    #[must_use]
    pub const fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// The events that justify it, in the order they happened.
    #[must_use]
    pub fn events(&self) -> &[DecisionEvent] {
        &self.events
    }

    /// The action to apply, when there is one.
    #[must_use]
    pub const fn action(&self) -> Option<&Action> {
        self.outcome.action()
    }

    /// How many model attempts were made. Zero for a deterministic decision.
    #[must_use]
    pub const fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Whether a model was asked at all.
    #[must_use]
    pub fn asked_model(&self) -> bool {
        self.events
            .iter()
            .any(|event| matches!(event, DecisionEvent::Proposed(_)))
    }
}

/// Runs the cycle.
///
/// Built by [`Engine::live`] or [`Engine::replay`], never by a mode argument.
pub struct Engine<'a> {
    mode: Mode,
    source: &'a dyn ProposalSource,
    policies: &'a PolicySet,
    validator: &'a Validator,
    retry: RetryBudget,
}

impl<'a> Engine<'a> {
    /// An engine that may ask a model.
    ///
    /// The only source accepted is a [`LiveSource`], so this is the only place
    /// a model can enter a decision.
    #[must_use]
    pub fn live<M: ProposalModel>(
        source: &'a LiveSource<M>,
        policies: &'a PolicySet,
        validator: &'a Validator,
        retry: RetryBudget,
    ) -> Self {
        Self {
            mode: Mode::Live,
            source,
            policies,
            validator,
            retry,
        }
    }

    /// An engine that may not ask a model.
    ///
    /// The only source accepted is a [`Recorded`]. There is no argument that
    /// could make this reach a model, which is what replaces the old runtime
    /// check: see the module documentation.
    #[must_use]
    pub fn replay(
        source: &'a Recorded,
        policies: &'a PolicySet,
        validator: &'a Validator,
        retry: RetryBudget,
    ) -> Self {
        Self {
            mode: Mode::Replay,
            source,
            policies,
            validator,
            retry,
        }
    }

    /// Whether this engine may ask a model.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// The retry budget in force.
    #[must_use]
    pub const fn retry(&self) -> RetryBudget {
        self.retry
    }

    /// Decide one event against one context.
    ///
    /// # Errors
    ///
    /// [`DecisionError::Undecided`] when no rung rules and none asks for a
    /// model, and [`DecisionError::NotRecorded`] when a replay has no entry for
    /// the request body and attempt it was asked.
    pub fn run(&self, context: &Context, event: &Event) -> Result<Decision, DecisionError> {
        let mut events = Vec::new();
        let ruling = self.policies.decide(context, event);
        let Some((rung, policy)) = ruling.ruled_by() else {
            return Err(DecisionError::Undecided {
                event: event.kind().to_string(),
                events,
            });
        };
        let (outcome, attempts) = match ruling.outcome() {
            Outcome::Determined(action) => {
                let outcome = self.determine(context, rung, policy, action.clone(), &mut events);
                (outcome, 0)
            }
            Outcome::Rejected(reason) => {
                events.push(DecisionEvent::Rejected(Rejected::new(
                    rung,
                    policy,
                    reason.clone(),
                )));
                (Outcome::Rejected(reason.clone()), 0)
            }
            Outcome::NeedsHuman(question) => {
                events.push(DecisionEvent::Escalated(question.clone()));
                (Outcome::NeedsHuman(question.clone()), 0)
            }
            Outcome::NeedsLlm(request) => self.ask(context, event, request, &mut events)?,
            Outcome::Undecided => {
                return Err(DecisionError::Undecided {
                    event: event.kind().to_string(),
                    events,
                });
            }
        };
        Ok(Decision::new(outcome, events, attempts))
    }

    /// A rung computed the action: check it, then apply it.
    fn determine(
        &self,
        context: &Context,
        rung: Rung,
        policy: &str,
        action: Action,
        events: &mut Vec<DecisionEvent>,
    ) -> Outcome {
        let by = ValidatedBy::Rung {
            rung,
            policy: policy.to_owned(),
        };
        match self.validator.check_action(context, &action) {
            Ok(_validated) => {
                events.push(DecisionEvent::Validated(Validation::accepted(
                    action.clone(),
                    by,
                )));
                events.push(DecisionEvent::Applied(action.clone()));
                Outcome::Determined(action)
            }
            Err(violations) => {
                // A deterministic rung whose own action fails its checks is a
                // defect in the ladder, not something a model can repair.
                events.push(DecisionEvent::Validated(Validation::refused(
                    Some(action.clone()),
                    by,
                    violations.clone(),
                )));
                let question = question(
                    None,
                    "decision.rung_refused",
                    format!(
                        "rung {} (`{policy}`) determined `{}`, which failed {violations}",
                        rung.position(),
                        action.name()
                    ),
                );
                events.push(DecisionEvent::Escalated(question.clone()));
                Outcome::NeedsHuman(question)
            }
        }
    }

    /// The model path: request, attempt, validate, retry, escalate or default.
    fn ask(
        &self,
        context: &Context,
        event: &Event,
        request: &DecisionRequest,
        events: &mut Vec<DecisionEvent>,
    ) -> Result<(Outcome, u32), DecisionError> {
        events.push(DecisionEvent::Requested(request.clone()));
        let review = Review::new(request, context, event, self.policies);
        let mut previous: Vec<Violation> = Vec::new();
        let mut attempts = 0;

        for attempt in 1..=self.retry.attempts() {
            attempts = attempt;
            let ask = Attempt::new(request, attempt, &previous);
            match self.source.propose(&ask) {
                Ok(proposal) => {
                    events.push(DecisionEvent::Proposed(Proposed::new(
                        attempt,
                        proposal.clone(),
                    )));
                    match self.validator.check_proposal(&review, &proposal) {
                        Ok(validated) => {
                            return Ok(Self::accept(&validated, attempt, events));
                        }
                        Err(violations) => {
                            events.push(DecisionEvent::Validated(Validation::refused(
                                refusal_action(request, &proposal),
                                ValidatedBy::Proposal { attempt },
                                violations.clone(),
                            )));
                            previous = violations.into_vec();
                        }
                    }
                }
                // An unparseable answer is a failed attempt, not a reason to
                // stop: it consumes the attempt and hands the parse complaint
                // to the next one, exactly as a violation list would.
                Err(ProposalError::Malformed { detail }) => {
                    let mut violations = Violations::new();
                    violations.push(Violation::new(
                        Check::Schema,
                        "schema.malformed",
                        format!("the answer was not a proposal: {detail}"),
                    ));
                    events.push(DecisionEvent::Validated(Validation::refused(
                        None,
                        ValidatedBy::Proposal { attempt },
                        violations.clone(),
                    )));
                    previous = violations.into_vec();
                }
                Err(ProposalError::NotRecorded { request, attempt }) => {
                    // A recording that does not describe the run is not
                    // something to guess at: it fails the run, and the run
                    // keeps the transcript of the attempts that did happen.
                    return Err(DecisionError::NotRecorded {
                        request,
                        attempt,
                        events: core::mem::take(events),
                    });
                }
                Err(ProposalError::Model { .. } | ProposalError::Unkeyable { .. }) => {
                    // No model available. This is what the default is for.
                    return Ok((self.settle_default(context, request, events), attempt));
                }
            }
        }

        let question = question(
            Some(request),
            "decision.retries_exhausted",
            format!(
                "the proposal was rejected {attempts} times; the last rejection was {last}",
                last = previous_display(&previous)
            ),
        );
        events.push(DecisionEvent::Escalated(question.clone()));
        Ok((Outcome::NeedsHuman(question), attempts))
    }

    /// The proposal passed: record the validation and the action.
    fn accept(
        validated: &Validated,
        attempt: u32,
        events: &mut Vec<DecisionEvent>,
    ) -> (Outcome, u32) {
        let action = validated.action().clone();
        events.push(DecisionEvent::Validated(Validation::accepted(
            action.clone(),
            ValidatedBy::Proposal { attempt },
        )));
        events.push(DecisionEvent::Applied(action.clone()));
        (Outcome::Determined(action), attempt)
    }

    /// No model available: apply the request's default, or ask a person if even
    /// the default does not hold.
    fn settle_default(
        &self,
        context: &Context,
        request: &DecisionRequest,
        events: &mut Vec<DecisionEvent>,
    ) -> Outcome {
        let default = request.default().clone();
        match self.validator.check_action(context, &default) {
            Ok(_validated) => {
                events.push(DecisionEvent::Validated(Validation::accepted(
                    default.clone(),
                    ValidatedBy::Default,
                )));
                events.push(DecisionEvent::Applied(default.clone()));
                Outcome::Determined(default)
            }
            Err(violations) => {
                events.push(DecisionEvent::Validated(Validation::refused(
                    Some(default.clone()),
                    ValidatedBy::Default,
                    violations.clone(),
                )));
                let question = question(
                    Some(request),
                    "decision.default_refused",
                    format!(
                        "no model was available and the default `{}` failed {violations}",
                        default.name()
                    ),
                );
                events.push(DecisionEvent::Escalated(question.clone()));
                Outcome::NeedsHuman(question)
            }
        }
    }
}

/// The action a refused proposal named, when the request's closed set has it.
///
/// A name outside the set has no spec, so there is no action to report: the
/// schema violation says so instead.
fn refusal_action(request: &DecisionRequest, proposal: &Proposal) -> Option<Action> {
    request.allowed().act(proposal.action(), proposal.target())
}

/// The last rejection, for the question a person is asked.
fn previous_display(previous: &[Violation]) -> String {
    if previous.is_empty() {
        return String::from("nothing");
    }
    let codes: Vec<&str> = previous.iter().map(Violation::code).collect();
    codes.join(", ")
}

/// A question for a person, with the request's options when there is a request.
fn question(request: Option<&DecisionRequest>, code: &str, detail: String) -> Question {
    let options: Vec<String> = request.map_or_else(Vec::new, |request| {
        request
            .allowed()
            .names()
            .map(|name| name.as_str().to_owned())
            .collect()
    });
    let prompt = request.map_or_else(
        || format!("a deterministic rung could not be trusted: {detail}"),
        |request| {
            format!(
                "`{}` could not be decided: {detail}. Choose one of the allowed actions, or take it yourself.",
                request.kind()
            )
        },
    );
    Question::new(
        prompt,
        options,
        crate::replen_policy::Reason::new(code, detail),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retry_budget_counts_attempts_as_retries_plus_one() -> Result<(), RetryBudgetError> {
        assert_eq!(RetryBudget::NONE.attempts(), 1);
        assert_eq!(RetryBudget::new(1)?.attempts(), 2);
        assert_eq!(RetryBudget::new(3)?.attempts(), 4);
        assert_eq!(RetryBudget::default().retries(), 1);
        assert_eq!(RetryBudget::new(MAX_RETRIES)?.attempts(), MAX_RETRIES + 1);
        Ok(())
    }

    #[test]
    fn an_unbounded_retry_budget_is_refused() {
        assert_eq!(
            RetryBudget::new(MAX_RETRIES + 1),
            Err(RetryBudgetError::TooMany {
                requested: MAX_RETRIES + 1,
                max: MAX_RETRIES
            })
        );
        assert!(RetryBudget::new(u32::MAX).is_err());
    }

    #[test]
    fn each_constructor_accepts_exactly_one_source_type() {
        // Rustdoc's `compile_fail` accepts any compile error in this
        // toolchain - an annotation naming a code the snippet never emits still
        // passes - so the two doctests cannot pin these signatures on their
        // own. The signature is what makes replay structural, so it is named
        // here: widening `replay` to `&dyn ProposalSource` (or `live` to any
        // source) changes the parameter type, and this test then fails.
        struct Model;
        impl ProposalModel for Model {
            fn propose(&self, _attempt: &Attempt<'_>) -> Result<Proposal, ProposalError> {
                Err(ProposalError::Model {
                    detail: String::new(),
                })
            }
        }
        fn names<'a>(
            replay: fn(&'a Recorded, &'a PolicySet, &'a Validator, RetryBudget) -> Engine<'a>,
            live: fn(
                &'a LiveSource<Model>,
                &'a PolicySet,
                &'a Validator,
                RetryBudget,
            ) -> Engine<'a>,
        ) -> (String, String) {
            (
                std::any::type_name_of_val(&replay).to_owned(),
                std::any::type_name_of_val(&live).to_owned(),
            )
        }
        let (replay, live) = names(Engine::replay, Engine::live::<Model>);
        assert!(replay.contains("Recorded"), "replay takes {replay}");
        assert!(
            !replay.contains("dyn"),
            "replay must name a concrete source"
        );
        assert!(live.contains("LiveSource"), "live takes {live}");
        assert!(!live.contains("Recorded"), "live must not take a recording");
    }

    #[test]
    fn a_mode_knows_whether_it_is_a_replay() {
        assert!(Mode::Replay.is_replay());
        assert!(!Mode::Live.is_replay());
    }

    #[test]
    fn an_empty_violation_list_renders_as_nothing() {
        assert_eq!(previous_display(&[]), "nothing");
    }
}
