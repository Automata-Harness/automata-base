//! Child runs, their kernels and their briefs.
//!
//! A delegate is a child agent run: its own session, its own kernel, its own
//! context and a narrow brief. The parent receives a summary and a session id,
//! never the child's variables. This crate is the runtime half of that
//! contract; the role authority it dispatches under is `replen-roles`, and the
//! process group and orphan journal it reuses are `replen-kernel`'s.
//!
//! # The pieces
//!
//! - [`Brief`] is the whole of what the parent hands over: task, scope,
//!   acceptance commands, skills and deliberately named context. It is
//!   rendered to the child's stdin and bounded below a pipe's capacity
//!   ([`BRIEF_MAX_BYTES`]). [`Brief::from_task`] derives it from the same
//!   [`Task`](crate::replen_roles::Task) the implementer loop runs, so the scope,
//!   acceptance and skill lists cannot disagree between the two.
//! - [`DelegateRuntime::admit`] is the dispatch-time admission: the parent's
//!   role admits `agent.spawn` before a process exists, and an implementer or a
//!   reviewer is refused there.
//! - [`DelegateRuntime::start`] takes the [`Admitted`](crate::replen_roles::Admitted)
//!   proof and the child's [`Subagent`](crate::replen_roles::Subagent) proof, mints the
//!   child's [`SessionId`](crate::replen_core::SessionId), writes the role record into the run and starts a
//!   process in its own group. It also records the child in the
//!   [`SubagentTable`](crate::replen_kernel::subagents::SubagentTable) the caller passes,
//!   which is the one table the rail and the home's agent list read (`A6.27`);
//!   a run that is not in it is a turn with no child drawn beside it.
//! - [`ChildRun`] is the handle: [`ChildRun::cancel`] signals the group,
//!   [`ChildRun::state`] moves the run's row, [`ChildRun::settle`] records the
//!   child's own tokens and cost, and [`ChildRun::wait`] reaps it, removes the
//!   row and returns a [`Handoff`] or a typed failure. The run's [`RunRecord`]
//!   carries the prompt version and fingerprint an event log writes.
//! - [`ChildSpec`] is the process configuration. It wraps the kernel's
//!   [`SpawnSpec`](crate::replen_kernel::process::SpawnSpec), so the sandbox launcher and
//!   the environment allowlist are the same ones a kernel uses.
//!
//! # What this crate does not claim
//!
//! It does not sandbox the child: landlock and the permission broker are the
//! boundary (`SPEC.md` section 13), and this crate passes the launcher through
//! rather than replacing it. It does not run the model loop: the child program
//! is the entry point, and `A6.6` supplies it. It does not store events: the
//! [`RunRecord`] is the value an event store writes.
//!
//! # Tests, and the proof that no process survives
//!
//! The tests start `/bin/sh` as the child, so they need no Python interpreter
//! and no provider. The cancellation test opens a FIFO, has the child hold the
//! write end through a `sleep` grandchild, cancels, and reads end-of-stream
//! from the FIFO. The read returning is the death of the group; there is no
//! poll and no sleep in the test.
//!
//! ```
//! use replen_base::replen_delegates::{Brief, BRIEF_MAX_BYTES};
//!
//! let brief = Brief::new("run the acceptance commands")
//!     .expect("a non-empty task")
//!     .with_scope(["crates/replen-delegates/"])
//!     .with_acceptance(["cargo test -p replen-delegates --locked"])
//!     .with_skills(["agent-loop"]);
//! let text = brief.render().expect("the brief fits");
//! assert!(text.contains("# Task"));
//! assert!(text.len() <= BRIEF_MAX_BYTES);
//! ```

#![deny(missing_docs)]

pub mod brief;
mod delegate;
mod error;
pub mod process;

pub use brief::{BRIEF_MAX_BYTES, Brief};
pub use delegate::{ChildRun, DelegateRuntime, Handoff, RunRecord, SPAWN, SUMMARY_MAX_BYTES};
pub use error::{BriefError, ChildError, DelegateError};
pub use process::{ChildProcess, ChildSpec, SummaryError, start};
