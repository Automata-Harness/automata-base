//! Why a lane operation was refused.
//!
//! Every variant names the thing that failed and the action that resolves it,
//! because these errors are read by the coordinator and by the board's doctor,
//! not only by a programmer. The crate has no `ErrorCode`: the closed taxonomy
//! in `docs/errors.md` is for refusals a model reads, and a lane operation is
//! deterministic host work. The shape is still one variant per kind of refusal,
//! never one per call site.

use std::io;
use std::path::PathBuf;

/// A lane, worktree or repository operation that could not be completed.
#[derive(Debug)]
pub enum LaneError {
    /// The `git` program is not on `PATH`.
    GitMissing {
        /// What the operating system said.
        source: io::Error,
    },
    /// A git command ran and exited non-zero.
    Git {
        /// The command, without the working directory.
        command: String,
        /// Its exit code, when it had one.
        code: Option<i32>,
        /// The diagnostic git wrote to stderr.
        stderr: String,
    },
    /// The path is not inside a git repository.
    NotARepository {
        /// The path that was examined.
        path: PathBuf,
        /// What git said, or why the repository layout was not understood.
        detail: String,
    },
    /// A lane name is not safe as a branch component and a directory name.
    InvalidName {
        /// The name that was offered.
        name: String,
        /// The rule it broke.
        reason: &'static str,
    },
    /// The integration branch has no coordinator worktree.
    IntegrationMissing {
        /// The branch that is missing.
        branch: String,
        /// The worktree path it should occupy.
        worktree: PathBuf,
    },
    /// A one-time bootstrap was attempted from a linked worktree.
    NotMainWorktree {
        /// The worktree the call was made from.
        current: PathBuf,
        /// The repository's main worktree.
        main: PathBuf,
    },
    /// The coordinator proof was requested outside the coordinator worktree.
    NotCoordinator {
        /// The worktree the call was made from.
        current: PathBuf,
        /// The coordinator worktree.
        expected: PathBuf,
    },
    /// The coordinator worktree is not on the integration branch.
    CoordinatorBranch {
        /// The branch it is on, or `detached`.
        found: String,
    },
    /// A branch is already checked out, and git's guard is not bypassed.
    BranchCheckedOut {
        /// The branch that is checked out.
        branch: String,
        /// The worktree that holds it.
        path: PathBuf,
    },
    /// A worktree path exists but is not the registered worktree it should be.
    PathOccupied {
        /// The path that is in the way.
        path: PathBuf,
        /// Why it cannot be used.
        reason: String,
    },
    /// The worktree at a path is on a different branch than expected.
    WrongWorktree {
        /// The path that was examined.
        path: PathBuf,
        /// The branch the operation needed.
        expected: String,
        /// The branch the worktree holds, or `detached`.
        found: String,
    },
    /// The item's worktree is not registered.
    LaneMissing {
        /// The path that should hold it.
        path: PathBuf,
    },
    /// Retirement was refused because the worktree has uncommitted work.
    DirtyWorktree {
        /// The worktree.
        path: PathBuf,
        /// The entries `git status` reported, bounded.
        entries: Vec<String>,
    },
    /// Retirement was refused because the branch is not an ancestor of `replen/dev`.
    UnmergedBranch {
        /// The lane's branch.
        branch: String,
        /// The integration branch.
        base: String,
    },
    /// A reviewer checkout changed after it was frozen.
    ReviewChanged {
        /// The reviewer worktree.
        path: PathBuf,
        /// The commit it was frozen at.
        commit: String,
        /// What it points at now.
        found: String,
    },
    /// A commit argument did not resolve to a commit.
    InvalidCommit {
        /// The text that was offered.
        commit: String,
        /// What git said.
        detail: String,
    },
    /// A filesystem call failed.
    Io {
        /// What was being attempted.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
    /// A merge was asked for with no message.
    EmptyMergeMessage,
    /// A merge tried to merge the integration branch into itself.
    MergeSelf {
        /// The branch.
        branch: String,
    },
    /// A merge stopped with unmerged paths.
    MergeConflict {
        /// The branch that was merged.
        branch: String,
        /// The first few paths git left unmerged, for the message.
        paths: Vec<String>,
        /// Every unmerged path, including those past the message's cap.
        total: usize,
    },
    /// The lane's branch was not deleted after its worktree was removed.
    BranchNotDeleted {
        /// The branch.
        branch: String,
        /// What git said.
        detail: String,
    },
}

impl std::fmt::Display for LaneError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GitMissing { source } => {
                write!(formatter, "cannot run git: {source}; install git and retry")
            }
            Self::Git {
                command,
                code,
                stderr,
            } => write_git_error(formatter, command, *code, stderr),
            Self::NotARepository { path, detail } => write!(
                formatter,
                "{} is not a git worktree: {detail}; run the command from the repository",
                path.display()
            ),
            Self::InvalidName { name, reason } => write!(
                formatter,
                "`{name}` is not a lane name: {reason}; use an item id such as `A6.5`"
            ),
            Self::IntegrationMissing { branch, worktree } => {
                write_integration_missing(formatter, branch, worktree)
            }
            Self::NotMainWorktree { current, main } => {
                write_not_main_worktree(formatter, current, main)
            }
            Self::NotCoordinator { current, expected } => write!(
                formatter,
                "{} is not the coordinator worktree; only {} may create, freeze or retire a \
                 lane",
                current.display(),
                expected.display()
            ),
            Self::CoordinatorBranch { found } => write!(
                formatter,
                "the coordinator worktree is on `{found}`, not `{}`; check out `{}` \
                 there before running the coordinator command",
                crate::replen_git::lane::integration_branch(),
                crate::replen_git::lane::integration_branch()
            ),
            Self::BranchCheckedOut { branch, path } => write!(
                formatter,
                "branch `{branch}` is already checked out at {}; a branch lives in exactly \
                 one worktree, so retire or reuse that worktree",
                path.display()
            ),
            Self::PathOccupied { path, reason } => write!(
                formatter,
                "{} is in the way: {reason}; remove the directory or choose the item's \
                 existing lane",
                path.display()
            ),
            Self::WrongWorktree {
                path,
                expected,
                found,
            } => write_wrong_worktree(formatter, path, expected, found),
            Self::LaneMissing { path } => write!(
                formatter,
                "no worktree is registered at {}; the lane was already retired or never \
                 created",
                path.display()
            ),
            Self::DirtyWorktree { path, entries } => write_dirty_worktree(formatter, path, entries),
            Self::UnmergedBranch { branch, base } => write!(
                formatter,
                "`{branch}` is not an ancestor of `{base}`; merge the reviewed commit first, \
                 then retire the lane"
            ),
            Self::ReviewChanged {
                path,
                commit,
                found,
            } => write_review_changed(formatter, path, commit, found),
            Self::InvalidCommit { commit, detail } => write!(
                formatter,
                "`{commit}` does not resolve to a commit: {detail}"
            ),
            Self::Io { what, path, source } => {
                write!(formatter, "{what} at {}: {source}", path.display())
            }
            Self::EmptyMergeMessage => formatter.write_str(
                "a merge needs a commit message; write `feat(merge): land <ID> <title>`",
            ),
            Self::MergeSelf { branch } => write!(
                formatter,
                "`{branch}` is the integration branch; merge a lane into it, not itself"
            ),
            Self::MergeConflict {
                branch,
                paths,
                total,
            } => write_merge_conflict(formatter, branch, paths, *total),
            Self::BranchNotDeleted { branch, detail } => write!(
                formatter,
                "the worktree was removed but branch `{branch}` was not: {detail}; delete it \
                 with `git branch -d {branch}` after checking the merge"
            ),
        }
    }
}

/// Format the `Git` refusal: the command, its exit and git's own stderr.
fn write_git_error(
    formatter: &mut std::fmt::Formatter<'_>,
    command: &str,
    code: Option<i32>,
    stderr: &str,
) -> std::fmt::Result {
    let code = code.map_or_else(|| String::from("signal"), |code| code.to_string());
    write!(
        formatter,
        "`git {command}` exited {code}: {stderr}; run it by hand in the main \
         worktree to see the full state"
    )
}

/// Format the `IntegrationMissing` refusal: the branch and the worktree it needs.
fn write_integration_missing(
    formatter: &mut std::fmt::Formatter<'_>,
    branch: &str,
    worktree: &std::path::Path,
) -> std::fmt::Result {
    write!(
        formatter,
        "the integration branch `{branch}` has no worktree at {}; run the one-time \
         bootstrap from the main worktree",
        worktree.display()
    )
}

/// Format the `NotMainWorktree` refusal: where the bootstrap ran and where it must.
fn write_not_main_worktree(
    formatter: &mut std::fmt::Formatter<'_>,
    current: &std::path::Path,
    main: &std::path::Path,
) -> std::fmt::Result {
    write!(
        formatter,
        "the one-time integration bootstrap runs from {}, not from {}; start it in \
         the main worktree",
        main.display(),
        current.display()
    )
}

/// Format the `WrongWorktree` refusal: the path, what it holds and what it should.
fn write_wrong_worktree(
    formatter: &mut std::fmt::Formatter<'_>,
    path: &std::path::Path,
    expected: &str,
    found: &str,
) -> std::fmt::Result {
    write!(
        formatter,
        "{} holds `{found}`, not `{expected}`; find the worktree that holds the \
         expected branch with `git worktree list`",
        path.display()
    )
}

/// Format the `DirtyWorktree` refusal: the path and the entries git reported.
fn write_dirty_worktree(
    formatter: &mut std::fmt::Formatter<'_>,
    path: &std::path::Path,
    entries: &[String],
) -> std::fmt::Result {
    write!(
        formatter,
        "{} has uncommitted work ({}); commit it or discard it before retiring the \
         lane, and note that retirement does not remove it for you",
        path.display(),
        entries.join(", ")
    )
}

/// Format the `ReviewChanged` refusal: the path, the frozen commit and its replacement.
fn write_review_changed(
    formatter: &mut std::fmt::Formatter<'_>,
    path: &std::path::Path,
    commit: &str,
    found: &str,
) -> std::fmt::Result {
    write!(
        formatter,
        "the reviewer worktree at {} moved from {commit} to {found}; a frozen \
         checkout is read-only, so treat this as a defect in the host",
        path.display()
    )
}

/// Format the `MergeConflict` refusal: the branch, the paths shown and the total.
fn write_merge_conflict(
    formatter: &mut std::fmt::Formatter<'_>,
    branch: &str,
    paths: &[String],
    total: usize,
) -> std::fmt::Result {
    let shown = if total > paths.len() {
        format!(" (first {} shown)", paths.len())
    } else {
        String::new()
    };
    write!(
        formatter,
        "merging `{branch}` left {total} unmerged path(s){shown}: {}; the merge \
         is still in progress in the coordinator worktree and needs its own \
         resolution and evidence",
        paths.join(", ")
    )
}

impl std::error::Error for LaneError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::GitMissing { source } | Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
