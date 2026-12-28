//! What the scheduler emits: dispatches, deferrals and the reason for each.
//!
//! A [`Schedule`] is the plan the item asks for. Every dispatch names the item,
//! the model, the worktree, the reservation that was taken before it started,
//! and why it ran now. Every deferral names the item and the condition that
//! stopped it. A deferred item is still in the queue; nothing in this module
//! is a drop.
//!
//! # Why every dispatch has a reason
//!
//! "It was at the front" is not an explanation when an operator is looking at
//! a wave. [`DispatchReason`] carries the priority class, the wait in ticks and
//! whether starvation promoted the item, plus the granted reservation. Those
//! are the inputs the ordering and the admission actually used, so the answer
//! is checkable rather than narrative.

use core::fmt;

use automata_budget::ReservationId;
use automata_core::ItemId;
use automata_plan::WorktreePath;

use crate::conflict::Conflict;
use crate::job::{Job, ModelKey, Priority};

/// What became of one enqueue attempt.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Submission {
    /// The job is in the pending queue.
    Queued,
    /// The queue was full. The job is handed back, never dropped.
    Deferred {
        /// The job the caller still owns.
        job: Box<Job>,
        /// Why it did not enter.
        reason: DeferralReason,
    },
}

/// Why a job is not running yet.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DeferralReason {
    /// The pending queue is at its configured capacity.
    QueueFull,
    /// Every lane is held by a running job.
    NoLane,
    /// The wall-clock deadline has passed.
    Deadline {
        /// The tick the deadline named.
        at: u64,
    },
    /// Another running or selected item conflicts with this one.
    Conflict {
        /// The item it conflicts with.
        item: ItemId,
        /// The rule that fired.
        conflict: Conflict,
    },
    /// The plan's own ceiling would be exceeded.
    PlanCeiling {
        /// The credits this dispatch would reserve.
        requested: u64,
        /// What the plan has already reserved or spent, in credits.
        committed: u64,
        /// The plan's declared ceiling.
        ceiling: u64,
    },
    /// The global pool cannot promise the reservation.
    Budget {
        /// The weighted tokens the reservation asks for.
        requested: u64,
        /// What the pool can still promise.
        available: u64,
    },
    /// The model's token bucket is empty.
    RateLimited {
        /// Ticks until the next request can be taken.
        retry_after: u64,
    },
}

impl DeferralReason {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            DeferralReason::QueueFull => "queue-full",
            DeferralReason::NoLane => "no-lane",
            DeferralReason::Deadline { .. } => "deadline",
            DeferralReason::Conflict { .. } => "conflict",
            DeferralReason::PlanCeiling { .. } => "plan-ceiling",
            DeferralReason::Budget { .. } => "budget",
            DeferralReason::RateLimited { .. } => "rate-limited",
        }
    }
}

impl fmt::Display for DeferralReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeferralReason::QueueFull => f.write_str("the pending queue is full"),
            DeferralReason::NoLane => f.write_str("every lane is held"),
            DeferralReason::Deadline { at } => {
                write!(f, "the wall-clock deadline at tick {at} has passed")
            }
            DeferralReason::Conflict { item, conflict } => {
                write!(f, "conflicts with {item}: {conflict}")
            }
            DeferralReason::PlanCeiling {
                requested,
                committed,
                ceiling,
            } => write!(
                f,
                "the plan would hold {requested} more credits on top of {committed}, past its \
                 ceiling of {ceiling}"
            ),
            DeferralReason::Budget {
                requested,
                available,
            } => write!(
                f,
                "the pool cannot reserve {requested} weighted tokens; it can promise \
                 {available}"
            ),
            DeferralReason::RateLimited { retry_after } => {
                write!(f, "the model is rate-limited for {retry_after} more ticks")
            }
        }
    }
}

/// Why one item was admitted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DispatchReason {
    /// The class the ordering used, after starvation.
    pub priority: Priority,
    /// How long the job waited, in ticks.
    pub waited: u64,
    /// Whether starvation raised the class.
    pub promoted: bool,
    /// The weighted tokens the reservation holds.
    pub reserved: u64,
}

impl fmt::Display for DispatchReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ready: priority {}, waited {} ticks, {} weighted tokens reserved",
            self.priority, self.waited, self.reserved
        )?;
        if self.promoted {
            f.write_str(" (promoted by the starvation guard)")?;
        }
        Ok(())
    }
}

/// One admitted item.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Dispatch {
    /// The item.
    pub item: ItemId,
    /// The model the run goes to.
    pub model: ModelKey,
    /// The worktree the run holds.
    pub worktree: WorktreePath,
    /// The reservation taken before the dispatch.
    pub reservation: ReservationId,
    /// Why it was admitted now.
    pub reason: DispatchReason,
}

impl fmt::Display for Dispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} on {} in {} with reservation {} ({})",
            self.item, self.model, self.worktree, self.reservation, self.reason
        )
    }
}

/// One item that stayed in the queue.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Deferral {
    /// The item.
    pub item: ItemId,
    /// Why it stayed.
    pub reason: DeferralReason,
}

impl fmt::Display for Deferral {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.item, self.reason)
    }
}

/// The scheduler's answer for one tick.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Schedule {
    /// The items admitted this tick, in dispatch order.
    pub dispatched: Vec<Dispatch>,
    /// The items left in the queue, in the order they were evaluated.
    pub deferred: Vec<Deferral>,
}

impl Schedule {
    /// Whether the schedule dispatched nothing and deferred nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.dispatched.is_empty() && self.deferred.is_empty()
    }

    /// The reason the named item was deferred, when it was.
    #[must_use]
    pub fn deferral(&self, item: ItemId) -> Option<&DeferralReason> {
        self.deferred
            .iter()
            .find(|deferral| deferral.item == item)
            .map(|deferral| &deferral.reason)
    }
}
