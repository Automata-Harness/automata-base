//! `STUCK`: work remains, and nothing can run.
//!
//! `STUCK` is a reported condition, not a fifth state. The four states are the
//! plan's, and adding a fifth would mean an item could be *in* stuck, which is
//! false: a stuck item is open, or in progress, or in review, and it is the
//! *board* that cannot move. So [`assess`] answers with a [`Progress`] and
//! never with a state.
//!
//! # Three answers, and the difference between them
//!
//! | Answer | When | What the caller does |
//! |---|---|---|
//! | [`Progress::Runnable`] | at least one item may start now | dispatch the wave |
//! | [`Progress::Waiting`] | nothing may start, but something is running | wait for that item's event |
//! | [`Progress::Stuck`] | nothing may start and nothing is running | escalate; there is no event to wait for |
//! | [`Progress::Complete`] | no work remains | nothing |
//!
//! The middle row is the one that is easy to get wrong. A board with every
//! lane busy and every other item blocked is not stuck: a report is coming, and
//! reporting it as stuck would page a person for a board that is working. A
//! board with an empty wave and nothing running is stuck, because no event any
//! item can produce will change it - only a person, or a content change, can.
//!
//! # Never spun on
//!
//! This module contains no loop over a board, no retry and no timer. [`assess`]
//! is a pure function of the plan and a [`Capacity`], so calling it twice
//! returns the same answer; the caller reads a [`Progress::Stuck`] as a report
//! to act on and stops. The alternative - poll until something becomes ready -
//! is a spin that looks like progress, and there is nothing here to poll.
//!
//! # A reason per item, not an empty wave
//!
//! A wave with nothing in it says nothing about *why*, so every non-closed item
//! that could not be dispatched appears in [`Stuck::reasons`] with its own
//! [`Why`]: a dependency it is waiting on, a dependency that withdrew, a
//! declared block, a cycle it is part of, an exhausted attempt ceiling, or the
//! board's own shortage of lanes or budget. The reasons are in identifier
//! order, because the plan iterates in identifier order and nothing here
//! re-sorts through a hash.

use crate::replen_core::ItemId;
use crate::replen_plan::{Block, ItemState, Outcome, Plan, Readiness};

use crate::replen_orchestrator::transition::BudgetStanding;

/// How much the board can run right now.
///
/// Two facts and no arithmetic: the scheduler (A6.8) decides how many lanes are
/// free and whether the budget admits another reservation, and hands both in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Capacity {
    /// How many lanes are free.
    pub free_lanes: u32,
    /// Whether the budget admits another reservation.
    pub budget: BudgetStanding,
}

impl Capacity {
    /// A board with `free_lanes` lanes and a budget that admits one more.
    #[must_use]
    pub const fn new(free_lanes: u32) -> Self {
        Self {
            free_lanes,
            budget: BudgetStanding::Admits,
        }
    }

    /// The same board, with the budget exhausted.
    #[must_use]
    pub const fn exhausted(free_lanes: u32) -> Self {
        Self {
            free_lanes,
            budget: BudgetStanding::Exhausted,
        }
    }
}

/// What the board should do next.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Progress {
    /// No item is open and unstarted: there is nothing left.
    Complete,
    /// These items may start now, in identifier order, and no more than the
    /// free lanes allow.
    Runnable {
        /// The wave to dispatch.
        dispatch: Vec<ItemId>,
    },
    /// Nothing may start, but something is running, so an event is expected.
    ///
    /// Not stuck: this is a board in motion. The blocked reasons are carried so
    /// a report can still say what is waiting on what.
    Waiting {
        /// The items holding a lane or a frozen commit.
        running: Vec<ItemId>,
        /// Why the open items cannot start.
        blocked: Vec<Reason>,
    },
    /// Work remains and nothing can run.
    Stuck(Stuck),
}

impl Progress {
    /// The wave to dispatch, when there is one.
    #[must_use]
    pub fn dispatch(&self) -> &[ItemId] {
        match self {
            Self::Runnable { dispatch } => dispatch,
            Self::Complete | Self::Waiting { .. } | Self::Stuck(_) => &[],
        }
    }

    /// The stuck report, when the board is stuck.
    #[must_use]
    pub const fn stuck(&self) -> Option<&Stuck> {
        match self {
            Self::Stuck(stuck) => Some(stuck),
            Self::Complete | Self::Runnable { .. } | Self::Waiting { .. } => None,
        }
    }

    /// Whether the board is stuck.
    #[must_use]
    pub const fn is_stuck(&self) -> bool {
        matches!(self, Self::Stuck(_))
    }
}

/// One item that cannot run, and why.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reason {
    /// The item.
    pub item: ItemId,
    /// What stops it.
    pub why: Why,
}

/// Why an open item cannot be dispatched.
///
/// Every variant names something an operator can act on. A variant that said
/// only "blocked" would be a report that requires reading the plan to
/// understand, which is the report this module exists to avoid.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Why {
    /// A dependency has not closed yet.
    WaitingOn {
        /// The dependency.
        dependency: ItemId,
    },
    /// A dependency closed as cancelled or superseded, so this item's premise
    /// was withdrawn and the plan must be amended before it runs.
    Withdrawn {
        /// The dependency.
        dependency: ItemId,
        /// How it closed.
        outcome: Outcome,
    },
    /// A dependency is closed and does not say how, which validation refuses
    /// and readiness therefore cannot answer.
    UnrecordedOutcome {
        /// The dependency.
        dependency: ItemId,
    },
    /// The item carries a `blocked_by` note.
    Declared {
        /// The note, verbatim.
        reason: String,
    },
    /// The item is part of a dependency cycle, and no member of a cycle can
    /// ever become ready.
    ///
    /// The whole path is carried, because the repair is to break one edge and
    /// the operator cannot choose without seeing which edges there are.
    Cycle {
        /// The cycle, first item repeated at the end.
        path: Vec<ItemId>,
    },
    /// The item is ready, but no lane is free.
    NoFreeLane,
    /// The item is ready, but the budget does not admit another reservation.
    BudgetExhausted,
    /// The item is ready, but it has used its attempt ceiling.
    AttemptsExhausted {
        /// How many times it has been started.
        attempts: u32,
        /// The ceiling its content declares.
        max: u32,
    },
}

impl Why {
    /// The stable code a report and a log line agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::WaitingOn { .. } => "waiting-on",
            Self::Withdrawn { .. } => "withdrawn",
            Self::UnrecordedOutcome { .. } => "unrecorded-outcome",
            Self::Declared { .. } => "declared",
            Self::Cycle { .. } => "cycle",
            Self::NoFreeLane => "no-free-lane",
            Self::BudgetExhausted => "budget-exhausted",
            Self::AttemptsExhausted { .. } => "attempts-exhausted",
        }
    }
}

impl core::fmt::Display for Why {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::WaitingOn { dependency } => write!(f, "waiting on {dependency}"),
            Self::Withdrawn {
                dependency,
                outcome,
            } => write!(
                f,
                "{dependency} closed as {outcome}, so the plan must be amended before this runs"
            ),
            Self::UnrecordedOutcome { dependency } => write!(
                f,
                "{dependency} is closed and does not say how, so it cannot be counted as done"
            ),
            Self::Declared { reason } => f.write_str(reason),
            Self::Cycle { path } => {
                let walk: Vec<String> = path.iter().map(ToString::to_string).collect();
                write!(f, "in a dependency cycle: {}", walk.join(" -> "))
            }
            Self::NoFreeLane => f.write_str("ready, but no lane is free"),
            Self::BudgetExhausted => {
                f.write_str("ready, but the budget does not admit another reservation")
            }
            Self::AttemptsExhausted { attempts, max } => write!(
                f,
                "started {attempts} times against a ceiling of {max}: the ceiling is content, so \
                 only the plan agent may raise it"
            ),
        }
    }
}

/// The board cannot progress, and here is why, item by item.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Stuck {
    reasons: Vec<Reason>,
}

impl Stuck {
    /// The reasons, in identifier order.
    ///
    /// `assess` sorts them, because the graph reasons and the capacity reasons
    /// are collected in two passes and a report an operator compares between
    /// runs must not depend on which pass found an item.
    #[must_use]
    pub fn reasons(&self) -> &[Reason] {
        &self.reasons
    }

    /// Why one item cannot run.
    #[must_use]
    pub fn of(&self, item: ItemId) -> Option<&Why> {
        self.reasons
            .iter()
            .find(|reason| reason.item == item)
            .map(|reason| &reason.why)
    }

    /// How many items are named.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.reasons.len()
    }

    /// Whether nothing is named, which a stuck report never is.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.reasons.is_empty()
    }
}

impl core::fmt::Display for Stuck {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "stuck: {} item(s) cannot run", self.reasons.len())?;
        for reason in &self.reasons {
            write!(f, "; {} {}", reason.item, reason.why)?;
        }
        Ok(())
    }
}

/// What the board should do next.
///
/// A pure function of the plan and the capacity: no clock, no I/O, no
/// randomness, and no iteration over a hash map. Two calls on one plan return
/// the same answer, which is what lets a report and a decision agree.
///
/// The cycle walk is [`crate::replen_plan::Plan::waves`], which is the plan's own
/// topological order and already reports the path that closes a cycle. Doing it
/// here would be a second cycle detector, and the two could disagree.
#[must_use]
pub fn assess(plan: &Plan, capacity: &Capacity) -> Progress {
    let cycle = match plan.waves() {
        Ok(_) => None,
        Err(found) => Some(found.path),
    };

    let mut running: Vec<ItemId> = Vec::new();
    let mut ready: Vec<ItemId> = Vec::new();
    let mut reasons: Vec<Reason> = Vec::new();
    let mut remaining = 0usize;

    for item in plan.items() {
        if item.state == ItemState::Closed {
            continue;
        }
        remaining += 1;
        if item.state != ItemState::Open {
            running.push(item.id);
            continue;
        }
        if let Some(path) = &cycle
            && path.contains(&item.id)
        {
            reasons.push(Reason {
                item: item.id,
                why: Why::Cycle { path: path.clone() },
            });
            continue;
        }
        // The ledger is checked before the graph, because an item that is out
        // of attempts cannot be started even once its dependencies close: the
        // ceiling is what must be raised, and reporting "waiting on a
        // dependency" would send the operator to fix the wrong thing.
        if item.attempts >= item.max_attempts {
            reasons.push(Reason {
                item: item.id,
                why: Why::AttemptsExhausted {
                    attempts: item.attempts,
                    max: item.max_attempts,
                },
            });
            continue;
        }
        match plan.readiness(item.id) {
            Ok(Readiness::Ready) => ready.push(item.id),
            Ok(Readiness::Blocked { reason }) => {
                reasons.push(Reason {
                    item: item.id,
                    why: from_block(reason),
                });
            }
            // An open item is either ready or blocked: `NotOpen` is what
            // readiness answers about a state this loop has already skipped,
            // and `Err` is what it answers about an item the plan does not
            // contain. Neither can happen here, and inventing a reason for
            // them would be a reason nobody can act on.
            Ok(Readiness::NotOpen { .. }) | Err(_) => {}
        }
    }

    if remaining == 0 {
        return Progress::Complete;
    }

    if !ready.is_empty() {
        if capacity.free_lanes == 0 {
            for item in ready {
                reasons.push(Reason {
                    item,
                    why: Why::NoFreeLane,
                });
            }
        } else if capacity.budget == BudgetStanding::Exhausted {
            for item in ready {
                reasons.push(Reason {
                    item,
                    why: Why::BudgetExhausted,
                });
            }
        } else {
            // A lane count wider than `usize` cannot happen on any target the
            // harness builds for, and a saturating conversion would need an
            // unwrap this crate does not allow outside tests.
            let lanes = capacity.free_lanes as usize;
            let dispatch: Vec<ItemId> = ready.into_iter().take(lanes).collect();
            return Progress::Runnable { dispatch };
        }
    }

    // The reasons are read by a person and compared between two runs, so the
    // order is the identifier's. A stable sort on a `Vec`, never a hash map's
    // order: the plan iterates in identifier order, but the capacity reasons
    // are appended after the graph reasons, so one sort is what makes the claim
    // true for every mix of them.
    reasons.sort_by_key(|reason| reason.item);

    if !running.is_empty() {
        return Progress::Waiting {
            running,
            blocked: reasons,
        };
    }

    Progress::Stuck(Stuck { reasons })
}

/// Translate the plan's own block into the orchestrator's reason.
fn from_block(block: Block) -> Why {
    match block {
        Block::OpenDependency { item } => Why::WaitingOn { dependency: item },
        Block::WithdrawnDependency { item, outcome } => Why::Withdrawn {
            dependency: item,
            outcome,
        },
        Block::Declared { reason } => Why::Declared { reason },
        Block::UnrecordedOutcome { item } => Why::UnrecordedOutcome { dependency: item },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_renders_as_prose() {
        let item = match ItemId::parse("item_00000000000000000000000001") {
            Ok(id) => id,
            Err(error) => panic!("the fixture should parse: {error}"),
        };
        assert_eq!(
            Why::WaitingOn { dependency: item }.to_string(),
            format!("waiting on {item}")
        );
        assert_eq!(Why::NoFreeLane.code(), "no-free-lane");
        assert_eq!(
            Why::Cycle {
                path: vec![item, item]
            }
            .to_string(),
            format!("in a dependency cycle: {item} -> {item}")
        );
    }
}
