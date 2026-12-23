//! The typed refusals: why a command did not happen, and why a document did not
//! parse.
//!
//! A refusal is data, not a string. `INDEX.md` is explicit that "a refusal is a
//! typed code with a hint; the coordinator does not work around it", and a
//! caller cannot work around what it can pattern-match. Every variant here is
//! something a caller might reasonably want to react to differently: retrying a
//! [`Refusal::GateNotGreen`] is pointless until the gate is green, while a
//! [`Refusal::Invalid`] is exactly what a plan agent is handed to repair.
//!
//! Every variant also carries a stable [`Refusal::code`], so a report, a log
//! line and a test can agree on a name without agreeing on a sentence.

use core::fmt;

use automata_core::{ItemId, PlanId};

use crate::event::{Operation, Trigger};
use crate::state::{Block, ItemState, Role};
use crate::validate::Violations;

/// Why the store refused a command.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The role that asked does not own this half of the work.
    ActorNotPermitted {
        /// Who asked.
        actor: Role,
        /// What it tried to do.
        operation: Operation,
        /// The item it tried to do it to.
        item: ItemId,
    },
    /// The command names an item the plan does not contain.
    UnknownItem {
        /// The item.
        item: ItemId,
    },
    /// The surface does not hold the plan the command names.
    UnknownPlan {
        /// The plan.
        plan: PlanId,
    },
    /// The plan already has an item with that identifier.
    DuplicateItem {
        /// The item.
        item: ItemId,
    },
    /// The item claims a different plan from the one it was offered to.
    ItemMovedBetweenPlans {
        /// The item.
        item: ItemId,
        /// The plan it says it belongs to.
        from: PlanId,
        /// The plan it was offered to.
        to: PlanId,
    },
    /// A content edit tried to write a field only a transition may write.
    ContentChangesState {
        /// The item.
        item: ItemId,
        /// The first such field.
        field: &'static str,
    },
    /// A content edit tried to change who created the item.
    CreatorRevised {
        /// The item.
        item: ItemId,
    },
    /// A create tried to write a field only a transition may write.
    ///
    /// A create carries a whole [`crate::WorkItem`], so "make a new item" and
    /// "make a new item that is already closed, reviewed and merged" look the
    /// same at the type level. They are not the same act: the second one
    /// fabricates the history a review and a gate were supposed to produce, and
    /// it is reachable by the role that may not drive a transition at all. So a
    /// create starts from the shape [`crate::WorkItem::new`] gives an item -
    /// `open`, no lane, no ledger - and this refusal names the first field that
    /// departed from it.
    CreateWritesPosition {
        /// The item.
        item: ItemId,
        /// The first such field.
        field: &'static str,
    },
    /// The transition does not start where the item is.
    IllegalTransition {
        /// The item.
        item: ItemId,
        /// Where it is.
        from: ItemState,
        /// What was asked.
        trigger: Trigger,
    },
    /// The item is open, but readiness says it may not be dispatched.
    ///
    /// The transition table answers "may a start begin from this state"; this
    /// answers "is there anything to start". They are different questions and
    /// the second one is the one the board's field table means by
    /// `blocked_by`: why an `open` item cannot be dispatched. A start that
    /// erased the note would dispatch work the plan has already said cannot
    /// run, and the note would be gone before anybody read it.
    NotReady {
        /// The item.
        item: ItemId,
        /// What stops it, as [`crate::Plan::readiness`] derived it.
        reason: Block,
    },
    /// The gate was red, so the merge must not be recorded.
    GateNotGreen {
        /// The item.
        item: ItemId,
    },
    /// The reviewer has not passed the item, so there is nothing to merge.
    NotPassed {
        /// The item.
        item: ItemId,
    },
    /// A failing review must say what to fix, and at least one finding must
    /// block. Otherwise the review passed and the item does not reopen.
    NoBlockingFinding {
        /// The item.
        item: ItemId,
    },
    /// A block report must say why.
    BlankBlockReason {
        /// The item.
        item: ItemId,
    },
    /// The command would have left the plan failing validation, so it did not
    /// happen.
    Invalid {
        /// Every violation, not the first.
        violations: Violations,
    },
}

impl Refusal {
    /// The stable code a report, a log line and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Refusal::ActorNotPermitted { .. } => "actor-not-permitted",
            Refusal::UnknownItem { .. } => "unknown-item",
            Refusal::UnknownPlan { .. } => "unknown-plan",
            Refusal::DuplicateItem { .. } => "duplicate-item",
            Refusal::ItemMovedBetweenPlans { .. } => "item-moved-between-plans",
            Refusal::ContentChangesState { .. } => "content-changes-state",
            Refusal::CreatorRevised { .. } => "creator-revised",
            Refusal::CreateWritesPosition { .. } => "create-writes-position",
            Refusal::IllegalTransition { .. } => "illegal-transition",
            Refusal::NotReady { .. } => "not-ready",
            Refusal::GateNotGreen { .. } => "gate-not-green",
            Refusal::NotPassed { .. } => "not-passed",
            Refusal::NoBlockingFinding { .. } => "no-blocking-finding",
            Refusal::BlankBlockReason { .. } => "blank-block-reason",
            Refusal::Invalid { .. } => "invalid",
        }
    }

    /// The item the refusal is about, for a report that groups by item.
    #[must_use]
    pub const fn item(&self) -> Option<ItemId> {
        match self {
            Refusal::ActorNotPermitted { item, .. }
            | Refusal::UnknownItem { item }
            | Refusal::DuplicateItem { item }
            | Refusal::ItemMovedBetweenPlans { item, .. }
            | Refusal::ContentChangesState { item, .. }
            | Refusal::CreatorRevised { item }
            | Refusal::CreateWritesPosition { item, .. }
            | Refusal::IllegalTransition { item, .. }
            | Refusal::NotReady { item, .. }
            | Refusal::GateNotGreen { item }
            | Refusal::NotPassed { item }
            | Refusal::NoBlockingFinding { item }
            | Refusal::BlankBlockReason { item } => Some(*item),
            Refusal::UnknownPlan { .. } | Refusal::Invalid { .. } => None,
        }
    }

    /// The violations, when this refusal is one.
    #[must_use]
    pub const fn violations(&self) -> Option<&Violations> {
        match self {
            Refusal::Invalid { violations } => Some(violations),
            _ => None,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::ActorNotPermitted {
                actor,
                operation,
                item,
            } => write!(
                f,
                "the {actor} may not {operation} on {item}: only the Plan agent and the \
                 human change content, and only the Orchestrator, the coordinator and the \
                 human move an item between states"
            ),
            Refusal::UnknownItem { item } => write!(f, "{item} is not in the plan"),
            Refusal::UnknownPlan { plan } => write!(
                f,
                "{plan} is not one of the plans this surface holds: add it before writing to it"
            ),
            Refusal::DuplicateItem { item } => {
                write!(f, "the plan already contains {item}")
            }
            Refusal::ItemMovedBetweenPlans { item, from, to } => write!(
                f,
                "{item} belongs to {from} and cannot be written into {to}"
            ),
            Refusal::ContentChangesState { item, field } => write!(
                f,
                "this edit of {item} changes `{field}`, which only a transition may write: \
                 send the content and the transition as two commands"
            ),
            Refusal::CreatorRevised { item } => write!(
                f,
                "this edit of {item} changes `creator`, which is written once when the item is \
                 created: the human gates read it, so a revision would rewrite who may withdraw \
                 the item"
            ),
            Refusal::CreateWritesPosition { item, field } => write!(
                f,
                "this create of {item} sets `{field}`, which only a transition may write: a new \
                 item starts open, with no lane and no ledger, and the position it reaches is \
                 the orchestrator's to give it"
            ),
            Refusal::NotReady { item, reason } => write!(
                f,
                "{item} cannot start: {reason}: a start takes the lane, and readiness is what \
                 says there is one to take"
            ),
            Refusal::IllegalTransition {
                item,
                from,
                trigger,
            } => {
                let allowed: Vec<&str> = trigger
                    .allowed_from()
                    .iter()
                    .map(|state| state.as_str())
                    .collect();
                write!(
                    f,
                    "`{trigger}` does not apply to {item} in state `{from}`: it starts from {}",
                    if allowed.is_empty() {
                        String::from("nothing")
                    } else {
                        allowed.join(" or ")
                    }
                )
            }
            Refusal::GateNotGreen { item } => write!(
                f,
                "the gate was red, so {item} was not merged: a merge is not done until the \
                 tree is green"
            ),
            Refusal::NotPassed { item } => write!(
                f,
                "{item} has no passing verdict, so there is nothing to merge"
            ),
            Refusal::NoBlockingFinding { item } => write!(
                f,
                "the findings on {item} contain nothing blocking, so the review passed: \
                 record a merge instead of a rework"
            ),
            Refusal::BlankBlockReason { item } => write!(
                f,
                "the block report on {item} says nothing, and a block without a reason \
                 cannot be unblocked"
            ),
            Refusal::Invalid { violations } => {
                write!(f, "the command was refused: {violations}")
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// Why a plan document did not parse, did not export, or did not write.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FormatError {
    /// The document is not valid TOML for this schema.
    Parse {
        /// The parser's message, which names the line and the key.
        message: String,
    },
    /// The document was written against a schema this build cannot read.
    Version {
        /// The version mismatch, as prose.
        message: String,
    },
    /// The document holds two items with one identifier.
    DuplicateItem {
        /// The identifier.
        item: ItemId,
    },
    /// The plan could not be serialized.
    Write {
        /// The serializer's message.
        message: String,
    },
    /// The export could not be written to disk.
    Io {
        /// The path, as it was written.
        path: String,
        /// What the operating system said.
        message: String,
    },
}

impl FormatError {
    /// The stable code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            FormatError::Parse { .. } => "plan-parse",
            FormatError::Version { .. } => "plan-version",
            FormatError::DuplicateItem { .. } => "plan-duplicate-item",
            FormatError::Write { .. } => "plan-write",
            FormatError::Io { .. } => "plan-io",
        }
    }
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::Parse { message } => {
                write!(f, "the plan document is not valid: {message}")
            }
            FormatError::Version { message } => {
                write!(f, "the plan document is not readable: {message}")
            }
            FormatError::DuplicateItem { item } => {
                write!(f, "the plan document lists {item} twice")
            }
            FormatError::Write { message } => write!(f, "the plan could not be written: {message}"),
            FormatError::Io { path, message } => {
                write!(f, "the export `{path}` could not be written: {message}")
            }
        }
    }
}

impl std::error::Error for FormatError {}

impl From<crate::item::ShapeError> for FormatError {
    fn from(error: crate::item::ShapeError) -> Self {
        FormatError::Parse {
            message: error.to_string(),
        }
    }
}

impl From<crate::state::VocabularyError> for FormatError {
    fn from(error: crate::state::VocabularyError) -> Self {
        FormatError::Parse {
            message: error.to_string(),
        }
    }
}
