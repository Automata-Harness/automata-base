//! Why the policy refused: a transition, a guard, or a decision.
//!
//! A refusal is data, not a sentence. `INDEX.md` is explicit that "a refusal is
//! a typed code with a hint; the coordinator does not work around it", and a
//! caller cannot work around what it can pattern-match. So every variant here
//! carries a stable [`Veto::code`], and the variants are the ones a caller
//! might reasonably react to differently:
//!
//! - [`Veto::NoSuchTransition`] is a bug in the caller: it asked the table for
//!   a row that does not exist.
//! - [`Veto::NotReady`], [`Veto::NoFreeLane`] and [`Veto::BudgetExhausted`] are
//!   the board saying "not now", and the item keeps its place.
//! - [`Veto::NeedsHuman`] is the fifth rung: somebody must answer, and the same
//!   request with that answer's [`Approval`](crate::replen_orchestrator::Approval) proceeds.
//! - [`Veto::NotApplicable`] is a model's answer that is in the closed set but
//!   wrong for the item, and it carries the reason rather than only the fact.
//!
//! The last distinction is the one that matters most. A closed enum that
//! refused an out-of-set name and accepted every in-set name would be a set
//! that is closed in spelling and open in meaning; `NotApplicable` is what
//! closes the meaning.

use core::fmt;

use crate::replen_core::ItemId;
use crate::replen_plan::{ItemState, Readiness, Role, Trigger};

use crate::replen_orchestrator::decision::Decision;
use crate::replen_orchestrator::gate::HumanGate;

/// Why the policy refused to move an item or to apply a decision.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Veto {
    /// No row of the table starts from this state on this event.
    ///
    /// The table is [`crate::replen_orchestrator::rows`]; the pairs it does not hold are the pairs
    /// the diagram does not have.
    NoSuchTransition {
        /// What was asked.
        trigger: Trigger,
        /// Where the item is.
        from: ItemState,
    },
    /// The role that asked may not drive a transition.
    ///
    /// `SPEC.md` section 10 gives that half to the orchestrator, the
    /// coordinator and the human, and [`crate::replen_plan::authority`] is the table this
    /// reads.
    ActorNotPermitted {
        /// Who asked.
        actor: Role,
        /// The item.
        item: ItemId,
    },
    /// The derived readiness says the item may not be dispatched.
    NotReady {
        /// The item.
        item: ItemId,
        /// What the plan answered, which names the dependency or the note.
        readiness: Readiness,
    },
    /// No lane is free, so nothing may start.
    NoFreeLane {
        /// The item that wanted one.
        item: ItemId,
    },
    /// The budget does not admit another reservation.
    BudgetExhausted {
        /// The item that wanted one.
        item: ItemId,
    },
    /// The item has used its attempt ceiling.
    AttemptsExhausted {
        /// The item.
        item: ItemId,
        /// How many times it has been started.
        attempts: u32,
        /// The ceiling its content declares.
        max: u32,
    },
    /// A block report with no reason cannot be unblocked.
    ReasonMissing {
        /// The item.
        item: ItemId,
    },
    /// A failing review with nothing blocking is a pass.
    NoBlockingFinding {
        /// The item.
        item: ItemId,
    },
    /// The item has no passing verdict, so there is nothing to merge.
    NotPassed {
        /// The item.
        item: ItemId,
    },
    /// The gate was red, so the merge must not be recorded.
    GateNotGreen {
        /// The item.
        item: ItemId,
    },
    /// A person must answer before this may happen.
    NeedsHuman {
        /// Which question, with the item or the amount it is about.
        gate: HumanGate,
    },
    /// The answer named something outside the closed decision set.
    UnknownDecision {
        /// The text that was offered.
        text: String,
    },
    /// The answer named a target that is not an item identifier.
    UnknownTarget {
        /// The text that was offered.
        text: String,
        /// Why it did not parse.
        detail: String,
    },
    /// The answer was not a proposal at all.
    Malformed {
        /// The parser's complaint, which names the member that was wrong.
        detail: String,
    },
    /// The decision is in the closed set but does not apply to this item now.
    NotApplicable {
        /// The decision.
        decision: Decision,
        /// The item.
        item: ItemId,
        /// The state it is in.
        state: ItemState,
        /// Why that state and that decision do not go together.
        why: &'static str,
    },
    /// The request did not offer this decision.
    NotOffered {
        /// The decision.
        decision: Decision,
    },
    /// The answer was about a different item from the one the request named.
    WrongItem {
        /// What the request asked about.
        asked: ItemId,
        /// What the answer named.
        answered: ItemId,
    },
    /// The request's default is not one of the decisions it offers.
    DefaultNotOffered {
        /// The default.
        default: Decision,
    },
    /// No decision fits the item, so there is nothing to ask about.
    NoDecisionOffered {
        /// The item.
        item: ItemId,
    },
}

impl Veto {
    /// The stable code a report, a log line and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NoSuchTransition { .. } => "no-such-transition",
            Self::ActorNotPermitted { .. } => "actor-not-permitted",
            Self::NotReady { .. } => "not-ready",
            Self::NoFreeLane { .. } => "no-free-lane",
            Self::BudgetExhausted { .. } => "budget-exhausted",
            Self::AttemptsExhausted { .. } => "attempts-exhausted",
            Self::ReasonMissing { .. } => "reason-missing",
            Self::NoBlockingFinding { .. } => "no-blocking-finding",
            Self::NotPassed { .. } => "not-passed",
            Self::GateNotGreen { .. } => "gate-not-green",
            Self::NeedsHuman { .. } => "needs-human",
            Self::UnknownDecision { .. } => "unknown-decision",
            Self::UnknownTarget { .. } => "unknown-target",
            Self::Malformed { .. } => "malformed",
            Self::NotApplicable { .. } => "not-applicable",
            Self::NotOffered { .. } => "not-offered",
            Self::WrongItem { .. } => "wrong-item",
            Self::DefaultNotOffered { .. } => "default-not-offered",
            Self::NoDecisionOffered { .. } => "no-decision-offered",
        }
    }

    /// The item the veto is about, when it is about one.
    #[must_use]
    pub const fn item(&self) -> Option<ItemId> {
        match self {
            Self::NoSuchTransition { .. }
            | Self::UnknownDecision { .. }
            | Self::UnknownTarget { .. }
            | Self::Malformed { .. }
            | Self::NotOffered { .. }
            | Self::DefaultNotOffered { .. } => None,
            Self::ActorNotPermitted { item, .. }
            | Self::NotReady { item, .. }
            | Self::NoFreeLane { item }
            | Self::BudgetExhausted { item }
            | Self::AttemptsExhausted { item, .. }
            | Self::ReasonMissing { item }
            | Self::NoBlockingFinding { item }
            | Self::NotPassed { item }
            | Self::GateNotGreen { item }
            | Self::NotApplicable { item, .. }
            | Self::WrongItem { asked: item, .. }
            | Self::NoDecisionOffered { item } => Some(*item),
            Self::NeedsHuman { gate } => gate.item(),
        }
    }
}

impl fmt::Display for Veto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchTransition { trigger, from } => {
                let allowed: Vec<&str> = trigger
                    .allowed_from()
                    .iter()
                    .map(|state| state.as_str())
                    .collect();
                write!(
                    f,
                    "`{trigger}` has no row from state `{from}`: it starts from {}",
                    if allowed.is_empty() {
                        String::from("nothing")
                    } else {
                        allowed.join(" or ")
                    }
                )
            }
            Self::ActorNotPermitted { actor, item } => write!(
                f,
                "the {actor} may not drive a transition of {item}: that half of the authority \
                 table belongs to the orchestrator, the coordinator and the human"
            ),
            Self::NotReady { item, readiness } => {
                write!(f, "{item} may not be dispatched: {readiness}")
            }
            Self::NoFreeLane { item } => write!(
                f,
                "{item} is ready but no lane is free, so it keeps its place in the wave"
            ),
            Self::BudgetExhausted { item } => write!(
                f,
                "{item} is ready but the budget does not admit another reservation"
            ),
            Self::AttemptsExhausted {
                item,
                attempts,
                max,
            } => write!(
                f,
                "{item} has been started {attempts} times and its ceiling is {max}: raising the \
                 ceiling is a content change, not a transition"
            ),
            Self::ReasonMissing { item } => write!(
                f,
                "the block report on {item} says nothing, and a block without a reason cannot be \
                 unblocked"
            ),
            Self::NoBlockingFinding { item } => write!(
                f,
                "the findings on {item} contain nothing blocking, so the review passed: record a \
                 merge instead of a rework"
            ),
            Self::NotPassed { item } => write!(
                f,
                "{item} has no passing verdict, so there is nothing to merge"
            ),
            Self::GateNotGreen { item } => write!(
                f,
                "the gate was red, so {item} was not merged: a merge is not done until the tree \
                 is green"
            ),
            Self::NeedsHuman { gate } => write!(f, "a person must answer: {gate}"),
            Self::UnknownDecision { text } => write!(
                f,
                "`{text}` is not a decision: the set is {}",
                Decision::spellings()
            ),
            Self::UnknownTarget { text, detail } => {
                write!(f, "`{text}` is not an item identifier: {detail}")
            }
            Self::Malformed { detail } => write!(f, "the answer was not a proposal: {detail}"),
            Self::NotApplicable {
                decision,
                item,
                state,
                why,
            } => write!(
                f,
                "`{decision}` does not apply to {item} in state `{state}`: {why}"
            ),
            Self::NotOffered { decision } => write!(
                f,
                "`{decision}` was not one of the decisions this request offered"
            ),
            Self::WrongItem { asked, answered } => write!(
                f,
                "the request asked about {asked} and the answer named {answered}"
            ),
            Self::DefaultNotOffered { default } => write!(
                f,
                "the request's default `{default}` is not one of the decisions it offers, so a \
                 model that never answers would have no determined outcome"
            ),
            Self::NoDecisionOffered { item } => write!(
                f,
                "no decision in the closed set applies to {item}, so there is nothing to ask"
            ),
        }
    }
}

impl std::error::Error for Veto {}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixture identifier, named when it does not parse.
    fn item(n: u64) -> ItemId {
        let text = format!("item_{n:026}");
        match ItemId::parse(&text) {
            Ok(id) => id,
            Err(error) => panic!("the fixture `{text}` should parse: {error}"),
        }
    }

    #[test]
    fn every_veto_has_a_distinct_code() {
        // A code is what a report and a log line agree on, so two refusals
        // sharing one would make a report ambiguous. The list is written out
        // rather than derived from a counter: a new variant must be added here,
        // which is the moment somebody notices the report changed.
        let all = [
            Veto::NoSuchTransition {
                trigger: Trigger::Start,
                from: ItemState::Closed,
            },
            Veto::ActorNotPermitted {
                actor: Role::Plan,
                item: item(1),
            },
            Veto::NotReady {
                item: item(1),
                readiness: Readiness::Ready,
            },
            Veto::NoFreeLane { item: item(1) },
            Veto::BudgetExhausted { item: item(1) },
            Veto::AttemptsExhausted {
                item: item(1),
                attempts: 3,
                max: 3,
            },
            Veto::ReasonMissing { item: item(1) },
            Veto::NoBlockingFinding { item: item(1) },
            Veto::NotPassed { item: item(1) },
            Veto::GateNotGreen { item: item(1) },
            Veto::NeedsHuman {
                gate: HumanGate::BudgetIncrease { from: 10, to: 20 },
            },
            Veto::UnknownDecision {
                text: String::from("pray"),
            },
            Veto::UnknownTarget {
                text: String::from("nowhere"),
                detail: String::from("no prefix"),
            },
            Veto::Malformed {
                detail: String::from("missing field"),
            },
            Veto::NotApplicable {
                decision: Decision::Retry,
                item: item(1),
                state: ItemState::InReview,
                why: "the lane is not held",
            },
            Veto::NotOffered {
                decision: Decision::Split,
            },
            Veto::WrongItem {
                asked: item(1),
                answered: item(2),
            },
            Veto::DefaultNotOffered {
                default: Decision::Retry,
            },
            Veto::NoDecisionOffered { item: item(1) },
        ];
        let mut codes: Vec<&str> = all.iter().map(Veto::code).collect();
        codes.sort_unstable();
        let before = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), before, "two vetoes share a code");
        for veto in &all {
            assert!(
                !veto.to_string().is_empty(),
                "{} has no message",
                veto.code()
            );
        }
    }
}
