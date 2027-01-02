//! Why a queue operation was refused.
//!
//! The queue has two error surfaces and keeps them apart on purpose:
//!
//! - [`QueueError`] is a defect in the request. A duplicate candidate, a
//!   dependency cycle, a shared gate that was never declared and a policy that
//!   rewrites history are all refused before the first gate runs.
//! - [`MergeError`] is a failure while carrying one out: a lane that moved, a
//!   merge that conflicted, a process that could not start. The queue records
//!   these in [`Run`](crate::replen_merge::Run) rather than losing them, because a refused
//!   candidate is still evidence about the queue.
//!
//! [`CandidateError`] is the third, smaller door: a candidate is refused when
//! it names an empty title, a commit that is not a full id, or itself as a
//! dependency. Each one would otherwise become a malformed merge subject or a
//! one-node cycle three steps later.
//!
//! Every message names the thing that failed and the action that resolves it.
//! The caller is a coordinator and a board script, not only a programmer.

use std::io;
use std::path::PathBuf;

use crate::replen_git::{LaneError, LaneName};

use crate::replen_merge::conflict::ConflictOperation;

/// A merge-queue request that cannot be carried out at all.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum QueueError {
    /// No full gate was declared, so nothing could prove the integrated tree.
    NoSharedGate,
    /// Two candidates name the same item.
    Duplicate {
        /// The item named twice.
        item: LaneName,
    },
    /// The dependencies of the queued candidates form a cycle.
    Cycle {
        /// The items that could never become ready.
        items: Vec<LaneName>,
    },
    /// A policy would rebase a lane, rewriting the reviewed commit.
    RewritesHistory,
}

impl std::fmt::Display for QueueError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSharedGate => formatter.write_str(
                "the queue has no full gate; a merge is not done until the integrated tree \
                 is green, so every queue needs at least one shared gate",
            ),
            Self::Duplicate { item } => write!(
                formatter,
                "`{item}` is queued twice; one item has one lane and one reviewed commit",
            ),
            Self::Cycle { items } => write!(
                formatter,
                "a dependency cycle leaves these items unable to become ready: {}; break the \
                 cycle in the plan before queueing the items",
                items
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::RewritesHistory => formatter.write_str(
                "the queue policy rebases a lane, which rewrites the reviewed commit; only \
                 merging the integration branch into a lane keeps history append-only",
            ),
        }
    }
}

impl std::error::Error for QueueError {}

/// Why a candidate cannot enter the queue.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CandidateError {
    /// The title would produce a merge subject with nothing after the item id.
    EmptyTitle {
        /// The item the candidate names.
        item: LaneName,
    },
    /// The title carries a control character, so it is not one subject line.
    MultilineTitle {
        /// The item the candidate names.
        item: LaneName,
    },
    /// The reviewed commit is not a full commit id.
    InvalidCommit {
        /// The text that was offered.
        commit: String,
    },
    /// The candidate depends on itself.
    SelfDependency {
        /// The item.
        item: LaneName,
    },
}

impl std::fmt::Display for CandidateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyTitle { item } => write!(
                formatter,
                "`{item}` has an empty title; the merge subject names what landed",
            ),
            Self::MultilineTitle { item } => write!(
                formatter,
                "`{item}` has a title with a control character; a merge subject is one line",
            ),
            Self::InvalidCommit { commit } => write!(
                formatter,
                "`{commit}` is not a full commit id; a merge candidate names the commit a \
                 reviewer passed, not a branch or an abbreviation",
            ),
            Self::SelfDependency { item } => write!(
                formatter,
                "`{item}` depends on itself; an item cannot land before it lands",
            ),
        }
    }
}

impl std::error::Error for CandidateError {}

/// A merge-queue operation that failed while running.
#[derive(Debug)]
pub enum MergeError {
    /// A lane operation refused by `replen-git`.
    Lane(LaneError),
    /// A merge stopped with unmerged paths and the queue will not take a side.
    Conflict {
        /// Whether the conflict was in a lane sync or in the landing merge.
        operation: ConflictOperation,
        /// Every path git left unmerged, in git's order.
        paths: Vec<String>,
    },
    /// A merge stopped with no unmerged paths: a state the queue cannot read.
    EmptyConflict {
        /// Whether the conflict was in a lane sync or in the landing merge.
        operation: ConflictOperation,
    },
    /// The reviewed commit is not an ancestor of the lane.
    UnreviewedCommit {
        /// The lane branch.
        branch: String,
        /// The commit a reviewer passed.
        reviewed: String,
    },
    /// A lane was asked to sync under a policy that rewrites history.
    RebaseRefused {
        /// The branch that would have been rewritten.
        branch: String,
    },
    /// The lane carries commits the reviewer never saw.
    WorkAfterReview {
        /// The lane branch.
        branch: String,
        /// The reviewed commit.
        reviewed: String,
        /// The commits after the review, newest first.
        commits: Vec<String>,
    },
    /// The lane has uncommitted work, so a merge would not see it.
    DirtyLane {
        /// The lane worktree.
        path: PathBuf,
        /// The entries `git status` reported, bounded.
        entries: Vec<String>,
    },
    /// The lane is already in the middle of another merge.
    MergeInProgress {
        /// The lane worktree.
        path: PathBuf,
    },
    /// The lane's worktree is not registered.
    MissingLane {
        /// The path it should occupy.
        path: PathBuf,
    },
    /// The worktree at the lane's path holds another branch.
    WrongLane {
        /// The path.
        path: PathBuf,
        /// The branch the queue needed.
        expected: String,
        /// The branch it found, or `detached`.
        found: String,
    },
    /// A process could not start.
    Process {
        /// The program that was attempted.
        program: String,
        /// What the operating system said.
        source: io::Error,
    },
    /// A git command ran and failed.
    Command {
        /// The command, without the working directory.
        command: String,
        /// Its exit code, when it had one.
        code: Option<i32>,
        /// The diagnostic it wrote to stderr.
        stderr: String,
    },
    /// A regeneration gate exited non-zero.
    RegenerationFailed {
        /// The rule's gate label.
        gate: String,
        /// Its exit code, when it had one.
        exit: Option<i32>,
        /// What it wrote to stderr.
        detail: String,
    },
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lane(error) => write!(formatter, "{error}"),
            Self::Conflict { operation, paths } => write!(
                formatter,
                "the {} merge left {} unmerged path(s): {}; the queue takes no side, so the \
                 conflict goes to a resolver",
                operation.as_str(),
                paths.len(),
                paths.join(", ")
            ),
            Self::EmptyConflict { operation } => write!(
                formatter,
                "the {} merge failed with no unmerged path; that state cannot be read, so \
                 the queue stops instead of guessing",
                operation.as_str()
            ),
            Self::UnreviewedCommit { branch, reviewed } => write!(
                formatter,
                "`{reviewed}` is not an ancestor of `{branch}`; the tree that would land is \
                 not the tree the reviewer passed",
            ),
            Self::RebaseRefused { branch } => write!(
                formatter,
                "`{branch}` was asked to rebase onto the integration branch; a rebase \
                 rewrites the reviewed commit and nothing here force-pushes",
            ),
            Self::WorkAfterReview {
                branch,
                reviewed,
                commits,
            } => write!(
                formatter,
                "`{branch}` carries {} commit(s) after the reviewed commit `{reviewed}`: {}; \
                 send the lane back to review before landing it",
                commits.len(),
                commits.join(", ")
            ),
            Self::DirtyLane { path, entries } => write!(
                formatter,
                "{} has uncommitted work ({}); a merge sees only commits, so commit or \
                 discard it before the queue lands the lane",
                path.display(),
                entries.join(", ")
            ),
            Self::MergeInProgress { path } => write!(
                formatter,
                "{} is already in the middle of a merge; finish or abort it before the queue \
                 syncs the lane",
                path.display()
            ),
            Self::MissingLane { path } => write!(
                formatter,
                "no worktree is registered at {}; the lane was retired or never created",
                path.display()
            ),
            Self::WrongLane {
                path,
                expected,
                found,
            } => write!(
                formatter,
                "{} holds `{found}`, not `{expected}`; the queue will not land a branch it \
                 cannot identify",
                path.display()
            ),
            Self::Process { program, source } => write!(
                formatter,
                "cannot run `{program}`: {source}; install it or correct the gate and retry",
            ),
            Self::Command {
                command,
                code,
                stderr,
            } => {
                let code = code.map_or_else(|| String::from("signal"), |code| code.to_string());
                write!(
                    formatter,
                    "`git {command}` exited {code}: {stderr}; run it by hand in the worktree \
                     to see the full state"
                )
            }
            Self::RegenerationFailed { gate, exit, detail } => {
                let exit = exit.map_or_else(|| String::from("signal"), |exit| exit.to_string());
                write!(
                    formatter,
                    "the mechanical regeneration `{gate}` exited {exit}: {detail}; a failed \
                     regeneration is not a resolved conflict"
                )
            }
        }
    }
}

impl std::error::Error for MergeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Lane(error) => Some(error),
            Self::Process { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<LaneError> for MergeError {
    fn from(error: LaneError) -> Self {
        Self::Lane(error)
    }
}
