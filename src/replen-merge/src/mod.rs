//! The merge queue and its conflict handling.
//!
//! Land work in dependency order, on a green tree, one change at a time.
//! `SPEC.md` section 10 gives the coordinator that sentence; this crate is the
//! part of it a function can decide.
//!
//! # The shape of a run
//!
//! A [`Queue`] holds [`Candidate`]s. Each candidate is a reviewed commit, the
//! item whose lane carries it, the items that must land before it, and the
//! focused gates that prove it. [`Queue::drain`] reads the ready set from the
//! dependencies, syncs every ready lane, lands exactly one change through
//! [`Lander::land`], runs the shared gate on the integrated tree, and only then
//! retires the lane and records the [`Completion`]. A red shared gate produces
//! a [`Reopened`] record, leaves the worktree in place and blocks the queue.
//!
//! # One landing path
//!
//! The production [`Lander`] is [`CoordinatorLander`]. Its landing call is
//! [`Coordinator::merge`](crate::replen_git::Coordinator::merge), the only method that
//! moves `replen/dev`, and the queue has no other way to write the integration
//! branch. `sync` merges `replen/dev` into a lane, which is lane-local and keeps
//! the reviewed commit a parent; that is not a second landing. Nothing here
//! pushes, force-pushes, rebases, resets or checks out over a path. A rebase
//! policy is refused at [`Queue::of`] with [`QueueError::RewritesHistory`],
//! because a rewritten reviewed commit can no longer be the tree that was
//! attested.
//!
//! # Determinism, and what is a port
//!
//! Ordering is `SPEC.md` section 4 rung 2: a function computes it, so it is not
//! asked of a model. The order is dependency order, not completion order, and
//! it is recomputed from the dependencies every round; [`order`] is a total
//! function over the queue and the set of items already done.
//!
//! Gates are [`Gate`] values, not shell strings and not a site of their own:
//! the coordinator hands in the item's acceptance commands and the shared
//! `offline` gate. [`ProcessRunner`] runs one, and [`GateResult`] carries the
//! exit contract -- `0` green, `1` red, `2` could not run, a signal could not
//! run. A skip is not a pass.
//!
//! Conflicts are [`Policy`]: mechanical paths have a regeneration rule, and
//! every other path is semantic. A semantic conflict is never resolved here;
//! [`escalate`] hands it to the implementer first and to a scoped conflict item
//! on the second attempt, and [`admit`] sends a destructive resolution to a
//! human. A sync conflict is aborted in the lane; a landing conflict is aborted
//! in the coordinator worktree and blocked with the reviewed commit and the
//! paths, because the recorded merge attempt, the resolving agent and the board
//! state are the board's (`A6.14`).
//!
//! # What is not here
//!
//! The board. A [`Completion`], a [`Reopened`] and a [`CleanupFailure`] are
//! records the coordinator applies; this crate does not write the board under the marker,
//! mint
//! an item state or dispatch an agent. The gate runner is a process spawn and a
//! trait, not a sandbox: containment is landlock's and the permission broker's,
//! as `SPEC.md` section 13 says.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_merge::{
//!     Candidate, ConflictPolicy, Gate, LaneName, Queue, QueueError,
//! };
//!
//! # fn lane() -> Result<LaneName, Box<dyn std::error::Error>> { Ok(LaneName::new("A6.9")?) }
//! # fn reviewed() -> String { String::from("0123456789abcdef0123456789abcdef01234567") }
//! let candidate = Candidate::new(
//!     lane()?,
//!     "Merge queue, gates, conflict handling",
//!     reviewed(),
//! )?
//! .with_focused([Gate::new("true")]);
//! let queue = Queue::of(
//!     [candidate],
//!     [Gate::labelled("offline", "true")],
//!     ConflictPolicy::merge(),
//! )?;
//! assert_eq!(queue.shared().len(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! There is no API that rewrites history. The [`Lander`] trait has `sync`,
//! `land` and `retire`, and a caller looking for a push, rebase or reset finds
//! no method rather than a refusal:
//!
//! ```compile_fail,E0599
//! use replen_base::replen_merge::Lander;
//!
//! fn rewrite<L: Lander>(lander: &mut L) {
//!     lander.push();
//! }
//! ```
//!
//! `crate::replen_merge::ConflictPolicy` and `crate::replen_merge::LaneName` are re-exported so a
//! caller builds a queue without depending on the crate that owns lane names.

#![deny(missing_docs)]

mod candidate;
mod conflict;
mod error;
mod gate;
mod lander;
mod order;
mod queue;

pub use crate::replen_git::LaneName;
pub use candidate::{Candidate, is_full_commit};
pub use conflict::{
    Admission, Bring, ConflictOperation, ConflictPlan, Escalation, Mechanical, Pattern, Policy,
    Resolution, Side, admit, escalate,
};
pub use error::{CandidateError, MergeError, QueueError};
pub use gate::{Completed, Gate, GateRecord, GateResult, ProcessRunner, Runner};
pub use lander::CoordinatorLander;
pub use order::{Held, Order, order};
pub use queue::{
    Blocked, CleanupFailure, Completion, Event, Handoff, Lander, Landing, Prepared, Queue,
    Reopened, Run,
};
// `ConflictPolicy` is the public name of the queue's policy: the module type is
// `Policy`, but a caller reading `Queue::of` should not have to guess which
// policy it means.
pub use conflict::Policy as ConflictPolicy;
