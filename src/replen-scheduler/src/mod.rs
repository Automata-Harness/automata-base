//! Readiness, conflicts, slots and reservations.
//!
//! The scheduler decides what may run now, in parallel, without overspending
//! or colliding. It is the piece `SPEC.md` section 4 puts on rung 2 of the
//! determinism boundary: an algorithm, never a model. Nothing here calls a
//! provider, reads a clock, opens a database or spawns a process.
//!
//! # The decision, in one paragraph
//!
//! The board's [`Plan::readiness`](crate::replen_plan::Plan::readiness) supplies the ready
//! set: dependencies closed as `done`, no declared block, no cancelled or
//! superseded dependency. A [`Job`] is built from one ready item. Jobs are
//! queued, ordered by priority, age, effort class and size, and admitted up to
//! `min(max_subagents, cores)` lanes. Before admission a job is checked against
//! every running and already-selected job on three rules - declared scope,
//! exclusive keys, and the graph impact set - and against the plan ceiling, the
//! global budget pool and the model's rate bucket. An admitted job takes a
//! reservation from [`crate::replen_budget::Ledger`] before it is reported, and settling
//! or abandoning it returns the remainder.
//!
//! # The graph is an input, not a second database
//!
//! [`ImpactIndex`] is built from one bounded [`crate::replen_graph::Subgraph`]. The
//! scheduler never opens the graph database under the marker; `replen-graph` owns the query, the
//! bound and the truncation envelope. A truncated graph makes every impact set
//! incomplete, and an incomplete set conflicts with every other set, because a
//! missing node is not evidence that nothing depends on the scope.
//!
//! # What this crate does not do
//!
//! | Question | Owner |
//! |---|---|
//! | is the item ready, and what are its fields | `replen-plan` |
//! | what does a reservation cost, and does it fit | `replen-budget` |
//! | what does a change reach | `replen-graph` |
//! | which worktree and branch | `replen-git` |
//! | how a child run starts and stops | `replen-delegates` |
//! | when and how a branch lands | `replen-merge` |
//!
//! # Example
//!
//! ```
//! use replen_base::replen_scheduler::{Limits, Priority, Scheduler};
//!
//! let scheduler = Scheduler::with_default_budget(Limits::default())?;
//! assert_eq!(scheduler.limits().lanes(), 4);
//! assert_eq!(Priority::NORMAL.promote().value(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod conflict;
pub mod error;
pub mod glob;
pub mod impact;
pub mod job;
pub mod limits;
pub mod plan;
pub mod rate;
pub mod scheduler;

pub use conflict::Conflict;
pub use error::{Refusal, SchedulerError, SetupError};
pub use impact::{Completeness, ImpactIndex, ImpactOverlap, ImpactSet};
pub use job::{Assignment, Job, ModelKey, Priority};
pub use limits::Limits;
pub use plan::{Deferral, DeferralReason, Dispatch, DispatchReason, Schedule, Submission};
pub use rate::{RateTable, TokenBucket};
pub use scheduler::Scheduler;
