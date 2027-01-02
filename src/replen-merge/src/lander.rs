//! The real lane adapter: `replen-git`'s coordinator, and the lane-local git.
//!
//! [`CoordinatorLander`] is the production [`Lander`]. It is the only place in
//! this crate that spawns git, and the only landing call it makes is
//! [`Coordinator::merge`](crate::replen_git::Coordinator::merge). There is deliberately no
//! second method that writes `replen/dev`: the coordinator proof is what makes a
//! write a coordinator write, and a queue that learned `git merge` on its own
//! would be an implementer with a better disguise.
//!
//! # Two merges, one landing
//!
//! `sync` merges `replen/dev` **into the item's lane**. That is not a landing: it
//! moves a scratch branch, keeps the reviewed commit a parent, and is how the
//! lane learns what its base now says. `land` merges the lane **into `replen/dev`**
//! through the coordinator. The distinction is the whole reason a conflict has
//! an operation attached ([`ConflictOperation`]): a sync conflict is the lane's
//! to resolve, a landing conflict is the recorded merge attempt `A6.14` owns.
//!
//! # Mechanical conflicts are finished here, semantic ones are not
//!
//! When every unmerged path has a mechanical rule, [`Policy::classify`] names
//! the generators. The adapter runs them in the lane, stages the paths they own
//! and completes the sync merge with its own message. That is deterministic:
//! the content is what the generator writes, not a chosen side. Any unowned
//! path, or a generator or stage that fails, aborts the lane merge; no side is
//! taken, and the conflict (or the failed command) goes to the ladder in
//! [`crate::replen_merge::queue`].
//!
//! # Both conflicts are aborted, for the same reason
//!
//! A **sync** conflict is aborted in the lane. That merge is the lane's own
//! scratch state, and leaving it behind would make the next attempt refuse with
//! `MergeInProgress` rather than the conflict the implementer owns. The abort
//! removes the in-progress merge and nothing else: it is not `reset --hard`, it
//! does not touch history, and it takes no side. The conflict is recorded in
//! the error value first, so the evidence survives the clean-up.
//!
//! A **landing** conflict is aborted in the coordinator worktree for the same
//! reason, and `A6.14`'s recorded attempt is the board's, not the index's. The
//! board records the reviewed commit, the conflicted paths and the region
//! count, aborts its own attempt, and the resolver reproduces the conflict from
//! the two commits in a worktree of its own. Leaving `replen/dev` mid-merge would
//! block every other landing and hand the board an index it does not read, so
//! this adapter captures the paths and aborts before returning. The detection
//! survives in the error value; the worktree does not stay half-merged.
//!
//! # What a landing refuses
//!
//! The lane must be registered on its expected branch, clean, and carrying no
//! non-merge commit that is not also on `replen/dev` since the reviewed commit. That
//! last check is what keeps a post-review fix from riding in on a gate that
//! never saw it; the reviewed commit stays the tree that was attested. A sync
//! merge is allowed because its commits are already on `replen/dev`; a new commit
//! after review is not.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

use crate::replen_git::{
    Coordinator, ItemLane, LaneError, LaneName, Repository, integration_branch,
};

use crate::replen_merge::candidate::Candidate;
use crate::replen_merge::conflict::{Bring, ConflictOperation, ConflictPlan, Policy};
use crate::replen_merge::error::MergeError;
use crate::replen_merge::gate::{ProcessRunner, Runner};
use crate::replen_merge::queue::{Lander, Landing, Prepared};

/// The number of commits a refusal names before it stops.
const COMMITS_SHOWN: usize = 8;

/// The number of dirty entries a refusal names before it stops.
const ENTRIES_SHOWN: usize = 5;

/// A [`Lander`] backed by the coordinator proof and real git.
///
/// Constructed from the coordinator worktree, never from an item lane:
/// [`CoordinatorLander::discover`] takes the proof once up front so a caller
/// that starts in the wrong directory fails before a gate has run.
#[derive(Clone, Debug)]
pub struct CoordinatorLander {
    repository: Repository,
}

impl CoordinatorLander {
    /// Discover the repository from the coordinator worktree.
    ///
    /// # Errors
    ///
    /// [`MergeError::Lane`] with [`LaneError::NotCoordinator`] when `at` is not
    /// the coordinator worktree, or [`LaneError::CoordinatorBranch`] when it is
    /// not on `replen/dev`.
    pub fn discover(at: impl AsRef<Path>) -> Result<Self, MergeError> {
        let repository = Repository::discover(at)?;
        repository.coordinator()?;
        Ok(Self { repository })
    }

    /// The repository this lander was discovered from.
    #[must_use]
    pub const fn repository(&self) -> &Repository {
        &self.repository
    }

    /// The proof, re-minted for one operation.
    fn coordinator(&self) -> Result<Coordinator<'_>, MergeError> {
        Ok(self.repository.coordinator()?)
    }

    /// The item's registered lane, or the refusal naming what is there instead.
    fn lane(&self, candidate: &Candidate) -> Result<ItemLane, MergeError> {
        let lane = self.repository.item_lane(candidate.item());
        let worktrees = self.repository.worktrees()?;
        let Some(entry) = worktrees
            .iter()
            .find(|entry| same_path(&entry.path, lane.path()))
        else {
            return Err(MergeError::MissingLane {
                path: lane.path().to_path_buf(),
            });
        };
        match entry.branch.as_deref() {
            Some(branch) if branch == lane.branch() => Ok(lane),
            other => Err(MergeError::WrongLane {
                path: lane.path().to_path_buf(),
                expected: lane.branch().to_owned(),
                found: other.unwrap_or("detached").to_owned(),
            }),
        }
    }

    /// Refuse a lane whose tree is not the tree the reviewer attested.
    fn ensure_reviewed(candidate: &Candidate, lane: &ItemLane) -> Result<(), MergeError> {
        let branch = lane.branch();
        let reviewed = candidate.reviewed();
        let ancestry = git(
            lane.path(),
            &["merge-base", "--is-ancestor", reviewed, branch],
        )?;
        match ancestry.status.code() {
            Some(0) => {}
            Some(1) => {
                return Err(MergeError::UnreviewedCommit {
                    branch: branch.to_owned(),
                    reviewed: reviewed.to_owned(),
                });
            }
            _ => return Err(git_error(&["merge-base", "--is-ancestor"], &ancestry)),
        }
        // A sync merge brings `replen/dev`'s commits into the lane. Those are not
        // work after the review: they are the base the review already assumed,
        // and they are reachable from `replen/dev`. What is not on `replen/dev` and not
        // on the reviewed commit is work nobody reviewed.
        let branch_range = format!("{reviewed}..{branch}");
        let integration_range = format!("{reviewed}..{}", integration_branch());
        let after_review = commit_set(lane.path(), &branch_range)?;
        let already_landed = commit_set(lane.path(), &integration_range)?;
        let extra: Vec<String> = after_review
            .difference(&already_landed)
            .take(COMMITS_SHOWN)
            .cloned()
            .collect();
        if !extra.is_empty() {
            return Err(MergeError::WorkAfterReview {
                branch: branch.to_owned(),
                reviewed: reviewed.to_owned(),
                commits: extra,
            });
        }
        Ok(())
    }

    /// Finish a lane sync after its mechanical generators ran.
    fn regenerate(
        &self,
        lane: &ItemLane,
        paths: &[String],
        commands: &[crate::replen_merge::gate::Gate],
    ) -> Result<Prepared, MergeError> {
        let mut runner = ProcessRunner;
        let mut labels = Vec::new();
        for command in commands {
            let completed = runner.run(lane.path(), command)?;
            if !completed.result().is_green() {
                abort(lane.path())?;
                return Err(MergeError::RegenerationFailed {
                    gate: command.label().to_owned(),
                    exit: completed.code(),
                    detail: completed.stderr().trim().to_owned(),
                });
            }
            labels.push(command.label().to_owned());
        }
        let mut add: Vec<&str> = vec!["add", "--"];
        add.extend(paths.iter().map(String::as_str));
        if let Err(error) = git_ok(lane.path(), &add) {
            // A stage that fails leaves the index mid-merge exactly as a failed
            // generator does. Abort before reporting, or the next attempt finds
            // MERGE_HEAD and reports the wrong defect.
            abort(lane.path())?;
            return Err(error);
        }
        let remaining = unmerged(lane.path())?;
        if !remaining.is_empty() {
            abort(lane.path())?;
            return Err(MergeError::Conflict {
                operation: ConflictOperation::Sync,
                paths: remaining,
            });
        }
        let commit = git(lane.path(), &["commit", "--no-edit"])?;
        if !commit.status.success() {
            abort(lane.path())?;
            return Err(git_error(&["commit", "--no-edit"], &commit));
        }
        let head = self.repository.head_of(lane.path())?;
        Ok(Prepared::new(head, lane.path().to_path_buf(), labels))
    }
}

impl Lander for CoordinatorLander {
    fn sync(&mut self, candidate: &Candidate, policy: &Policy) -> Result<Prepared, MergeError> {
        if policy.bring() != Bring::Merge {
            return Err(MergeError::RebaseRefused {
                branch: candidate.branch(),
            });
        }
        let lane = self.lane(candidate)?;
        let dirty = status(lane.path())?;
        if !dirty.is_empty() {
            return Err(MergeError::DirtyLane {
                path: lane.path().to_path_buf(),
                entries: dirty,
            });
        }
        if merge_in_progress(lane.path())? {
            return Err(MergeError::MergeInProgress {
                path: lane.path().to_path_buf(),
            });
        }
        let message = sync_message(candidate.item());
        let output = git(
            lane.path(),
            &["merge", "--no-ff", "-m", &message, integration_branch()],
        )?;
        if output.status.success() {
            let head = self.repository.head_of(lane.path())?;
            return Ok(Prepared::new(head, lane.path().to_path_buf(), Vec::new()));
        }
        let paths = unmerged(lane.path())?;
        if paths.is_empty() {
            return Err(git_error(&["merge", integration_branch()], &output));
        }
        match policy.classify(&paths) {
            ConflictPlan::Mechanical { paths, commands } => {
                self.regenerate(&lane, &paths, &commands)
            }
            ConflictPlan::Semantic { paths } => {
                abort(lane.path())?;
                Err(MergeError::Conflict {
                    operation: ConflictOperation::Sync,
                    paths,
                })
            }
            ConflictPlan::Empty => {
                abort(lane.path())?;
                Err(MergeError::EmptyConflict {
                    operation: ConflictOperation::Sync,
                })
            }
        }
    }

    fn land(&mut self, candidate: &Candidate, message: &str) -> Result<Landing, MergeError> {
        let lane = self.lane(candidate)?;
        let dirty = status(lane.path())?;
        if !dirty.is_empty() {
            return Err(MergeError::DirtyLane {
                path: lane.path().to_path_buf(),
                entries: dirty,
            });
        }
        Self::ensure_reviewed(candidate, &lane)?;
        let branch = lane.branch().to_owned();
        let outcome = self.coordinator()?.merge(&branch, message);
        match outcome {
            Ok(merge) => {
                let integration = self.repository.integration()?;
                Ok(Landing::new(merge.commit, integration.path().to_path_buf()))
            }
            Err(LaneError::MergeConflict { .. }) => {
                // The record is reproduced from the two commits, not from the
                // index: the board writes `merge_attempt` and the resolver
                // merges `replen/dev` again in its own worktree. Capture every
                // unmerged path first, then abort, so the coordinator worktree
                // is clean for the next landing and the hand-off carries the
                // same paths the board will record.
                let integration = self.repository.integration()?;
                let paths = match unmerged(integration.path()) {
                    Ok(paths) => paths,
                    Err(error) => {
                        // A conflict we cannot read is still not a state to
                        // leave behind: abort, then report the read failure.
                        abort(integration.path())?;
                        return Err(error);
                    }
                };
                if paths.is_empty() {
                    if merge_in_progress(integration.path())? {
                        abort(integration.path())?;
                    }
                    return Err(MergeError::EmptyConflict {
                        operation: ConflictOperation::Land,
                    });
                }
                abort(integration.path())?;
                Err(MergeError::Conflict {
                    operation: ConflictOperation::Land,
                    paths,
                })
            }
            Err(error) => Err(MergeError::Lane(error)),
        }
    }

    fn retire(&mut self, candidate: &Candidate) -> Result<(), MergeError> {
        self.coordinator()?.retire(candidate.item())?;
        Ok(())
    }
}

/// The longest subject `scripts/check-commit-msg` accepts, in characters.
const SUBJECT_LIMIT: usize = 72;

/// The message a lane sync commits.
///
/// `chore(lane): bring replen/dev into <item>` is 31 characters before the item,
/// and `LaneName::MAX_LEN` is 48, so a legal long item name would make a
/// 79-character subject the checker refuses. The item is capped below the
/// limit the same way [`Candidate::merge_message`] caps a title, and the full
/// item stays in the body where a reader can find it.
fn sync_message(item: &LaneName) -> String {
    let prefix = format!("chore(lane): bring {} into ", integration_branch());
    let room = SUBJECT_LIMIT
        .saturating_sub(1)
        .saturating_sub(prefix.chars().count());
    let short: String = item.as_str().chars().take(room).collect();
    if short.is_empty() {
        return format!(
            "chore(lane): bring {}\n\nItem: {item}\nFrom: {}\n",
            integration_branch(),
            integration_branch()
        );
    }
    format!(
        "{prefix}{short}\n\nItem: {item}\nFrom: {}\n",
        integration_branch()
    )
}

/// The commits a `rev-list` range names, as a set.
fn commit_set(at: &Path, range: &str) -> Result<BTreeSet<String>, MergeError> {
    let output = git(at, &["rev-list", "--no-merges", range])?;
    if !output.status.success() {
        return Err(git_error(&["rev-list", "--no-merges", range], &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Run git at `at` with the environment that keeps its output stable.
fn git(at: &Path, args: &[&str]) -> Result<Output, MergeError> {
    Command::new("git")
        .arg("-C")
        .arg(at)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .map_err(|source| MergeError::Process {
            program: String::from("git"),
            source,
        })
}

/// Run git at `at`, refusing a non-zero exit and returning trimmed stdout.
fn git_ok(at: &Path, args: &[&str]) -> Result<String, MergeError> {
    let output = git(at, args)?;
    if !output.status.success() {
        return Err(git_error(args, &output));
    }
    Ok(trimmed(&output.stdout))
}

/// Turn a failed git invocation into the typed refusal.
fn git_error(args: &[&str], output: &Output) -> MergeError {
    MergeError::Command {
        command: args.join(" "),
        code: output.status.code(),
        stderr: trimmed(&output.stderr),
    }
}

/// Trim the line terminator git writes and nothing else.
fn trimmed(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches(['\n', '\r'])
        .to_owned()
}

/// The entries `git status` reports for a lane, bounded for a message.
fn status(at: &Path) -> Result<Vec<String>, MergeError> {
    let output = git(at, &["status", "--porcelain=v1", "-z"])?;
    if !output.status.success() {
        return Err(git_error(&["status", "--porcelain=v1", "-z"], &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .take(ENTRIES_SHOWN)
        .map(|entry| entry.replace('\n', "\\n"))
        .collect())
}

/// The paths git still reports as unmerged.
fn unmerged(at: &Path) -> Result<Vec<String>, MergeError> {
    let output = git(at, &["diff", "--name-only", "--diff-filter=U"])?;
    if !output.status.success() {
        return Err(git_error(
            &["diff", "--name-only", "--diff-filter=U"],
            &output,
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Whether a merge is in progress in `at`.
fn merge_in_progress(at: &Path) -> Result<bool, MergeError> {
    let output = git(at, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"])?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(git_error(
            &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
            &output,
        )),
    }
}

/// Abort an in-progress merge without taking a side.
fn abort(at: &Path) -> Result<(), MergeError> {
    let output = git(at, &["merge", "--abort"])?;
    if !output.status.success() {
        return Err(git_error(&["merge", "--abort"], &output));
    }
    Ok(())
}

/// Whether two paths name the same location, following links when both exist.
fn same_path(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_git::LaneName;

    use super::sync_message;

    fn lane(name: &str) -> LaneName {
        match LaneName::new(name) {
            Ok(lane) => lane,
            Err(error) => panic!("{name} must be a lane name: {error}"),
        }
    }

    #[test]
    fn the_sync_subject_stays_inside_the_commit_checker() {
        let long = lane(&"a".repeat(LaneName::MAX_LEN));
        let message = sync_message(&long);
        let subject = message.lines().next().unwrap_or_default();
        assert!(
            subject.len() < 72,
            "the sync subject is {} characters: {subject}",
            subject.len()
        );
        assert!(subject.starts_with("chore(lane): bring replen/dev into "));
        assert!(
            message.contains(&format!("\nItem: {long}\n")),
            "the full item is not in the body: {message}"
        );
        assert!(message.contains("\nFrom: replen/dev\n"));
    }

    #[test]
    fn a_short_item_is_named_in_full_in_the_sync_subject() {
        let message = sync_message(&lane("A6.9"));
        let subject = message.lines().next().unwrap_or_default();
        assert_eq!(subject, "chore(lane): bring replen/dev into A6.9");
    }
}
