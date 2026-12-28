//! The typed refusals a scheduler entry point can return.
//!
//! Three kinds, and the difference between them is what the caller should do:
//!
//! - [`SetupError`] is a configuration a scheduler cannot run with at all:
//!   zero lanes, a zero queue, a rate bucket with a zero dimension.
//! - [`Refusal`] is about one item: it is unknown, not ready, too deep, already
//!   queued, or asks for a reservation that does not exist as a number.
//! - [`SchedulerError`] is about the running scheduler: an item that is not
//!   running, or a ledger operation that failed for a reason the caller cannot
//!   fix by waiting. A budget shortage is **not** here; it is a deferral, and
//!   it is reported in the schedule.

use core::fmt;

use automata_budget::BudgetError;
use automata_core::{ItemId, PlanId};
use automata_plan::Readiness;

/// Why a scheduler cannot be built.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SetupError {
    /// `max_subagents` is zero, so no lane can ever open.
    NoSubagents,
    /// `cores` is zero, so no lane is useful.
    NoCores,
    /// `queue_capacity` is zero, so every job would be deferred forever.
    EmptyQueue,
    /// A token bucket dimension is zero.
    BucketZero {
        /// The field that was zero.
        field: &'static str,
    },
}

impl SetupError {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            SetupError::NoSubagents => "no-subagents",
            SetupError::NoCores => "no-cores",
            SetupError::EmptyQueue => "empty-queue",
            SetupError::BucketZero { .. } => "bucket-zero",
        }
    }
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SetupError::NoSubagents => {
                f.write_str("max_subagents is zero: a scheduler with no lane admits nothing")
            }
            SetupError::NoCores => {
                f.write_str("cores is zero: every lane would be wider than the machine")
            }
            SetupError::EmptyQueue => {
                f.write_str("queue_capacity is zero: every job would be deferred forever")
            }
            SetupError::BucketZero { field } => write!(
                f,
                "a token bucket's `{field}` is zero, which can never refill or admit"
            ),
        }
    }
}

impl std::error::Error for SetupError {}

/// Why one item cannot enter the scheduler.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The plan does not hold this item.
    UnknownItem {
        /// The item that was asked for.
        item: ItemId,
    },
    /// The item is not in the ready set: a dependency is open or withdrew, the
    /// item is not open, or a declared block stands.
    NotReady {
        /// The item.
        item: ItemId,
        /// The derived readiness answer.
        readiness: Readiness,
    },
    /// The item has already used every attempt the plan allows.
    AttemptsExhausted {
        /// The item.
        item: ItemId,
        /// How many attempts it has used.
        attempts: u32,
        /// The ceiling.
        max: u32,
    },
    /// The plan declares a negative budget reserve.
    NegativeReserve {
        /// The item.
        item: ItemId,
        /// The declaration.
        declared: i64,
    },
    /// The plan declares a negative budget ceiling.
    NegativeCeiling {
        /// The plan.
        plan: PlanId,
        /// The declaration.
        ceiling: i64,
    },
    /// A job asks for a reservation of no credits.
    ZeroReserve {
        /// The item.
        item: ItemId,
    },
    /// A reserve of credits does not fit in the pool's weighted-token unit.
    ReserveOverflow {
        /// The item.
        item: ItemId,
        /// The credits the item declared.
        credits: u64,
        /// What one credit is worth.
        tokens_per_credit: u64,
    },
    /// The job nests deeper than the configured delegation depth.
    TooDeep {
        /// The item.
        item: ItemId,
        /// The depth the job asked for.
        depth: u32,
        /// The deepest depth configured.
        max: u32,
    },
    /// The item is already queued or running.
    Duplicate {
        /// The item.
        item: ItemId,
    },
    /// Two jobs for one plan disagree about the plan's ceiling.
    PlanCeilingMismatch {
        /// The plan.
        plan: PlanId,
        /// The ceiling already registered from the first job.
        existing: u64,
        /// The ceiling this job offered.
        offered: u64,
    },
    /// The run's attribution could not be built.
    Attribution {
        /// The budget crate's refusal, which names the missing field.
        error: BudgetError,
    },
}

impl Refusal {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Refusal::UnknownItem { .. } => "unknown-item",
            Refusal::NotReady { .. } => "not-ready",
            Refusal::AttemptsExhausted { .. } => "attempts-exhausted",
            Refusal::NegativeReserve { .. } => "negative-reserve",
            Refusal::NegativeCeiling { .. } => "negative-ceiling",
            Refusal::ZeroReserve { .. } => "zero-reserve",
            Refusal::ReserveOverflow { .. } => "reserve-overflow",
            Refusal::TooDeep { .. } => "too-deep",
            Refusal::Duplicate { .. } => "duplicate",
            Refusal::PlanCeilingMismatch { .. } => "plan-ceiling-mismatch",
            Refusal::Attribution { .. } => "attribution",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::UnknownItem { item } => write!(f, "{item} is not in the plan"),
            Refusal::NotReady { item, readiness } => {
                write!(f, "{item} is not ready: {readiness}")
            }
            Refusal::AttemptsExhausted {
                item,
                attempts,
                max,
            } => write!(
                f,
                "{item} has used {attempts} of {max} attempts; raise the ceiling before \
                 dispatching it again"
            ),
            Refusal::NegativeReserve { item, declared } => write!(
                f,
                "{item} declares a budget reserve of {declared}; a reserve is a cost, never \
                 a refund"
            ),
            Refusal::NegativeCeiling { plan, ceiling } => {
                write!(
                    f,
                    "{plan} declares a budget ceiling of {ceiling}, below zero"
                )
            }
            Refusal::ZeroReserve { item } => write!(
                f,
                "{item} asks for a reservation of zero credits; a dispatch without a \
                 reservation spends without a ceiling"
            ),
            Refusal::ReserveOverflow {
                item,
                credits,
                tokens_per_credit,
            } => write!(
                f,
                "{item} reserves {credits} credits of {tokens_per_credit} weighted tokens \
                 each, which does not fit in a u64"
            ),
            Refusal::TooDeep { item, depth, max } => write!(
                f,
                "{item} asks for depth {depth}; the configured maximum is {max}"
            ),
            Refusal::Duplicate { item } => {
                write!(f, "{item} is already queued or running")
            }
            Refusal::PlanCeilingMismatch {
                plan,
                existing,
                offered,
            } => write!(
                f,
                "{plan} was registered with a ceiling of {existing}; this job says {offered}"
            ),
            Refusal::Attribution { error } => write!(f, "the run is not attributable: {error}"),
        }
    }
}

impl std::error::Error for Refusal {}

/// Why a running scheduler refused an operation.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SchedulerError {
    /// The item is not in the running set.
    NotRunning {
        /// The item.
        item: ItemId,
    },
    /// A ledger operation failed for a reason waiting cannot fix.
    ///
    /// An insufficient pool is not this: the scheduler turns it into a
    /// deferral. This variant is for a reservation the ledger no longer knows,
    /// or a configuration that cannot hold.
    Budget {
        /// The ledger's refusal.
        error: BudgetError,
    },
}

impl SchedulerError {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            SchedulerError::NotRunning { .. } => "not-running",
            SchedulerError::Budget { .. } => "budget",
        }
    }
}

impl fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SchedulerError::NotRunning { item } => write!(f, "{item} is not running"),
            SchedulerError::Budget { error } => write!(f, "the ledger refused: {error}"),
        }
    }
}

impl std::error::Error for SchedulerError {}
