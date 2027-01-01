//! Commands, transitions and the change each one records.
//!
//! Every mutation of a plan is a [`Command`], and every command names the
//! [`Role`] that asked for it. [`crate::replen_plan::Plan::apply`] either refuses the command
//! or returns the [`ItemChange`] it made: the actor, the item before and the
//! item after. Nothing mutates an item without producing one.
//!
//! # Why the actor is an argument and not an ambient fact
//!
//! `SPEC.md` section 10 splits authority in two: the Plan agent owns the
//! content, the Orchestrator owns the transitions, and the human may do both.
//! An authority check that reads an ambient "current user" is a check that can
//! be satisfied by a caller that lied about who it is. Here the actor is part
//! of the command, the command's *shape* decides which half of the authority it
//! needs ([`Operation`]), and a mismatch is [`crate::replen_plan::Refusal::ActorNotPermitted`]
//! before anything is built.
//!
//! The actor is the role that **records** the command, which is not always the
//! role that proposed it. `SPEC.md` gives the implementer and the reviewer
//! "propose only": an implementer's report and a reviewer's finding are
//! proposals, and the Orchestrator is what turns one into a state change. So
//! [`Command::Report`] carries the Orchestrator, and the implementer's own
//! attempt is refused rather than quietly accepted under someone else's name.
//!
//! # Why these payloads live here
//!
//! `replen-store` and `replen-events` are not dependencies of this crate, on purpose:
//! the plan is validated and mutated without a database, and a later item maps
//! [`ItemChange`] into the event log's payloads. The mapping is total and
//! lossless - a change carries the whole item on both sides - so the log can be
//! rebuilt from the plan and the plan can be rebuilt from the log, which is the
//! property replay needs. Defining the payloads here and mapping them there
//! also keeps the event vocabulary out of a crate that has no clock and no
//! store.

use serde::{Deserialize, Serialize};

use crate::replen_core::ItemId;

use crate::replen_plan::item::{BranchName, CommitSha, Finding, WorkItem, WorktreePath};
use crate::replen_plan::state::{ItemState, Outcome, Role};

/// Which command produced a change, and therefore which transition ran.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    /// A new item was added to the plan.
    Create,
    /// An existing item's content was changed.
    Revise,
    /// `open` to `in-progress`: an implementer took the lane.
    Start,
    /// `in-progress` to `in-review`: the implementer reported a commit.
    Report,
    /// The reviewer's answer, recorded on an item in review. It does not move
    /// the item: a pass leaves it in review, waiting for the merge, and a fail
    /// is [`Trigger::Fail`] instead.
    Verdict,
    /// `in-progress` to `open`: the implementer reported a block.
    Block,
    /// `in-review` to `in-progress`: the reviewer returned blocking findings.
    Fail,
    /// `in-review` to `closed` as `done`: the reviewed commit landed.
    Merge,
    /// Any non-closed state to `closed`, as `cancelled` or `superseded`.
    Close,
}

impl Trigger {
    /// The one-line name, as the export and a report spell it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Revise => "revise",
            Self::Start => "start",
            Self::Report => "report",
            Self::Verdict => "verdict",
            Self::Block => "block",
            Self::Fail => "fail",
            Self::Merge => "merge",
            Self::Close => "close",
        }
    }

    /// The state this trigger moves an item *from*, or `None` when it does not
    /// move the item at all.
    #[must_use]
    pub const fn allowed_from(self) -> &'static [ItemState] {
        match self {
            Self::Create | Self::Revise => &[],
            Self::Start => &[ItemState::Open],
            Self::Report | Self::Block => &[ItemState::InProgress],
            Self::Verdict | Self::Fail | Self::Merge => &[ItemState::InReview],
            Self::Close => &[ItemState::Open, ItemState::InProgress, ItemState::InReview],
        }
    }

    /// The state the item is in afterwards, or `None` when the trigger does not
    /// change it.
    ///
    /// A verdict is the one case where the item stays where it is: a pass keeps
    /// it in review, waiting for a merge, and the merge is what moves it.
    #[must_use]
    pub const fn target(self) -> Option<ItemState> {
        match self {
            Self::Create | Self::Revise => None,
            Self::Start | Self::Fail => Some(ItemState::InProgress),
            Self::Report | Self::Verdict => Some(ItemState::InReview),
            Self::Block => Some(ItemState::Open),
            Self::Merge | Self::Close => Some(ItemState::Closed),
        }
    }

    /// Whether this trigger moves an item between states.
    ///
    /// False for the two content triggers, and true for everything else. A
    /// verdict belongs to the transition half even though a pass leaves the item
    /// where it is: recording it is the orchestrator's act, not the Plan agent's.
    #[must_use]
    pub const fn is_transition(self) -> bool {
        self.target().is_some()
    }
}

/// Which half of the authority table a command needs.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Operation {
    /// Changing what an item says: the Plan agent's half.
    MutateContent,
    /// Moving an item between states: the Orchestrator's half.
    DriveTransition,
}

impl Operation {
    /// The one-line name, for a refusal message.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MutateContent => "change plan content",
            Self::DriveTransition => "drive an item transition",
        }
    }
}

impl core::fmt::Display for Operation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl core::fmt::Display for Trigger {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the gate said, as the caller measured it.
///
/// This crate does not run gates: the gate is a script and a process
/// (`scripts/gates/`), and running one is the merge queue's job (A6.9). What the
/// transition *requires* is that a gate ran and was green, so the outcome is an
/// argument, and [`Gate::Red`] is a refusal rather than something the store
/// records and hopes nobody reads.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Gate {
    /// The gate ran and was clean.
    Green,
    /// The gate ran and failed, so the merge must not be recorded.
    Red,
}

/// How an explicit close finishes an item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Close {
    /// Withdrawn; nothing landed.
    Cancelled,
    /// Replaced by another item, which the closed item keeps a link to.
    Superseded {
        /// The item that replaced this one.
        by: ItemId,
    },
}

impl Close {
    /// The outcome this close records.
    #[must_use]
    pub const fn outcome(self) -> Outcome {
        match self {
            Self::Cancelled => Outcome::Cancelled,
            Self::Superseded { .. } => Outcome::Superseded,
        }
    }

    /// The item that replaced this one, when one did.
    #[must_use]
    pub const fn superseded_by(self) -> Option<ItemId> {
        match self {
            Self::Cancelled => None,
            Self::Superseded { by } => Some(by),
        }
    }
}

/// One requested mutation, with the role that asked for it.
///
/// The variants are the whole surface of the store. A command that is not here
/// does not exist, which is how "no tool lets the Plan agent change an item's
/// state" (A6.3) is enforced by construction rather than by a check in the tool
/// layer: there is no content command that writes a state field, and
/// [`crate::replen_plan::Plan::apply`] refuses a [`Command::Revise`] that changes one and a
/// [`Command::Create`] that arrives with one already written. Both carry a whole
/// [`WorkItem`], so both are checked against the position half rather than
/// trusted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Command {
    /// Add an item to the plan.
    Create {
        /// Who asked.
        actor: Role,
        /// The item, already built and shape-valid.
        item: WorkItem,
    },
    /// Replace an item's content, leaving its position untouched.
    Revise {
        /// Who asked.
        actor: Role,
        /// The item as it should read afterwards.
        item: WorkItem,
    },
    /// Take the lane: `open` to `in-progress`.
    ///
    /// The item must be ready, not merely open: a dependency that has not
    /// landed, a dependency whose premise was withdrawn, and a dependency that
    /// closed without saying how all refuse the start. A *declared* block - the
    /// note a block report left behind - refuses it too, unless the caller lifts
    /// it with the `unblock` argument below, which is the coordinator saying the
    /// obstacle is gone.
    Start {
        /// Who asked.
        actor: Role,
        /// The item.
        item: ItemId,
        /// The worktree the implementer holds.
        worktree: WorktreePath,
        /// The branch it runs on.
        branch: BranchName,
        /// The coordinator's word that a declared block has been resolved.
        ///
        /// `None` means "I am not lifting anything", which is the only thing
        /// the orchestrator ever says: it vetoes an unready item rather than
        /// dispatching it. `Some(reason)` must equal the item's own
        /// `blocked_by`, so the claim names the obstacle it lifts and a start
        /// cannot quietly erase a note it never read.
        ///
        /// This is the store's half of `dispatch.py start --unblock`, which
        /// exists because a blocked item otherwise has no route back: `start`
        /// refuses it and `report` needs it to be in-progress, so a coordinator
        /// that has resolved the obstacle could not say so.
        unblock: Option<String>,
    },
    /// Report a frozen commit: `in-progress` to `in-review`.
    Report {
        /// Who asked.
        actor: Role,
        /// The item.
        item: ItemId,
        /// The commit the reviewer will read.
        commit: CommitSha,
    },
    /// Record the reviewer's passing verdict on an item in review.
    ///
    /// A failing review is [`Command::Fail`], not this: a `fail` verdict is not
    /// stored, because the item leaves review and carries the findings instead.
    Verdict {
        /// Who asked. The reviewer proposes; the orchestrator records.
        actor: Role,
        /// The item.
        item: ItemId,
        /// The verdict.
        verdict: crate::replen_plan::state::Verdict,
    },
    /// Report a block: `in-progress` back to `open`, with the reason.
    Block {
        /// Who asked.
        actor: Role,
        /// The item.
        item: ItemId,
        /// Why it cannot proceed.
        reason: String,
    },
    /// Return blocking findings: `in-review` back to `in-progress`.
    Fail {
        /// Who asked.
        actor: Role,
        /// The item.
        item: ItemId,
        /// What must be fixed. At least one must block, or the review passed.
        findings: Vec<Finding>,
    },
    /// Record the merge: `in-review` to `closed` as `done`.
    Merge {
        /// Who asked.
        actor: Role,
        /// The item.
        item: ItemId,
        /// Where the reviewed commit landed.
        merge_commit: CommitSha,
        /// What the gate said on the merged tree.
        gate: Gate,
    },
    /// Close an item without a merge.
    Close {
        /// Who asked.
        actor: Role,
        /// The item.
        item: ItemId,
        /// Cancelled, or superseded by another item.
        close: Close,
    },
}

impl Command {
    /// Who asked for the mutation.
    #[must_use]
    pub const fn actor(&self) -> Role {
        match self {
            Self::Create { actor, .. }
            | Self::Revise { actor, .. }
            | Self::Start { actor, .. }
            | Self::Report { actor, .. }
            | Self::Verdict { actor, .. }
            | Self::Block { actor, .. }
            | Self::Fail { actor, .. }
            | Self::Merge { actor, .. }
            | Self::Close { actor, .. } => *actor,
        }
    }

    /// The item the command is about.
    #[must_use]
    pub const fn item(&self) -> ItemId {
        match self {
            Self::Create { item, .. } | Self::Revise { item, .. } => item.id,
            Self::Start { item, .. }
            | Self::Report { item, .. }
            | Self::Verdict { item, .. }
            | Self::Block { item, .. }
            | Self::Fail { item, .. }
            | Self::Merge { item, .. }
            | Self::Close { item, .. } => *item,
        }
    }

    /// Which transition this command runs.
    #[must_use]
    pub const fn trigger(&self) -> Trigger {
        match self {
            Self::Create { .. } => Trigger::Create,
            Self::Revise { .. } => Trigger::Revise,
            Self::Start { .. } => Trigger::Start,
            Self::Report { .. } => Trigger::Report,
            Self::Verdict { .. } => Trigger::Verdict,
            Self::Block { .. } => Trigger::Block,
            Self::Fail { .. } => Trigger::Fail,
            Self::Merge { .. } => Trigger::Merge,
            Self::Close { .. } => Trigger::Close,
        }
    }

    /// Which half of the authority table this command needs.
    #[must_use]
    pub const fn operation(&self) -> Operation {
        match self.trigger() {
            Trigger::Create | Trigger::Revise => Operation::MutateContent,
            Trigger::Start
            | Trigger::Report
            | Trigger::Verdict
            | Trigger::Block
            | Trigger::Fail
            | Trigger::Merge
            | Trigger::Close => Operation::DriveTransition,
        }
    }
}

/// One mutation, recorded: who made it, what the item said before, what it says
/// now.
///
/// The whole item on both sides, not a patch. A patch language would be a
/// second schema to validate and a second way for the log and the plan to
/// disagree; a pair of snapshots cannot disagree with itself. The cost is that
/// an event carries the item's text twice, which for a few hundred items of
/// prose is not a cost worth a schema.
///
/// `before` is [`None`] for exactly one case: the creation of an item. Nothing
/// is deleted, so there is no case where `after` is absent - a superseded item
/// keeps its body and gains a link.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemChange {
    /// The plan the change belongs to.
    pub plan: crate::replen_core::PlanId,
    /// The item that changed.
    pub item: ItemId,
    /// The role that asked for it.
    pub actor: Role,
    /// Which command produced it.
    pub trigger: Trigger,
    /// The item before, absent only when the item was just created.
    pub before: Option<WorkItem>,
    /// The item after.
    pub after: WorkItem,
}

impl ItemChange {
    /// The state the item left, when it left one.
    #[must_use]
    pub fn from_state(&self) -> Option<ItemState> {
        self.before.as_ref().map(|item| item.state)
    }

    /// The state the item is in now.
    #[must_use]
    pub const fn to_state(&self) -> ItemState {
        self.after.state
    }

    /// Whether the change moved the item between states.
    ///
    /// A creation did not: there was no item to leave, so there is no state it
    /// came from. That is the same answer [`Trigger::is_transition`] gives, and
    /// the two have to agree: a change a tool reports as a transition is a
    /// transition, whichever question was asked.
    #[must_use]
    pub fn is_transition(&self) -> bool {
        self.before
            .as_ref()
            .is_some_and(|before| before.state != self.after.state)
    }
}
