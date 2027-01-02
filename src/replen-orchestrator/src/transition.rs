//! The transition table: state, event, guard, next state, effect.
//!
//! `INDEX.md` section "Item states" draws the diagram and `SPEC.md` section 10
//! states the four states; [`crate::replen_plan`] owns both as a store. This module is
//! the *policy* over that store: for one item and one event, which row applies,
//! what else must hold before it applies, and what it writes when it does.
//!
//! # What a row is, and what it is not
//!
//! A [`Row`] is five facts, and none of them is a function call:
//!
//! | Field | Answers |
//! |---|---|
//! | [`Row::trigger`] | which event this row is about |
//! | [`Row::from`] | the state it applies in |
//! | [`Row::to`] | the state it leaves the item in |
//! | [`Row::guards`] | what else must hold, beyond the state |
//! | [`Row::effect`] | which position fields it writes and which it clears |
//!
//! The table is a `const` slice, not a map: [`row`] scans nine entries in a
//! fixed order. A `HashMap` keyed by `(trigger, state)` would make the walk in
//! [`crate::replen_orchestrator::rows`] and the refusal a caller reads depend on iteration order, and
//! a table whose order is not written down is a table two runs can disagree
//! about. Nine entries are cheaper to scan than to hash.
//!
//! # The table is not a second store
//!
//! Every row's [`Effect`] is a claim about what [`crate::replen_plan::Plan::apply`] will
//! write, and the test `every_transition_row_agrees_with_the_store` falsifies
//! the claim by applying the command the row produces through the real store
//! and reading the item afterwards. So the table cannot drift from the store
//! silently: a row that names a field the store does not write fails a test.
//!
//! Both halves of the claim are checked the same way, and each row is walked
//! from an item that already holds every field the row claims to *clear*. That
//! is not a convenience. [`Field::is_set`] and [`Field::is_cleared`] both read
//! the before and the after item, so a walk that started from an item whose
//! cleared fields were already empty would pass without testing anything: the
//! claim would be satisfied by the fixture rather than by the store.
//!
//! What the table *adds* to the store is the guards. `replen-plan` answers "is
//! this transition legal from this state"; it deliberately does not answer "is
//! a lane free", "is the budget there", "has the item attempts left", "may this
//! role ask", or "has the owner approved cancelling this". Those are policy, and
//! they are here.
//!
//! # Three rows are sealed, and the seal is a type
//!
//! Nine rows is not nine equal rows. Four of them carry the transitions that
//! make the board trustworthy - a merge needs a passing verdict from a recorded
//! reviewer, a close needs a merge commit that is an ancestor of `ai/dev`, and a
//! reopen needs a finding and a reviewer - and those four are [`sealed::Sealed`]:
//! a type with no public constructor, minted by this crate and by nothing else.
//! The other five are [`sealed::Open`], the kind an extension surface takes.
//!
//! New states, new events, new guards and new effects stay possible. A new path
//! through the sealed three does not, and it is not refused: it cannot be
//! written down, because [`sealed::OpenState`] has no `closed` and
//! [`sealed::OpenTrigger`] has no `merge`. The [`sealed`] module is the whole of
//! that argument.
//!
//! # No row performs I/O
//!
//! Every input a row needs arrives as an argument: the item, the event, and a
//! [`Situation`] that carries the board's answers. Nothing here reads a clock, a
//! file, a socket or an environment variable, and there is no generator: an
//! identifier or a timestamp that has to be unique arrives from the caller. The
//! crate's dependency list is the proof of what it *cannot* reach, and the test
//! `the_crate_reads_no_clock_file_or_socket` is the proof that nobody added a
//! call to something already in reach.

use crate::replen_core::ItemId;
use crate::replen_plan::{
    BranchName, Close, Command, CommitSha, Finding, Gate, ItemState, Operation, Readiness, Role,
    Trigger, Verdict, WorkItem, WorktreePath, authority,
};

use crate::replen_orchestrator::error::Veto;
use crate::replen_orchestrator::gate::{Approval, HumanGate};

use self::sealed::{Open, OpenState, OpenTrigger, Seal, Sealed};

/// What happened, as the orchestrator sees it.
///
/// The seven events the orchestrator reacts to. The two content triggers -
/// [`Trigger::Create`] and [`Trigger::Revise`] - are deliberately absent: the
/// orchestrator does not add items and does not rewrite them, so an event it
/// could not act on would be a variant that only exists to be refused.
///
/// An event carries the payload the transition writes and nothing else. It has
/// no timestamp and no identifier of its own: those belong to the event log,
/// which is a later item's, and a clock here would make two runs of one board
/// disagree.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    /// An implementer took the lane.
    Start {
        /// The worktree it holds.
        worktree: WorktreePath,
        /// The branch it runs on.
        branch: BranchName,
    },
    /// The implementer reported a frozen commit.
    Report {
        /// The commit the reviewer will read.
        commit: CommitSha,
    },
    /// The implementer reported a block instead.
    Block {
        /// Why it cannot proceed.
        reason: String,
    },
    /// The reviewer answered.
    Verdict {
        /// The verdict. Only `pass` is a value: a failing review is
        /// [`Event::Fail`], because it moves the item and a stored `fail` would
        /// leave it in review with no way out.
        verdict: Verdict,
    },
    /// The reviewer returned blocking findings.
    Fail {
        /// What must be fixed.
        findings: Vec<Finding>,
    },
    /// The reviewed commit landed.
    Merge {
        /// Where it landed.
        merge_commit: CommitSha,
        /// What the gate said on the merged tree, as the caller measured it.
        gate: Gate,
    },
    /// An explicit close, without a merge.
    Close {
        /// Cancelled, or superseded by another item.
        close: Close,
    },
}

impl Event {
    /// Which trigger this event is.
    #[must_use]
    pub const fn trigger(&self) -> Trigger {
        match self {
            Self::Start { .. } => Trigger::Start,
            Self::Report { .. } => Trigger::Report,
            Self::Block { .. } => Trigger::Block,
            Self::Verdict { .. } => Trigger::Verdict,
            Self::Fail { .. } => Trigger::Fail,
            Self::Merge { .. } => Trigger::Merge,
            Self::Close { .. } => Trigger::Close,
        }
    }

    /// The store command this event records, as the role that records it.
    ///
    /// Total, because the event already carries every field the command needs:
    /// the only things missing are the item and the actor, and both are
    /// arguments. That is the property that keeps a transition from having to
    /// invent a value.
    #[must_use]
    pub fn command(&self, item: ItemId, actor: Role) -> Command {
        match self {
            Self::Start { worktree, branch } => Command::Start {
                actor,
                item,
                worktree: worktree.clone(),
                branch: branch.clone(),
                // The orchestrator never lifts a block: `Guard::Ready` vetoes
                // an item that is not ready, so a blocked item is reported to
                // the operator rather than dispatched. Lifting is the
                // coordinator's `start --unblock`, which is a different door.
                unblock: None,
            },
            Self::Report { commit } => Command::Report {
                actor,
                item,
                commit: commit.clone(),
            },
            Self::Block { reason } => Command::Block {
                actor,
                item,
                reason: reason.clone(),
            },
            Self::Verdict { verdict } => Command::Verdict {
                actor,
                item,
                verdict: *verdict,
            },
            Self::Fail { findings } => Command::Fail {
                actor,
                item,
                findings: findings.clone(),
            },
            Self::Merge { merge_commit, gate } => Command::Merge {
                actor,
                item,
                merge_commit: merge_commit.clone(),
                gate: *gate,
            },
            Self::Close { close } => Command::Close {
                actor,
                item,
                close: *close,
            },
        }
    }
}

/// Whether the budget admits another reservation.
///
/// One fact, not an arithmetic: `replen-budget` owns the arithmetic and A6.8 owns
/// the scheduler that asks it. The orchestrator needs to know whether to
/// dispatch or to report, and a number it computed itself would be a second
/// budget.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BudgetStanding {
    /// Another reservation fits.
    Admits,
    /// It does not.
    Exhausted,
}

/// Who created the item.
///
/// The board's provenance, which `replen-plan`'s schema does not carry: the plan
/// export records what an item *is*, not who typed it. The distinction is the
/// one human gate that is about authorship - cancelling an item the owner
/// created - so it arrives as an argument rather than being guessed from the
/// title.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Creator {
    /// The plan agent wrote it, from the schedule or a gap report.
    Plan,
    /// The owner wrote it.
    User,
}

/// Everything the policy needs that the item does not carry.
///
/// All of it is an argument. The readiness comes from
/// [`crate::replen_plan::Plan::readiness`], the lane count and the budget from the
/// scheduler, the gate result from whoever ran the gate, the creator from the
/// board, and the approval from the owner. None of it is read here, and none of
/// it is cached: a `Situation` describes one moment and is thrown away.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Situation {
    /// Who asks. The orchestrator in production; a test may name another role
    /// to prove the authority guard is live rather than decorative.
    pub actor: Role,
    /// The derived readiness of the item, from the plan.
    pub readiness: Readiness,
    /// How many lanes are free right now.
    pub free_lanes: u32,
    /// Whether the budget admits another reservation.
    pub budget: BudgetStanding,
    /// The last gate result on the merged tree.
    pub gate: Gate,
    /// Who created the item.
    pub creator: Creator,
    /// The owner's answer, when there is one.
    pub approval: Approval,
}

impl Situation {
    /// A board with one free lane, budget, a green gate and no approval: the
    /// situation of an item that may be started, before anything is known
    /// against it.
    ///
    /// The green gate is a default and not a claim: it is what the gate last
    /// said, and a merge still has to be told the result that was measured.
    #[must_use]
    pub const fn open(readiness: Readiness) -> Self {
        Self {
            actor: Role::Orchestrator,
            readiness,
            free_lanes: 1,
            budget: BudgetStanding::Admits,
            gate: Gate::Green,
            creator: Creator::Plan,
            approval: Approval::Absent,
        }
    }
}

impl Default for Situation {
    fn default() -> Self {
        Self::open(Readiness::Ready)
    }
}

/// One position field a transition may write or clear.
///
/// The names are `replen_plan`'s, and they are the fields
/// [`crate::replen_plan::Plan::apply`] refuses to let a content edit touch. The list is
/// the ledger a transition keeps, not every field of an item: `title` and
/// `acceptance` are content and no row here writes them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Field {
    /// `state`.
    State,
    /// `worktree`.
    Worktree,
    /// `branch`.
    Branch,
    /// `blocked_by`.
    BlockedBy,
    /// `verdict`.
    Verdict,
    /// `outcome`.
    Outcome,
    /// `commit`.
    Commit,
    /// `merge_commit`.
    MergeCommit,
    /// `findings`.
    Findings,
    /// `attempts`.
    Attempts,
}

impl Field {
    /// Every position field, for a walk that has to check them all.
    ///
    /// A table test that only looked at the fields a row declares could not see
    /// a field the store changed and the row forgot to mention, so the walk
    /// needs the whole list.
    pub const ALL: &'static [Self] = &[
        Self::State,
        Self::Worktree,
        Self::Branch,
        Self::BlockedBy,
        Self::Verdict,
        Self::Outcome,
        Self::Commit,
        Self::MergeCommit,
        Self::Findings,
        Self::Attempts,
    ];

    /// The field's name, as the plan export spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Worktree => "worktree",
            Self::Branch => "branch",
            Self::BlockedBy => "blocked_by",
            Self::Verdict => "verdict",
            Self::Outcome => "outcome",
            Self::Commit => "commit",
            Self::MergeCommit => "merge_commit",
            Self::Findings => "findings",
            Self::Attempts => "attempts",
        }
    }

    /// Whether the transition put a value in this field: it holds one now, and
    /// it did not hold that one before.
    ///
    /// Reading the pair rather than asking "is it `Some` now" is what makes a
    /// row's claim falsifiable. "The store writes this field" is a claim that
    /// the store *put* something there; an item that already carried the value
    /// would satisfy a test that only looked at the after state, and a row could
    /// then name a field the store never touches and still pass.
    ///
    /// "Set" means what the field means: a lane path is `Some` and different, a
    /// finding list is non-empty and different, and the attempt count is higher
    /// than it was. `state` is set when it moved, which is why a row's next state
    /// is also asserted against [`Row::to`] separately.
    #[must_use]
    pub fn is_set(self, before: &WorkItem, after: &WorkItem) -> bool {
        match self {
            Self::State => after.state != before.state,
            Self::Worktree => after.worktree.is_some() && after.worktree != before.worktree,
            Self::Branch => after.branch.is_some() && after.branch != before.branch,
            Self::BlockedBy => after.blocked_by.is_some() && after.blocked_by != before.blocked_by,
            Self::Verdict => after.verdict.is_some() && after.verdict != before.verdict,
            Self::Outcome => after.outcome.is_some() && after.outcome != before.outcome,
            Self::Commit => after.commit.is_some() && after.commit != before.commit,
            Self::MergeCommit => {
                after.merge_commit.is_some() && after.merge_commit != before.merge_commit
            }
            Self::Findings => !after.findings.is_empty() && after.findings != before.findings,
            Self::Attempts => after.attempts > before.attempts,
        }
    }

    /// Whether the transition changed this field at all, comparing before and
    /// after.
    ///
    /// This is the predicate the table walk needs in the other direction: a
    /// field that changed and is not declared is a row that has fallen behind
    /// the store, which [`Field::is_set`] cannot see.
    #[must_use]
    pub fn changed(self, before: &WorkItem, after: &WorkItem) -> bool {
        match self {
            Self::State => after.state != before.state,
            Self::Worktree => after.worktree != before.worktree,
            Self::Branch => after.branch != before.branch,
            Self::BlockedBy => after.blocked_by != before.blocked_by,
            Self::Verdict => after.verdict != before.verdict,
            Self::Outcome => after.outcome != before.outcome,
            Self::Commit => after.commit != before.commit,
            Self::MergeCommit => after.merge_commit != before.merge_commit,
            Self::Findings => after.findings != before.findings,
            Self::Attempts => after.attempts != before.attempts,
        }
    }

    /// Whether the transition cleared this field: it held a value, and it holds
    /// none now.
    ///
    /// Both halves are needed, for the same reason [`Field::is_set`] reads the
    /// pair. "It is empty now" is satisfied by an item that was empty all along,
    /// so a row could claim to clear a field the store never touches and pass.
    /// Requiring that it was set first makes the claim a claim about the write,
    /// and makes the fixture that leaves the field empty fail rather than pass.
    ///
    /// `state` is never cleared: an item always has a state, so a row that
    /// claimed to clear it would be a row that is wrong. That is why this
    /// answers `false` for it rather than being a fourth kind of nothing.
    #[must_use]
    pub fn is_cleared(self, before: &WorkItem, after: &WorkItem) -> bool {
        if !self.changed(before, after) {
            return false;
        }
        match self {
            Self::State => false,
            Self::Worktree => after.worktree.is_none(),
            Self::Branch => after.branch.is_none(),
            Self::BlockedBy => after.blocked_by.is_none(),
            Self::Verdict => after.verdict.is_none(),
            Self::Outcome => after.outcome.is_none(),
            Self::Commit => after.commit.is_none(),
            Self::MergeCommit => after.merge_commit.is_none(),
            Self::Findings => after.findings.is_empty(),
            Self::Attempts => after.attempts == 0,
        }
    }
}

/// What a transition does to the item, beyond moving the state.
///
/// Seven effects, one per row shape. Each is a claim about the store, and the
/// table test checks it against [`crate::replen_plan::Plan::apply`] rather than trusting
/// this list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    /// The implementer takes the lane: it holds a worktree and a branch, the
    /// block note is cleared and the attempt ledger goes up by one.
    TakesTheLane,
    /// The commit is frozen: the item carries the sha, and the previous
    /// verdict and findings are cleared because they were about another commit.
    FreezesCommit,
    /// The verdict is recorded and the item does not move.
    ///
    /// A pass keeps the item in review until the merge, so the moment of
    /// closure is the moment the tree went green rather than the moment a
    /// reviewer said yes.
    RecordsVerdict,
    /// The block is reported: the item reopens with the reason, and the lane is
    /// given back because whoever unblocks it may be someone else.
    Reopens,
    /// The review failed: the item returns to progress with the findings and
    /// without the commit, so the next report is a new frozen sha.
    ReturnsToRework,
    /// The reviewed commit landed: the item closes as `done` and the lane is
    /// released.
    Lands,
    /// The item is withdrawn: it closes as `cancelled` or `superseded`, and
    /// every field a live item was using is cleared.
    Withdraws,
}

impl Effect {
    /// The one-line name, for a report.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TakesTheLane => "takes-the-lane",
            Self::FreezesCommit => "freezes-commit",
            Self::RecordsVerdict => "records-verdict",
            Self::Reopens => "reopens",
            Self::ReturnsToRework => "returns-to-rework",
            Self::Lands => "lands",
            Self::Withdraws => "withdraws",
        }
    }

    /// The position fields the transition writes.
    #[must_use]
    pub const fn writes(self) -> &'static [Field] {
        match self {
            Self::TakesTheLane => &[
                Field::State,
                Field::Worktree,
                Field::Branch,
                Field::Attempts,
            ],
            Self::FreezesCommit => &[Field::State, Field::Commit],
            Self::RecordsVerdict => &[Field::Verdict],
            Self::Reopens => &[Field::State, Field::BlockedBy],
            Self::ReturnsToRework => &[Field::State, Field::Findings],
            Self::Lands => &[Field::State, Field::Outcome, Field::MergeCommit],
            Self::Withdraws => &[Field::State, Field::Outcome],
        }
    }

    /// The position fields the transition clears.
    #[must_use]
    pub const fn clears(self) -> &'static [Field] {
        match self {
            Self::TakesTheLane => &[Field::BlockedBy],
            Self::FreezesCommit => &[Field::Verdict, Field::Findings],
            Self::RecordsVerdict => &[],
            Self::Reopens => &[Field::Worktree, Field::Branch, Field::Findings],
            Self::ReturnsToRework => &[Field::Verdict, Field::Commit],
            Self::Lands => &[Field::Verdict, Field::Worktree, Field::Branch],
            Self::Withdraws => &[
                Field::Verdict,
                Field::Worktree,
                Field::Branch,
                Field::BlockedBy,
                Field::Findings,
            ],
        }
    }
}

/// Something that must hold before a row applies.
///
/// The state check is [`row`]'s, and these are everything else. A guard is a
/// predicate over the item, the event and the situation, and it answers with
/// the reason rather than with `false`: a refusal that says only "no" makes the
/// operator read the code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Guard {
    /// The role may drive a transition, per [`crate::replen_plan::authority`].
    Authority,
    /// The derived readiness says the item may be dispatched.
    Ready,
    /// A lane is free.
    LaneFree,
    /// The budget admits another reservation.
    BudgetAdmits,
    /// The item has not used its attempt ceiling.
    AttemptsLeft,
    /// A block report names a reason.
    ReasonGiven,
    /// At least one finding blocks.
    BlockingFinding,
    /// The item carries a passing verdict.
    Passed,
    /// The gate ran green.
    GreenGate,
    /// The item was not created by the owner, or the owner approved cancelling
    /// it.
    MayCancel,
}

impl Guard {
    /// The one-line name, for a report.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authority => "authority",
            Self::Ready => "ready",
            Self::LaneFree => "lane-free",
            Self::BudgetAdmits => "budget-admits",
            Self::AttemptsLeft => "attempts-left",
            Self::ReasonGiven => "reason-given",
            Self::BlockingFinding => "blocking-finding",
            Self::Passed => "passed",
            Self::GreenGate => "green-gate",
            Self::MayCancel => "may-cancel",
        }
    }

    /// Check the guard, or say why it fails.
    ///
    /// # Errors
    ///
    /// Returns the [`Veto`] the guard is about: one of
    /// [`Veto::ActorNotPermitted`], [`Veto::NotReady`], [`Veto::NoFreeLane`],
    /// [`Veto::BudgetExhausted`], [`Veto::AttemptsExhausted`],
    /// [`Veto::ReasonMissing`], [`Veto::NoBlockingFinding`],
    /// [`Veto::NotPassed`], [`Veto::GateNotGreen`] and
    /// [`Veto::NeedsHuman`], chosen by which guard this is and what the item
    /// and situation say.
    pub fn holds(self, item: &WorkItem, event: &Event, situation: &Situation) -> Result<(), Veto> {
        match self {
            Self::Authority => {
                if authority(situation.actor, Operation::DriveTransition) {
                    Ok(())
                } else {
                    Err(Veto::ActorNotPermitted {
                        actor: situation.actor,
                        item: item.id,
                    })
                }
            }
            Self::Ready => match &situation.readiness {
                Readiness::Ready => Ok(()),
                other => Err(Veto::NotReady {
                    item: item.id,
                    readiness: other.clone(),
                }),
            },
            Self::LaneFree => {
                if situation.free_lanes > 0 {
                    Ok(())
                } else {
                    Err(Veto::NoFreeLane { item: item.id })
                }
            }
            Self::BudgetAdmits => match situation.budget {
                BudgetStanding::Admits => Ok(()),
                BudgetStanding::Exhausted => Err(Veto::BudgetExhausted { item: item.id }),
            },
            Self::AttemptsLeft => {
                if item.attempts >= item.max_attempts {
                    Err(Veto::AttemptsExhausted {
                        item: item.id,
                        attempts: item.attempts,
                        max: item.max_attempts,
                    })
                } else {
                    Ok(())
                }
            }
            Self::ReasonGiven => match event {
                Event::Block { reason } if !reason.trim().is_empty() => Ok(()),
                _ => Err(Veto::ReasonMissing { item: item.id }),
            },
            Self::BlockingFinding => match event {
                Event::Fail { findings } if Finding::any_blocking(findings) => Ok(()),
                _ => Err(Veto::NoBlockingFinding { item: item.id }),
            },
            Self::Passed => {
                if item.verdict == Some(Verdict::Pass) {
                    Ok(())
                } else {
                    Err(Veto::NotPassed { item: item.id })
                }
            }
            Self::GreenGate => match event {
                Event::Merge {
                    gate: Gate::Green, ..
                } => Ok(()),
                _ => Err(Veto::GateNotGreen { item: item.id }),
            },
            Self::MayCancel => {
                if situation.creator == Creator::Plan {
                    Ok(())
                } else {
                    crate::replen_orchestrator::gate::require(
                        &situation.approval,
                        HumanGate::CancelUserCreated { item: item.id },
                    )
                }
            }
        }
    }
}

/// One row of the table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Row {
    /// The event the row is about.
    pub trigger: Trigger,
    /// The state it applies in.
    pub from: ItemState,
    /// The state it leaves the item in.
    pub to: ItemState,
    /// What else must hold, in the order it is checked.
    pub guards: &'static [Guard],
    /// What it writes and clears.
    pub effect: Effect,
}

/// The five rows an extension surface could have written itself.
///
/// They are built through [`sealed::Open::new`], the constructor that surface
/// takes, which is what makes the seal narrow rather than a freeze on the table:
/// everything outside the sealed three comes in by the same door a plan agent
/// would use.
const OPEN_ROWS: [Open; 5] = [
    Open::new(
        OpenTrigger::start(),
        OpenState::open(),
        OpenState::in_progress(),
        &[
            Guard::Authority,
            Guard::AttemptsLeft,
            Guard::Ready,
            Guard::LaneFree,
            Guard::BudgetAdmits,
        ],
        Effect::TakesTheLane,
    ),
    Open::new(
        OpenTrigger::report(),
        OpenState::in_progress(),
        OpenState::in_review(),
        &[Guard::Authority],
        Effect::FreezesCommit,
    ),
    Open::new(
        OpenTrigger::verdict(),
        OpenState::in_review(),
        OpenState::in_review(),
        &[Guard::Authority],
        Effect::RecordsVerdict,
    ),
    Open::new(
        OpenTrigger::block(),
        OpenState::in_progress(),
        OpenState::open(),
        &[Guard::Authority, Guard::ReasonGiven],
        Effect::Reopens,
    ),
    Open::new(
        OpenTrigger::fail(),
        OpenState::in_review(),
        OpenState::in_progress(),
        &[Guard::Authority, Guard::BlockingFinding],
        Effect::ReturnsToRework,
    ),
];

/// The four rows that carry a seal, in the order the table is read.
///
/// Written as [`Row`] literals rather than through [`sealed::Open`], because
/// that is the whole point of the split: the door an extension holds does not
/// open onto these rows. Their guards are the ones they always had - sealing is
/// about who may *add* a transition, not about weakening one that exists - and
/// `a_sealed_transition_keeps_its_guards` holds the merge to `Passed` and
/// `GreenGate` by running the refusal.
const SEALED_ROWS: [Sealed; 4] = [
    Sealed::new(
        Seal::Merge,
        Row {
            trigger: Trigger::Merge,
            from: ItemState::InReview,
            to: ItemState::Closed,
            guards: &[Guard::Authority, Guard::Passed, Guard::GreenGate],
            effect: Effect::Lands,
        },
    ),
    Sealed::new(
        Seal::Close,
        Row {
            trigger: Trigger::Close,
            from: ItemState::Open,
            to: ItemState::Closed,
            guards: &[Guard::Authority, Guard::MayCancel],
            effect: Effect::Withdraws,
        },
    ),
    Sealed::new(
        Seal::Close,
        Row {
            trigger: Trigger::Close,
            from: ItemState::InProgress,
            to: ItemState::Closed,
            guards: &[Guard::Authority, Guard::MayCancel],
            effect: Effect::Withdraws,
        },
    ),
    Sealed::new(
        Seal::Close,
        Row {
            trigger: Trigger::Close,
            from: ItemState::InReview,
            to: ItemState::Closed,
            guards: &[Guard::Authority, Guard::MayCancel],
            effect: Effect::Withdraws,
        },
    ),
];

/// The whole table, in the order it is read.
///
/// Nine rows: one per edge of the diagram, and three for the close, because a
/// close applies from every non-closed state. `Create` and `Revise` have no row
/// because they are content, and content is the Plan agent's.
static ROWS: [Row; 9] = [
    OPEN_ROWS[0].row(),
    OPEN_ROWS[1].row(),
    OPEN_ROWS[2].row(),
    OPEN_ROWS[3].row(),
    OPEN_ROWS[4].row(),
    SEALED_ROWS[0].row(),
    SEALED_ROWS[1].row(),
    SEALED_ROWS[2].row(),
    SEALED_ROWS[3].row(),
];

/// Every row, in the order the table is written.
#[must_use]
pub fn rows() -> &'static [Row] {
    &ROWS
}

/// The rows an extension surface could have written itself.
///
/// The complement of [`sealed_rows`] in [`rows`]: five rows, every one of them
/// built by the constructor the extension surface takes.
#[must_use]
pub const fn open_rows() -> &'static [Open] {
    &OPEN_ROWS
}

/// The rows whose transition nobody may add: the merge and the three closes.
///
/// Four rows, carrying two of the three seals. [`Seal::Reopen`] has no row
/// because [`crate::replen_plan::Trigger`] has no reopen event - the board script owns that
/// transition - so its seal is the absence of any row out of `closed`, which
/// `no_event_leaves_closed_so_a_reopen_cannot_be_added` holds.
#[must_use]
pub const fn sealed_rows() -> &'static [Sealed] {
    &SEALED_ROWS
}

/// The row for this event in this state, or the reason there is none.
///
/// A linear scan of nine entries, in table order, so two runs on one board find
/// the same row.
///
/// # Errors
///
/// Returns [`Veto::NoSuchTransition`] when the table has no row from `from` on
/// `trigger`, which is the pair the diagram does not have.
pub fn row(trigger: Trigger, from: ItemState) -> Result<&'static Row, Veto> {
    ROWS.iter()
        .find(|row| row.trigger == trigger && row.from == from)
        .ok_or(Veto::NoSuchTransition { trigger, from })
}

/// Decide one event against one item: the store command to apply, or the
/// reason it may not happen.
///
/// The order is the table's: find the row, check its guards in order, then
/// build the command. Nothing is written here and nothing is read: the caller
/// hands the command to [`crate::replen_plan::Plan::apply`], which validates the plan it
/// would produce and is the only thing that mutates an item.
///
/// # Errors
///
/// Returns [`Veto::NoSuchTransition`] when the table has no row for the event in
/// the item's state, and the [`Veto`] of the first guard in the row that fails.
pub fn step(item: &WorkItem, event: &Event, situation: &Situation) -> Result<Command, Veto> {
    let row = row(event.trigger(), item.state)?;
    for guard in row.guards {
        guard.holds(item, event, situation)?;
    }
    Ok(event.command(item.id, situation.actor))
}

/// The three transitions the board may not let anyone add, and the door that
/// cannot name them.
///
/// # Why a type, and not a check
///
/// This module exists because 48 items were closed on `review --verdict pass`
/// commands the coordinator typed to itself, with no reviewer session behind
/// them. That command is fixed. The lesson is not:
///
/// > A workflow whose rules the operator can extend is a workflow with no rules.
///
/// New states, new events, new guards and new effects are all fine. A new path
/// through the three transitions that make the board trustworthy is not,
/// because the bypass is exactly what an agent under pressure to finish would
/// add. So the seal is a type rather than a check:
///
/// - [`Sealed`] has no public constructor. The four rows carrying a seal are
///   minted by [`sealed_rows`] and by nothing else, so
///   "add a sealed row" is not a policy an extension could violate - it is a
///   value it cannot build.
/// - [`Open`] is what an extension surface takes, and its constructor takes
///   [`OpenTrigger`] and [`OpenState`]. No value of either names `merge`,
///   `close` or `closed`, so `in-review -> closed` is not refused by name: it
///   cannot be written down. The compiler says so, in the two `compile_fail`
///   examples on [`Open`].
///
/// This is the shape `crate::replen_roles::ReadOnlyGrant` uses for "the reviewer never
/// writes": the write door does not exist rather than being locked.
///
/// # The three, and what each carries
///
/// | Seal | Transition | The invariant |
/// |---|---|---|
/// | [`Seal::Merge`] | `in-review --merge--> closed` | a passing verdict from a recorded reviewer |
/// | [`Seal::Close`] | any live state `--close--> closed` | `done` only through a merge commit that is an ancestor of `ai/dev` |
/// | [`Seal::Reopen`] | `closed --reopen--> in-progress` | a finding and a reviewer, never a bare state edit |
///
/// The table holds rows for the first two. There is no `reopen` row because
/// [`crate::replen_plan::Trigger`] has no reopen event: the board script owns that
/// transition. The seal on it is the absence of any row out of `closed` - every
/// event is [`Veto::NoSuchTransition`] from
/// there - and no [`Open`] row can add one, because [`OpenState`] has no
/// `closed`.
///
/// # Sealing is about who may add, not about what exists
///
/// The four sealed rows keep every guard they had. Sealing the table cannot be
/// mistaken for emptying it: `a_sealed_transition_keeps_its_guards` runs the
/// merge's refusal, so a guard that was quietly dropped fails a test rather than
/// a merge.
///
/// # The board script is a second implementation, and the two must agree
///
/// `scripts/coord/dispatch.py` enforces the same three, because it is what the
/// coordinator actually runs. [`sealed::Condition`] names each condition once,
/// in both vocabularies - this crate's [`Veto::code`](crate::replen_orchestrator::Veto::code) and the
/// script's `BoardError` code - and
/// `the_board_script_refuses_the_same_conditions` reads the script's source at
/// compile time and fails when either side renames one. Where the crate cannot
/// see a condition at all, the condition says why, so an absence is an
/// admission with a reason rather than a gap nobody noticed.
pub mod sealed {
    use crate::replen_plan::{ItemState, Trigger};

    use super::{Effect, Guard, Row};

    /// Which invariant a sealed transition carries.
    ///
    /// A closed enum of exactly three. It is not the extensible vocabulary: an
    /// extension surface never names a [`Seal`] at all, and the three arms are
    /// the three the design lists.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
    pub enum Seal {
        /// `in-review --merge--> closed`: a merge needs a passing verdict from a
        /// recorded reviewer.
        Merge,
        /// A close, from any live state: an item becomes `done` only through a
        /// merge commit that is an ancestor of `ai/dev`.
        Close,
        /// `closed --reopen--> in-progress`: a reopen needs a finding and a
        /// reviewer, never a bare state edit.
        Reopen,
    }

    impl Seal {
        /// Every sealed transition, in the order the design lists them.
        pub const ALL: &'static [Self] = &[Self::Merge, Self::Close, Self::Reopen];

        /// The name this crate, a report and the board script share.
        #[must_use]
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Merge => "merge",
                Self::Close => "close",
                Self::Reopen => "reopen",
            }
        }

        /// The conditions this transition requires.
        #[must_use]
        pub const fn conditions(self) -> &'static [Condition] {
            match self {
                Self::Merge => MERGE,
                Self::Close => CLOSE,
                Self::Reopen => REOPEN,
            }
        }
    }

    impl core::fmt::Display for Seal {
        fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            formatter.write_str(self.as_str())
        }
    }

    /// One condition a sealed transition requires, named once for both
    /// implementations.
    ///
    /// `scripts/coord/dispatch.py` is a second implementation of these rules and
    /// the two must agree, so the condition has one name and two refusals: the
    /// crate's, where the crate can see the condition, and the script's always.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct Condition {
        /// The name both sides use, such as `verdict-passed`.
        pub name: &'static str,
        /// The crate's refusal code, or [`None`] when the crate cannot see the
        /// condition at all.
        pub veto: Option<&'static str>,
        /// The refusal `scripts/coord/dispatch.py` raises for it.
        pub script: &'static str,
        /// Why the crate cannot see the condition, empty when it can.
        ///
        /// A condition with no crate refusal and no reason here would be a gap
        /// the agreement test could not tell from an oversight, so a test
        /// requires one or the other.
        pub why: &'static str,
    }

    /// What a merge needs, beyond the row.
    const MERGE: &[Condition] = &[
        Condition {
            name: "verdict-passed",
            veto: Some("not-passed"),
            script: "BOARD_NOT_APPROVED",
            why: "",
        },
        Condition {
            name: "reviewer-recorded",
            veto: None,
            script: "BOARD_UNREVIEWED",
            why: "the plan schema carries the verdict and not the reviewer that gave it, so the \
                  board is the only place the author of a pass is recorded",
        },
        Condition {
            name: "gate-green",
            veto: Some("gate-not-green"),
            script: "BOARD_GATE_RED",
            why: "",
        },
        Condition {
            name: "reviewed-commit-is-a-parent",
            veto: None,
            script: "BOARD_REVIEWED_NOT_MERGED",
            why: "whether a commit is a parent of a merge is a question for the repository, and \
                  no row here may open one",
        },
        Condition {
            name: "resolution-reviewed",
            veto: None,
            script: "BOARD_CONFLICT_UNRESOLVED",
            why: "a landing that conflicts is recorded on the item and resolved on a new \
                  commit, so the merge that lands it must name the reviewed resolution rather \
                  than the commit that conflicted; the conflict is board metadata this crate \
                  does not carry, and the review of it is the board's recorded verdict",
        },
    ];

    /// What a close needs, beyond the row.
    const CLOSE: &[Condition] = &[
        Condition {
            name: "outcome-done-needs-a-merge",
            veto: None,
            script: "BOARD_OUTCOME_DONE_NEEDS_MERGE",
            why: "`done` is not expressible through a close at all: `crate::replen_plan::Close` is \
                  `Cancelled` or `Superseded`, so the crate refuses by shape rather than by code",
        },
        Condition {
            name: "merged-commit-is-an-ancestor",
            veto: None,
            script: "BOARD_NOT_MERGED",
            why: "ancestry is a git question, and this crate has no repository to ask",
        },
        Condition {
            name: "item-not-already-closed",
            veto: Some("no-such-transition"),
            script: "BOARD_ALREADY_CLOSED",
            why: "",
        },
    ];

    /// What a reopen needs, beyond the row it does not have.
    const REOPEN: &[Condition] = &[
        Condition {
            name: "item-is-closed",
            veto: None,
            script: "BOARD_NOT_CLOSED",
            why: "the crate has no reopen event, so it cannot refuse one from a live state: the \
                  absence of the row is the whole of its side",
        },
        Condition {
            name: "outcome-is-done",
            veto: None,
            script: "BOARD_REOPEN_NOT_DONE",
            why: "the outcome a close wrote is board metadata, and this crate has no reopen \
                  event through which to see it; a cancelled or superseded item has no lane to \
                  return to",
        },
        Condition {
            name: "finding-given",
            veto: None,
            script: "BOARD_FINDING_REQUIRED",
            why: "a reopen is a board edit with no row here; the finding is required by the \
                  script and by nothing in this crate",
        },
        Condition {
            name: "reviewer-named",
            veto: None,
            script: "BOARD_REVIEWER_REQUIRED",
            why: "the reviewer is board metadata, not a field of the plan",
        },
    ];

    /// A row whose transition nobody may add.
    ///
    /// No public constructor and no `From<Row>`: [`sealed_rows`](super::sealed_rows)
    /// mints the four that exist, so an extension surface holding [`Open`] has no
    /// expression that produces one of these.
    ///
    /// ```compile_fail,E0624
    /// use replen_base::replen_orchestrator::transition::sealed::{Seal, Sealed};
    /// use replen_base::replen_orchestrator::{Effect, Guard, Row};
    /// use replen_base::replen_plan::{ItemState, Trigger};
    ///
    /// // The door that is not there. A `Row` is public data and anyone may build
    /// // one, but a `Sealed` wrapping it cannot be minted outside this crate, so
    /// // "a row shaped like the merge" is not a sealed row.
    /// let forged = Sealed::new(
    ///     Seal::Merge,
    ///     Row {
    ///         trigger: Trigger::Merge,
    ///         from: ItemState::InReview,
    ///         to: ItemState::Closed,
    ///         guards: &[Guard::Passed],
    ///         effect: Effect::Lands,
    ///     },
    /// );
    /// # let _ = forged;
    /// ```
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct Sealed {
        seal: Seal,
        row: Row,
    }

    impl Sealed {
        /// Only this crate's table mints a sealed row.
        pub(super) const fn new(seal: Seal, row: Row) -> Self {
            Self { seal, row }
        }

        /// Which of the three this row carries.
        #[must_use]
        pub const fn seal(&self) -> Seal {
            self.seal
        }

        /// The row itself: the same five facts every row is.
        #[must_use]
        pub const fn row(&self) -> Row {
            self.row
        }
    }

    /// A row an extension surface may add.
    ///
    /// The constructor is the shape that surface takes, and it is why a bypass is
    /// a type error rather than a policy violation: `trigger` is an
    /// [`OpenTrigger`], which has no `merge` and no `close`, and `from` and `to`
    /// are [`OpenState`]s, which have no `closed`.
    ///
    /// ```compile_fail,E0599
    /// use replen_base::replen_orchestrator::transition::sealed::{Open, OpenState, OpenTrigger};
    /// use replen_base::replen_orchestrator::{Effect, Guard};
    ///
    /// // The bypass this item exists to make unwritable: a new event that moves
    /// // an `in-review` item straight to `closed`, with no merge and therefore no
    /// // passing verdict behind it. `OpenState` has no `closed`, so the row
    /// // cannot be built at all - there is nothing to refuse.
    /// let bypass = Open::new(
    ///     OpenTrigger::fail(),
    ///     OpenState::in_review(),
    ///     OpenState::closed(),
    ///     &[Guard::Authority],
    ///     Effect::Lands,
    /// );
    /// # let _ = bypass;
    /// ```
    ///
    /// ```compile_fail,E0308
    /// use replen_base::replen_orchestrator::transition::sealed::{Open, OpenState, OpenTrigger};
    /// use replen_base::replen_orchestrator::{Effect, Guard};
    /// use replen_base::replen_plan::Trigger;
    ///
    /// // The other half: the merge event has no name on this surface either, so
    /// // a second merge row cannot be added next to the sealed one.
    /// let bypass = Open::new(
    ///     Trigger::Merge,
    ///     OpenState::in_review(),
    ///     OpenState::in_progress(),
    ///     &[Guard::Authority],
    ///     Effect::Lands,
    /// );
    /// # let _ = bypass;
    /// ```
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct Open {
        row: Row,
    }

    impl Open {
        /// A row for one unsealed edge.
        ///
        /// Every argument is a value the surface can only obtain from the
        /// constructors below, which is the whole seal: there is no argument
        /// position in which `closed`, `merge` or `close` can appear.
        #[must_use]
        pub const fn new(
            trigger: OpenTrigger,
            from: OpenState,
            to: OpenState,
            guards: &'static [Guard],
            effect: Effect,
        ) -> Self {
            Self {
                row: Row {
                    trigger: trigger.0,
                    from: from.0,
                    to: to.0,
                    guards,
                    effect,
                },
            }
        }

        /// The row itself: the same five facts every row is.
        #[must_use]
        pub const fn row(&self) -> Row {
            self.row
        }
    }

    /// A trigger an extension surface may add a row for.
    ///
    /// Five of the seven events. The two content triggers have no row at all -
    /// content is the Plan agent's - and `merge` and `close` are sealed. There is
    /// no `from(Trigger)` and no `From<Trigger>`, so a sealed trigger cannot be
    /// carried in.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct OpenTrigger(Trigger);

    impl OpenTrigger {
        /// `open` to `in-progress`.
        #[must_use]
        pub const fn start() -> Self {
            Self(Trigger::Start)
        }

        /// `in-progress` to `in-review`.
        #[must_use]
        pub const fn report() -> Self {
            Self(Trigger::Report)
        }

        /// The reviewer's answer, which records a verdict and does not move the
        /// item.
        #[must_use]
        pub const fn verdict() -> Self {
            Self(Trigger::Verdict)
        }

        /// `in-progress` back to `open`.
        #[must_use]
        pub const fn block() -> Self {
            Self(Trigger::Block)
        }

        /// `in-review` back to `in-progress`.
        #[must_use]
        pub const fn fail() -> Self {
            Self(Trigger::Fail)
        }

        /// Every trigger the surface admits, for a walk that has to check them
        /// all.
        pub const ALL: &'static [Self] = &[
            Self::start(),
            Self::report(),
            Self::verdict(),
            Self::block(),
            Self::fail(),
        ];

        /// The event this row is about.
        #[must_use]
        pub const fn trigger(self) -> Trigger {
            self.0
        }
    }

    /// A state an extension surface may move an item between.
    ///
    /// Three of the four. `closed` is absent, which is what makes the bypass
    /// unwritable rather than refused: every edge into or out of `closed` is a
    /// sealed transition, so the surface has no name for it at either end.
    ///
    /// A state added to [`crate::replen_plan::ItemState`] is admitted by a reviewed edit to
    /// this type, which is the same kind of change as adding it to the store. It
    /// is deliberately not a door that turns an [`ItemState`] into an
    /// [`OpenState`]: such a door is how `closed` would get back in.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct OpenState(ItemState);

    impl OpenState {
        /// The state an item starts in.
        #[must_use]
        pub const fn open() -> Self {
            Self(ItemState::Open)
        }

        /// The state an implementer holds the lane in.
        #[must_use]
        pub const fn in_progress() -> Self {
            Self(ItemState::InProgress)
        }

        /// The state a reviewer holds a frozen commit in.
        #[must_use]
        pub const fn in_review() -> Self {
            Self(ItemState::InReview)
        }

        /// Every state the surface admits, for a walk that has to check them
        /// all.
        pub const ALL: &'static [Self] = &[Self::open(), Self::in_progress(), Self::in_review()];

        /// The state itself.
        #[must_use]
        pub const fn state(self) -> ItemState {
            self.0
        }
    }

    #[cfg(test)]
    mod tests {
        //! The seal, tested five ways: the sealed rows are in the table and keep
        //! their guards, the surface's value space holds no sealed edge, an
        //! unsealed transition added through it still works, the board script
        //! refuses the same conditions this crate does, and a merge conflict is a
        //! condition on that merge rather than a fifth state.
        //!
        //! The bypass itself is a `compile_fail` example on [`super::Open`], because
        //! "cannot be expressed" is a claim about the compiler and not about a
        //! refusal a test could catch at run time.

        use crate::replen_core::{ItemId, PlanId};
        use crate::replen_plan::{
            BranchName, Close, CommitSha, Finding, Gate, ItemState, Readiness, Trigger, Verdict,
            WorkItem, WorktreePath,
        };

        use super::{Open, OpenState, OpenTrigger, Seal};
        use crate::replen_orchestrator::transition::{open_rows, row, rows, sealed_rows, step};
        use crate::replen_orchestrator::{Effect, Event, Guard, Situation};

        type Fallible = Result<(), Box<dyn std::error::Error>>;

        /// The board script, as text.
        ///
        /// `include_str!` is resolved by the compiler, so this test reads no file
        /// at run time and the crate's promise that no transition opens one still
        /// holds. The script is the second implementation of these three rules;
        /// reading it here is what stops the two from drifting apart in silence.
        const SCRIPT: &str = include_str!("../tests/fixtures/coord/dispatch.py");

        fn item_in(state: ItemState) -> Result<WorkItem, Box<dyn std::error::Error>> {
            let id = ItemId::parse("item_0000000000000000000000000a")?;
            let plan = PlanId::parse("plan_0000000000000000000000000a")?;
            let mut item = WorkItem::new(id, plan, "a sealed transition");
            item.state = state;
            Ok(item)
        }

        fn passed(state: ItemState) -> Result<WorkItem, Box<dyn std::error::Error>> {
            let mut item = item_in(state)?;
            item.verdict = Some(Verdict::Pass);
            Ok(item)
        }

        fn merge_event(gate: Gate) -> Result<Event, Box<dyn std::error::Error>> {
            Ok(Event::Merge {
                merge_commit: CommitSha::parse("abcdef1")?,
                gate,
            })
        }

        fn situation() -> Situation {
            Situation::open(Readiness::Ready)
        }

        /// Every event the orchestrator reacts to, with a payload its guards
        /// accept.
        fn every_event() -> Result<Vec<Event>, Box<dyn std::error::Error>> {
            Ok(vec![
                Event::Start {
                    worktree: WorktreePath::parse(format!(
                        "{}/worktrees/A6.15",
                        crate::replen_core::WORKSPACE_MARKER
                    ))?,
                    branch: BranchName::parse("ai/dev-A6.15")?,
                },
                Event::Report {
                    commit: CommitSha::parse("abcdef0")?,
                },
                Event::Verdict {
                    verdict: Verdict::Pass,
                },
                Event::Block {
                    reason: String::from("the dependency moved under the item"),
                },
                Event::Fail {
                    findings: vec![Finding::blocking("the evidence list was not run")?],
                },
                merge_event(Gate::Green)?,
                Event::Close {
                    close: Close::Cancelled,
                },
            ])
        }

        #[test]
        fn the_sealed_three_are_marked_in_the_type_and_kept_in_the_table() -> Fallible {
            // Four rows carry a seal, because a close applies from three states.
            assert_eq!(sealed_rows().len(), 4, "the sealed set changed size");
            assert_eq!(open_rows().len(), 5, "the open set changed size");
            assert_eq!(rows().len(), 9, "the table lost or gained a row");

            let mut seals: Vec<Seal> = sealed_rows().iter().map(super::Sealed::seal).collect();
            seals.sort_unstable();
            seals.dedup();
            assert_eq!(
                seals,
                vec![Seal::Merge, Seal::Close],
                "a seal lost its rows, or a row lost its seal"
            );

            // Every sealed row is a row of the table, found by its own trigger and
            // state: the seal is on the table, not beside it.
            for sealed in sealed_rows() {
                let found = row(sealed.row().trigger, sealed.row().from)?;
                assert_eq!(found, &sealed.row(), "a sealed row is not in the table");
            }
            // And the open half is the same: `rows()` returns both, so the five
            // rows an extension could have written are found the same way.
            for open in open_rows() {
                let built = open.row();
                let found = row(built.trigger, built.from)?;
                assert_eq!(found, &built, "an open row is not in the table");
            }
            Ok(())
        }

        #[test]
        fn a_sealed_transition_keeps_its_guards() -> Fallible {
            // Sealing is about who may add a transition, not about removing what
            // the existing one checks. The merge keeps the pass and the gate; each
            // close keeps the owner's approval.
            let merge = row(Trigger::Merge, ItemState::InReview)?;
            assert_eq!(
                merge.guards,
                &[Guard::Authority, Guard::Passed, Guard::GreenGate],
                "the merge lost a guard"
            );
            for state in [ItemState::Open, ItemState::InProgress, ItemState::InReview] {
                let close = row(Trigger::Close, state)?;
                assert_eq!(
                    close.guards,
                    &[Guard::Authority, Guard::MayCancel],
                    "the close from {state} lost a guard"
                );
            }

            // And the guard is live rather than decorative: the sealed row refuses
            // an unpassed item by name, so a seal cannot be mistaken for an empty
            // table.
            let item = item_in(ItemState::InReview)?;
            let event = merge_event(Gate::Green)?;
            match step(&item, &event, &situation()) {
                Ok(command) => panic!("a sealed merge accepted an unpassed item: {command:?}"),
                Err(veto) => assert_eq!(veto.code(), "not-passed"),
            }
            Ok(())
        }

        #[test]
        fn merge_conflict_is_a_condition_not_a_state() -> Fallible {
            // The item that added this was titled "MergeConflict is a state".
            // It is not: a conflict is a fact about the landing, recorded beside
            // the four states. A fifth state would break every consumer that
            // matches on four, including every row in this table; the conflict is
            // a condition on the one merge that failed to land.
            assert_eq!(ItemState::ALL.len(), 4, "the state vocabulary grew");
            assert!(
                ItemState::ALL
                    .iter()
                    .all(|state| !state.as_str().contains("conflict")),
                "a conflict became a state"
            );
            assert!(ItemState::parse("merge-conflict").is_err());
            assert!(ItemState::parse("conflict").is_err());

            // The merge edge is unchanged: in-review still lands directly on
            // closed, under the same guards, in the same nine-row table. The
            // conflict adds a condition to that merge, not a row to the table.
            let merge = row(Trigger::Merge, ItemState::InReview)?;
            assert_eq!(merge.to, ItemState::Closed);
            assert_eq!(
                merge.guards,
                &[Guard::Authority, Guard::Passed, Guard::GreenGate],
                "the merge guard set changed"
            );
            assert_eq!(rows().len(), 9, "the table gained a row");

            let condition = Seal::Merge
                .conditions()
                .iter()
                .find(|condition| condition.name == "resolution-reviewed")
                .ok_or("the merge seal does not name the resolution condition")?;
            assert_eq!(condition.script, "BOARD_CONFLICT_UNRESOLVED");
            assert!(
                condition.veto.is_none(),
                "the crate cannot see a conflict this item records in the board"
            );
            assert!(
                !condition.why.is_empty(),
                "an invisible condition must say why"
            );
            assert!(
                SCRIPT.contains("\"resolution-reviewed\": \"BOARD_CONFLICT_UNRESOLVED\","),
                "dispatch.py does not name the resolution condition"
            );
            Ok(())
        }

        #[test]
        fn the_sealed_three_cannot_be_expressed_by_the_extension_surface() {
            // The value space of the extension surface, enumerated: every trigger
            // it admits against every pair of states it admits. Not one of the
            // shapes is a sealed edge. That is what "cannot express" means here -
            // the bypass is not refused, it is unwritable, and the two
            // `compile_fail` examples on `Open` are the proof for the shapes this
            // walk cannot even build.
            let mut shapes = 0usize;
            for trigger in OpenTrigger::ALL {
                for from in OpenState::ALL {
                    for to in OpenState::ALL {
                        let candidate = Open::new(*trigger, *from, *to, &[], Effect::TakesTheLane);
                        let built = candidate.row();
                        assert_ne!(
                            built.trigger,
                            Trigger::Merge,
                            "the surface can name a merge"
                        );
                        assert_ne!(
                            built.trigger,
                            Trigger::Close,
                            "the surface can name a close"
                        );
                        assert_ne!(
                            built.from,
                            ItemState::Closed,
                            "the surface can start an item from closed"
                        );
                        assert_ne!(built.to, ItemState::Closed, "the surface can reach closed");
                        shapes += 1;
                    }
                }
            }
            assert_eq!(shapes, 45, "the surface's value space shrank or grew");
        }

        #[test]
        fn an_unsealed_transition_added_through_the_surface_works() -> Fallible {
            // The narrow seal, not a freeze. The brief allows a new guard on an
            // unsealed transition, and the surface expresses one: the fail edge,
            // with the budget guard added to it.
            let added = Open::new(
                OpenTrigger::fail(),
                OpenState::in_review(),
                OpenState::in_progress(),
                &[
                    Guard::Authority,
                    Guard::BlockingFinding,
                    Guard::BudgetAdmits,
                ],
                Effect::ReturnsToRework,
            );
            let built = added.row();
            assert_eq!(built.trigger, Trigger::Fail);
            assert_eq!(built.from, ItemState::InReview);
            assert_eq!(built.to, ItemState::InProgress);
            assert_eq!(built.effect, Effect::ReturnsToRework);
            assert_eq!(built.guards.len(), 3, "the added guard was dropped");

            // The row it extends is a live row of the table, so this is a new guard
            // on a transition the board runs - the change the brief allows - and not
            // a shape in a test that nothing else could use.
            let shipped = row(Trigger::Fail, ItemState::InReview)?;
            assert_eq!(built.from, shipped.from);
            assert_eq!(built.to, shipped.to);
            assert_eq!(built.effect, shipped.effect);
            assert_eq!(
                built.guards.len(),
                shipped.guards.len() + 1,
                "the added row is not the shipped row plus one guard"
            );
            // And the five open rows of the table are built by this same
            // constructor, so the door the extension surface takes is the door the
            // table itself came through.
            assert_eq!(open_rows().len(), 5);

            // And the shipped row for that edge still runs, so the seal took the
            // ability to write a sealed transition and nothing else.
            let item = item_in(ItemState::InReview)?;
            let event = Event::Fail {
                findings: vec![Finding::blocking("the acceptance command was not run")?],
            };
            let command = step(&item, &event, &situation())?;
            assert_eq!(command.trigger(), Trigger::Fail);
            Ok(())
        }

        #[test]
        fn no_event_leaves_closed_so_a_reopen_cannot_be_added() -> Fallible {
            // The crate's half of the reopen seal: there is no row out of `closed`,
            // so every event is refused from there, and `OpenState` has no `closed`
            // for a surface to build one with. A reopen needs the script, a finding
            // and a reviewer.
            let item = item_in(ItemState::Closed)?;
            for event in every_event()? {
                match step(&item, &event, &situation()) {
                    Ok(command) => panic!("an event left closed: {command:?}"),
                    Err(veto) => {
                        assert_eq!(veto.code(), "no-such-transition", "for {event:?}");
                    }
                }
            }
            assert!(
                !OpenState::ALL
                    .iter()
                    .any(|state| state.state() == ItemState::Closed),
                "the surface can name the closed state"
            );
            Ok(())
        }

        #[test]
        fn the_board_script_refuses_the_same_conditions() -> Fallible {
            // `dispatch.py` is a second implementation of these three rules and the
            // two must agree. Each condition is named once, in both vocabularies:
            // the crate's refusal code and the script's. A rename on either side
            // fails here instead of becoming a rule only one of the two knows.
            for seal in Seal::ALL {
                let section = format!("\"{}\": {{", seal.as_str());
                assert!(
                    SCRIPT.contains(&section),
                    "dispatch.py does not carry the `{}` seal",
                    seal.as_str()
                );
                assert!(
                    !seal.conditions().is_empty(),
                    "the `{}` seal carries no condition",
                    seal.as_str()
                );
                for condition in seal.conditions() {
                    let table = format!("\"{}\": \"{}\",", condition.name, condition.script);
                    assert!(
                        SCRIPT.contains(&table),
                        "dispatch.py does not map `{}` to `{}`",
                        condition.name,
                        condition.script
                    );
                    let raised = format!("\"{}\"", condition.script);
                    assert!(
                        raised_near_a_board_error(SCRIPT, &raised),
                        "dispatch.py names `{}` for `{}` and never raises it",
                        condition.script,
                        condition.name
                    );
                    match condition.veto {
                        Some(code) => crate_refuses(code)?,
                        None => assert!(
                            !condition.why.is_empty(),
                            "`{}` is invisible to this crate and does not say why",
                            condition.name
                        ),
                    }
                }
            }
            Ok(())
        }

        /// Whether the script raises this code from a `BoardError`.
        ///
        /// A raise may be written on one line or with the code on the next, so
        /// the check is "this quoted code appears within a short window after
        /// `BoardError(`", not "this exact line exists".
        fn raised_near_a_board_error(script: &str, quoted: &str) -> bool {
            script.match_indices(quoted).any(|(index, _)| {
                let start = index.saturating_sub(40);
                script
                    .get(start..index)
                    .is_some_and(|window| window.contains("BoardError("))
            })
        }

        /// The crate's refusal for one of the codes a sealed condition names,
        /// produced by running the transition rather than by trusting the table.
        fn crate_refuses(code: &str) -> Fallible {
            let (item, event) = match code {
                "not-passed" => (item_in(ItemState::InReview)?, merge_event(Gate::Green)?),
                "gate-not-green" => (passed(ItemState::InReview)?, merge_event(Gate::Red)?),
                "no-such-transition" => (
                    item_in(ItemState::Closed)?,
                    Event::Close {
                        close: Close::Cancelled,
                    },
                ),
                other => panic!("no scenario produces the refusal `{other}`"),
            };
            match step(&item, &event, &situation()) {
                Ok(command) => panic!("the crate accepted a case it refuses by name: {command:?}"),
                Err(veto) => assert_eq!(
                    veto.code(),
                    code,
                    "the crate refuses `{}` with another code",
                    event.trigger()
                ),
            }
            Ok(())
        }
    }
}
