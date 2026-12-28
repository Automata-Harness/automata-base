//! Lanes: worktrees, branches and commit policy.
//!
//! Parallel work in one repository is safe only when two agents cannot touch
//! one checkout. This crate is the part of that rule that can be encoded:
//!
//! - [`Repository`] finds the primary worktree and the one a process stands in,
//!   so "the main checkout" and "my lane" are different questions with different
//!   answers.
//! - [`Coordinator`] is the proof that a call comes from the coordinator's
//!   worktree on `automata/dev`. Creating, freezing and retiring a lane are methods on
//!   that proof, so an implementer's worktree has no path to them.
//! - [`LaneName`] is validated once because one string becomes both
//!   `automata/dev-<name>` and a worktree directory named after it.
//!
//! The layout, and what each lane may do with it, is in `lane`. The two
//! destructive operations refuse rather than prompt: [`Coordinator::retire`]
//! refuses a dirty worktree and a branch that is not an ancestor of `automata/dev`,
//! and [`Coordinator::freeze`] hardens a reviewer checkout against writes while
//! [`Coordinator::discard`] verifies it before removal.
//!
//! # What is not here
//!
//! Merging is the merge queue's work (`automata-merge`, A6.9). This crate has no
//! method an item lane could call to land itself, and the integration branch is
//! written only by the coordinator's own commands. Commit message policy stays
//! in `scripts/check-commit-msg`, which is the machine gate for one rule; a
//! second implementation here would be a second answer to the same question.
//!
//! The read-only mode on a reviewer checkout is a guardrail, not a containment
//! boundary. A process that owns the files can restore the write bit; the
//! permission broker and landlock are the boundary (`SPEC.md` section 13).

#![deny(missing_docs)]

mod error;
mod hardening;
mod lane;

pub use error::LaneError;
pub use lane::{
    BRANCH_NAMESPACE, Coordinator, Integration, ItemLane, LaneName, Merge, Repository, Retirement,
    ReviewCheckout, Worktree, coordinator_worktree, integration_branch, worktree_directory,
};
