//! The closed decision set, the request that offers it, and the record of what
//! was decided.
//!
//! When no function can decide, the orchestrator asks a model. What comes back
//! is not an action and not a mutation: it is an [`Answer`], which is a member
//! of the six-value set in [`Decision`] plus the item it is about. This module
//! validates that answer against the item and the board, and turns it into an
//! [`Action`] - or refuses it with a [`Veto`] that names the decision, the state
//! and the reason.
//!
//! # Closed in spelling and in meaning
//!
//! A set of names is closed in spelling when a name outside it is refused. It
//! is closed in *meaning* when a name inside it is also refused, for a reason:
//! `retry` on an item in review is a member of the set and is still the wrong
//! answer, and a validator that accepted it because it recognised the spelling
//! would be a set that constrains the vocabulary and not the behaviour. So
//! [`Decision::fits`] is the second half, and [`Veto::NotApplicable`] carries
//! the sentence that explains it.
//!
//! # The model may recommend; only the owner may authorise
//!
//! Two decisions do not become actions at all:
//!
//! - `accept_risk` becomes [`Action::Ask`] with [`HumanGate::AcceptRisk`]. A
//!   model that could accept a risk itself would be a model that can widen its
//!   own permission by asking for one, which is the failure the whole boundary
//!   exists to prevent.
//! - `escalate` becomes [`Action::Ask`] with [`HumanGate::Escalation`], which
//!   is rung five and the honest answer to "no function decided".
//!
//! # Every decision is an event
//!
//! [`decide`] returns a [`Ruling`]: the [`DecisionRecord`]s in the order they
//! happened - requested, proposed, validated, applied - and the outcome. A
//! refusal records the request, the proposal and the refusal, and no action. A
//! decision that is not in the record did not happen, and the record is what a
//! later item maps into the event log.
//!
//! # The default is not optional
//!
//! [`Request::new`] takes the default as a positional argument and refuses a
//! default that is not one of the decisions it offers. [`decide`] with no
//! answer takes that default and applies it, so "the model did not answer" is a
//! determined outcome rather than a board that waits forever. This is the same
//! rule `automata-decide` states for its own request, applied to the orchestrator's
//! smaller set.
//!
//! # What this module takes from `automata-decide`
//!
//! The model's answer arrives as an [`automata_decide::Proposal`], which is that
//! crate's strictly parsed type: `deny_unknown_fields`, every name validated by
//! its own type, an unparseable answer is a refusal rather than a field that is
//! quietly dropped. [`Answer::read`] reads that type into the closed set and
//! [`Answer::from_json`] runs the parse. The proposal *cycle* - the sealed
//! source, the retry budget, the validator's six checks - is `automata-decide`'s and
//! is not rebuilt here; this module is the policy layer the cycle asks a
//! question of.

use automata_core::ItemId;
use automata_plan::{Close, Command, Gate, ItemState, Operation, WorkItem, authority};

use crate::error::Veto;
use crate::gate::HumanGate;
use crate::transition::{Creator, Situation};

/// The closed set of answers a model may give the orchestrator.
///
/// Six, and no seventh. The spellings are the ones a proposal carries, so the
/// same text works in a JSON answer, in a report and in a test.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Decision {
    /// Run the implementer again, with the findings it was returned with.
    Retry,
    /// Hand the item to a different implementer.
    Reassign,
    /// Ask the plan agent to split the item into smaller ones.
    Split,
    /// Stop deciding and ask a person.
    Escalate,
    /// Withdraw the item.
    Cancel,
    /// Recommend landing work over a red gate, which only the owner may approve.
    AcceptRisk,
}

impl Decision {
    /// Every decision, in the order the design lists them.
    pub const ALL: &'static [Decision] = &[
        Decision::Retry,
        Decision::Reassign,
        Decision::Split,
        Decision::Escalate,
        Decision::Cancel,
        Decision::AcceptRisk,
    ];

    /// The on-wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Decision::Retry => "retry",
            Decision::Reassign => "reassign",
            Decision::Split => "split",
            Decision::Escalate => "escalate",
            Decision::Cancel => "cancel",
            Decision::AcceptRisk => "accept_risk",
        }
    }

    /// The spellings, comma separated, for a refusal that has to name the set.
    #[must_use]
    pub fn spellings() -> String {
        let names: Vec<&str> = Decision::ALL
            .iter()
            .map(|decision| decision.as_str())
            .collect();
        names.join(", ")
    }

    /// Parse a spelling, refusing anything outside the set.
    ///
    /// # Errors
    ///
    /// Returns [`Veto::UnknownDecision`] when `text` is not one of the six
    /// spellings.
    pub fn parse(text: &str) -> Result<Self, Veto> {
        Decision::ALL
            .iter()
            .copied()
            .find(|decision| decision.as_str() == text)
            .ok_or_else(|| Veto::UnknownDecision {
                text: text.to_owned(),
            })
    }

    /// Whether this decision is the right kind of answer for the item now.
    ///
    /// The state rule, plus the two board facts a decision is about: the
    /// attempt ceiling for a retry, and the gate result for a risk acceptance.
    /// Authority is not here - it is [`Decision::check`]'s - because the set a
    /// request offers should not depend on who is asking.
    ///
    /// # Errors
    ///
    /// Returns [`Veto::NotApplicable`] when the decision is in the set but
    /// wrong for the item's state, and [`Veto::AttemptsExhausted`] when a retry
    /// has no attempt left.
    pub fn fits(self, item: &WorkItem, situation: &Situation) -> Result<(), Veto> {
        let state = item.state;
        let id = item.id;
        if state.is_terminal() {
            return Err(Veto::NotApplicable {
                decision: self,
                item: id,
                state,
                why: "the item is closed, so there is nothing left to decide about it",
            });
        }
        match self {
            Decision::Retry => {
                if state != ItemState::InProgress {
                    return Err(Veto::NotApplicable {
                        decision: self,
                        item: id,
                        state,
                        why: "a retry re-runs the implementer that holds the lane, and only an \
                              item in progress holds one",
                    });
                }
                if item.attempts >= item.max_attempts {
                    return Err(Veto::AttemptsExhausted {
                        item: id,
                        attempts: item.attempts,
                        max: item.max_attempts,
                    });
                }
                Ok(())
            }
            Decision::Reassign => {
                if state == ItemState::InReview {
                    return Err(Veto::NotApplicable {
                        decision: self,
                        item: id,
                        state,
                        why: "the commit is frozen and a reviewer holds it: reassigning now would \
                              discard a review that is already under way",
                    });
                }
                Ok(())
            }
            Decision::Split => {
                if state == ItemState::InReview {
                    return Err(Veto::NotApplicable {
                        decision: self,
                        item: id,
                        state,
                        why: "splitting an item under review discards the review of a commit that \
                              the split would not keep",
                    });
                }
                Ok(())
            }
            Decision::Escalate | Decision::Cancel => Ok(()),
            Decision::AcceptRisk => {
                if state != ItemState::InReview {
                    return Err(Veto::NotApplicable {
                        decision: self,
                        item: id,
                        state,
                        why: "there is no gate result to accept a risk on until the item is in \
                              review",
                    });
                }
                if situation.gate == Gate::Green {
                    return Err(Veto::NotApplicable {
                        decision: self,
                        item: id,
                        state,
                        why: "the gate is green: merge the item instead of accepting a risk",
                    });
                }
                Ok(())
            }
        }
    }

    /// Whether the decision may be applied now: [`Decision::fits`], then the
    /// human gate that authorship raises.
    ///
    /// One gate is about authority rather than shape: cancelling an item the
    /// owner created. The decision still *fits* - a model may propose it, and
    /// the proposal is recorded - but it may not be applied until the owner
    /// answers, and that answer is an [`Approval`](crate::Approval).
    ///
    /// # Errors
    ///
    /// Returns [`Veto::ActorNotPermitted`] when the actor may not drive a
    /// transition, whatever [`Decision::fits`] answers, and [`Veto::NeedsHuman`]
    /// when the decision needs the owner's approval and has not got it.
    pub fn check(self, item: &WorkItem, situation: &Situation) -> Result<(), Veto> {
        if !authority(situation.actor, Operation::DriveTransition) {
            return Err(Veto::ActorNotPermitted {
                actor: situation.actor,
                item: item.id,
            });
        }
        self.fits(item, situation)?;
        if self == Decision::Cancel && situation.creator == Creator::User {
            crate::gate::require(
                &situation.approval,
                HumanGate::CancelUserCreated { item: item.id },
            )?;
        }
        Ok(())
    }

    /// The action this decision records.
    ///
    /// Only [`Decision::Cancel`] produces a store command. `retry`, `reassign`
    /// and `split` do not move the item - they are work for the delegate layer
    /// and the plan agent - and `escalate` and `accept_risk` are questions. A
    /// decision that produced a command without a state change would be a
    /// command the store refuses.
    #[must_use]
    pub fn apply(self, item: &WorkItem, situation: &Situation) -> Action {
        let id = item.id;
        match self {
            Decision::Retry => Action::Retry { item: id },
            Decision::Reassign => Action::Reassign { item: id },
            Decision::Split => Action::Split { item: id },
            Decision::Escalate => Action::Ask(HumanGate::Escalation { item: id }),
            Decision::Cancel => Action::Apply(Box::new(Command::Close {
                actor: situation.actor,
                item: id,
                close: Close::Cancelled,
            })),
            Decision::AcceptRisk => Action::Ask(HumanGate::AcceptRisk { item: id }),
        }
    }
}

impl core::fmt::Display for Decision {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the orchestrator does about a decision.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// A store command, to be handed to [`automata_plan::Plan::apply`].
    ///
    /// Boxed because a [`Command`] carries a whole item in its `Create`
    /// variant and this enum's other variants carry an identifier: unboxed, the
    /// largest variant would set the size of every `Ruling`.
    Apply(Box<Command>),
    /// The implementer runs again. The item does not move.
    Retry {
        /// The item.
        item: ItemId,
    },
    /// A different implementer runs. The item does not move.
    Reassign {
        /// The item.
        item: ItemId,
    },
    /// The plan agent is asked to split the item, which is a content change and
    /// not a transition.
    Split {
        /// The item.
        item: ItemId,
    },
    /// A person must answer.
    Ask(HumanGate),
}

impl Action {
    /// The item the action is about, when it is about one.
    ///
    /// `None` for the two gates that are not about an item: a public promotion
    /// and a budget increase are plan-level questions.
    #[must_use]
    pub fn item(&self) -> Option<ItemId> {
        match self {
            Action::Apply(command) => Some(command.item()),
            Action::Retry { item } | Action::Reassign { item } | Action::Split { item } => {
                Some(*item)
            }
            Action::Ask(gate) => gate.item(),
        }
    }

    /// The store command, when the action is one.
    #[must_use]
    pub fn command(&self) -> Option<&Command> {
        match self {
            Action::Apply(command) => Some(command),
            Action::Retry { .. }
            | Action::Reassign { .. }
            | Action::Split { .. }
            | Action::Ask(_) => None,
        }
    }
}

/// What was asked of a model, and what happens if it never answers.
///
/// A request is the closed set narrowed to what applies to one item, plus a
/// reason and a default. The default is a field of the struct and a positional
/// argument of [`Request::new`]: there is no constructor that omits it, so a
/// request that cannot name a fallback cannot be built, and [`decide`] with no
/// answer cannot deadlock.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Request {
    item: ItemId,
    allowed: Vec<Decision>,
    default: Decision,
    why: String,
}

impl Request {
    /// Build a request, refusing one that could not be answered.
    ///
    /// Two refusals, both about the default: an empty set offers nothing, and a
    /// default outside the set is a fallback nobody was allowed to choose.
    ///
    /// # Errors
    ///
    /// Returns [`Veto::NoDecisionOffered`] for an empty set and
    /// [`Veto::DefaultNotOffered`] for a default that is not in it.
    pub fn new(
        item: ItemId,
        allowed: Vec<Decision>,
        default: Decision,
        why: impl Into<String>,
    ) -> Result<Self, Veto> {
        if allowed.is_empty() {
            return Err(Veto::NoDecisionOffered { item });
        }
        if !allowed.contains(&default) {
            return Err(Veto::DefaultNotOffered { default });
        }
        Ok(Self {
            item,
            allowed,
            default,
            why: why.into(),
        })
    }

    /// The request an item that cannot run raises.
    ///
    /// The set is narrowed to what fits the item, so a model is not offered an
    /// answer that would be refused on sight. The default is
    /// [`Decision::Escalate`]: when no model is available, a person is asked.
    /// That is a determined outcome - a question recorded and raised - and the
    /// alternative, waiting for a model that will not answer, is the deadlock
    /// the default exists to prevent.
    ///
    /// # Errors
    ///
    /// Returns [`Veto::NotApplicable`] when the item is already closed, and the
    /// refusals [`Request::new`] makes about the set it narrowed to.
    pub fn for_stuck(
        item: &WorkItem,
        situation: &Situation,
        why: impl Into<String>,
    ) -> Result<Self, Veto> {
        if item.state.is_terminal() {
            return Err(Veto::NotApplicable {
                decision: Decision::Escalate,
                item: item.id,
                state: item.state,
                why: "the item is closed, so it raises no question",
            });
        }
        let allowed: Vec<Decision> = Decision::ALL
            .iter()
            .copied()
            .filter(|decision| decision.fits(item, situation).is_ok())
            .collect();
        Request::new(item.id, allowed, Decision::Escalate, why)
    }

    /// The item the request is about.
    #[must_use]
    pub const fn item(&self) -> ItemId {
        self.item
    }

    /// The decisions it offers, in the order the set is written.
    #[must_use]
    pub fn allowed(&self) -> &[Decision] {
        &self.allowed
    }

    /// The decision taken when no model answers.
    #[must_use]
    pub const fn default_decision(&self) -> Decision {
        self.default
    }

    /// Why the request was raised.
    #[must_use]
    pub fn why(&self) -> &str {
        &self.why
    }

    /// Whether the request offers this decision.
    #[must_use]
    pub fn offers(&self, decision: Decision) -> bool {
        self.allowed.contains(&decision)
    }
}

/// A model's answer: a member of the closed set, about one item.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Answer {
    /// The decision.
    pub decision: Decision,
    /// The item it is about.
    pub item: ItemId,
}

impl Answer {
    /// Read a proposal into the closed set.
    ///
    /// The proposal is `automata-decide`'s strictly parsed type, so an answer with
    /// an unknown member or a malformed name never reaches here. What is left
    /// to check is the two things that crate cannot know: whether the action
    /// name is one of the orchestrator's six, and whether the target is an item
    /// identifier.
    ///
    /// # Errors
    ///
    /// Returns [`Veto::UnknownDecision`] for an action outside the six, and
    /// [`Veto::UnknownTarget`] when the target is not an item identifier.
    pub fn read(proposal: &automata_decide::Proposal) -> Result<Self, Veto> {
        let decision = Decision::parse(proposal.action().as_str())?;
        let text = proposal.target().as_str();
        let item = ItemId::parse(text).map_err(|error| Veto::UnknownTarget {
            text: text.to_owned(),
            detail: error.to_string(),
        })?;
        Ok(Self { decision, item })
    }

    /// Parse a model's answer from JSON and read it into the closed set.
    ///
    /// Two refusals in one call, and they are different: a document that is not
    /// a proposal is [`Veto::Malformed`] with the parser's complaint, and a
    /// proposal whose action is not one of the six is
    /// [`Veto::UnknownDecision`].
    ///
    /// # Errors
    ///
    /// Returns [`Veto::Malformed`] when `text` is not a proposal, and the
    /// refusals [`Answer::read`] makes about the proposal it parsed.
    pub fn from_json(text: &str) -> Result<Self, Veto> {
        match automata_decide::Proposal::from_json(text) {
            Ok(proposal) => Answer::read(&proposal),
            Err(error) => Err(Veto::Malformed {
                detail: error.to_string(),
            }),
        }
    }
}

/// What validation said about an answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Judgement {
    /// The answer holds and its action was taken.
    Accepted,
    /// No answer was available, so the request's default was taken.
    Default,
    /// The answer was refused, for this reason.
    Refused(Veto),
}

/// One step of a decision, in the order it happened.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DecisionRecord {
    /// What was asked, with the closed set and the default.
    Requested(Request),
    /// What the model answered.
    Proposed(Answer),
    /// What validation said.
    Validated {
        /// The answer, absent when the default was taken or the answer did not
        /// parse.
        answer: Option<Answer>,
        /// The judgement.
        verdict: Judgement,
    },
    /// What was applied.
    Applied(Action),
}

/// A finished decision: the record, and the outcome.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Ruling {
    records: Vec<DecisionRecord>,
    outcome: Result<Action, Veto>,
}

impl Ruling {
    /// The records, in the order they happened.
    #[must_use]
    pub fn records(&self) -> &[DecisionRecord] {
        &self.records
    }

    /// The action, or the reason there is none.
    ///
    /// # Errors
    ///
    /// Returns the [`Veto`] the decision was refused with, when it was.
    pub fn outcome(&self) -> Result<&Action, &Veto> {
        self.outcome.as_ref()
    }

    /// The action, when there is one.
    #[must_use]
    pub fn action(&self) -> Option<&Action> {
        self.outcome.as_ref().ok()
    }

    /// The refusal, when there is one.
    #[must_use]
    pub fn refusal(&self) -> Option<&Veto> {
        self.outcome.as_ref().err()
    }

    /// Whether a model was asked at all.
    #[must_use]
    pub fn asked_model(&self) -> bool {
        self.records
            .iter()
            .any(|record| matches!(record, DecisionRecord::Proposed(_)))
    }
}

/// Decide one item: request, proposal, validation, action - or a refusal.
///
/// `answer` is `None` when no model is available, and that is a case with a
/// determined outcome rather than an error: the request's default is checked
/// and applied. A default that does not hold is still a refusal, but it is a
/// refusal with a reason and a record, not a wait.
///
/// The checks on an answer, in order, and each with its own refusal:
///
/// 1. the answer is about the item the request asked about
///    ([`Veto::WrongItem`]);
/// 2. the request offered the decision ([`Veto::NotOffered`]);
/// 3. the decision applies to the item now ([`Decision::check`], which answers
///    [`Veto::NotApplicable`], [`Veto::AttemptsExhausted`],
///    [`Veto::NeedsHuman`] or [`Veto::ActorNotPermitted`]).
pub fn decide(
    request: &Request,
    answer: Option<&Answer>,
    item: &WorkItem,
    situation: &Situation,
) -> Ruling {
    let mut records = vec![DecisionRecord::Requested(request.clone())];

    let Some(answer) = answer else {
        let decision = request.default_decision();
        return match decision.check(item, situation) {
            Ok(()) => accept(
                records,
                None,
                Judgement::Default,
                decision.apply(item, situation),
            ),
            Err(veto) => refuse(records, None, veto),
        };
    };

    records.push(DecisionRecord::Proposed(answer.clone()));
    if answer.item != request.item() {
        return refuse(
            records,
            Some(answer.clone()),
            Veto::WrongItem {
                asked: request.item(),
                answered: answer.item,
            },
        );
    }
    if !request.offers(answer.decision) {
        return refuse(
            records,
            Some(answer.clone()),
            Veto::NotOffered {
                decision: answer.decision,
            },
        );
    }
    match answer.decision.check(item, situation) {
        Ok(()) => accept(
            records,
            Some(answer.clone()),
            Judgement::Accepted,
            answer.decision.apply(item, situation),
        ),
        Err(veto) => refuse(records, Some(answer.clone()), veto),
    }
}

/// Record a validation and the action it allowed.
fn accept(
    mut records: Vec<DecisionRecord>,
    answer: Option<Answer>,
    verdict: Judgement,
    action: Action,
) -> Ruling {
    records.push(DecisionRecord::Validated { answer, verdict });
    records.push(DecisionRecord::Applied(action.clone()));
    Ruling {
        records,
        outcome: Ok(action),
    }
}

/// Record a validation that refused, and no action.
fn refuse(mut records: Vec<DecisionRecord>, answer: Option<Answer>, veto: Veto) -> Ruling {
    records.push(DecisionRecord::Validated {
        answer,
        verdict: Judgement::Refused(veto.clone()),
    });
    Ruling {
        records,
        outcome: Err(veto),
    }
}
