//! Lanes: the integration branch, item worktrees and frozen reviewer checkouts.
//!
//! # The layout
//!
//! | Lane | Worktree | Branch |
//! |---|---|---|
//! | integration | `worktrees/coord`, under the marker | `replen/dev` |
//! | item | `worktrees/<item>`, under the marker | `replen/dev-<item>` |
//! | review | `worktrees/<item>-review`, under the marker | detached at the frozen commit |
//!
//! The paths and branch names are computed here and nowhere else, so the board
//! script, the coordinator and the runtime cannot disagree about where a lane
//! lives.
//!
//! # What makes a write a coordinator write
//!
//! [`Repository::coordinator`] mints a [`Coordinator`] only when the handle was
//! discovered from the coordinator worktree under the marker *and* that
//! worktree is on `replen/dev`.
//! Every mutation that touches a lane - creating an item worktree, freezing a
//! reviewer checkout, retiring a lane - is a method on that proof, not on
//! [`Repository`]. An implementer's worktree therefore cannot reach those
//! operations, and a caller who is in the wrong directory gets a refusal naming
//! the path it should have run from. Merging is `replen-merge`'s work (A6.9); this
//! crate deliberately has no merge method for an item lane to call.
//!
//! The one operation that runs before the coordinator worktree exists is
//! [`Repository::bootstrap`]: it creates `replen/dev` and the coordinator worktree
//! from the main checkout, and it refuses to run anywhere else.
//!
//! # Idempotence, and the two refusals retirement keeps
//!
//! Creating a lane twice returns the same worktree: the second call finds the
//! registered worktree at the expected path on the expected branch and stops.
//! A branch is never created twice and git's own "already checked out" guard is
//! never bypassed - there is no variant of these calls that bypasses it.
//!
//! Retirement is the one destructive operation, so it has two refusals rather
//! than a prompt: a worktree with uncommitted work is [`LaneError::DirtyWorktree`],
//! and a branch that is not an ancestor of `replen/dev` is
//! [`LaneError::UnmergedBranch`]. The removal itself is git's ordinary
//! `worktree remove`, which refuses a dirty tree on its own as a second gate.
//!
//! # A detached reviewer checkout is read-only
//!
//! [`Coordinator::freeze`] creates the worktree detached at the commit and then
//! removes write permission from the checkout and from its administrative
//! directory; [`ReviewCheckout::verify`] asserts the checkout still points at
//! the frozen commit and has no changes. [`Coordinator::discard`] restores the
//! permission and removes the worktree, which is why the checkout type has no
//! removal method of its own: a reviewer cannot destroy the evidence it read.
//! The permission is a guardrail, not a boundary; `crate::replen_git::hardening` says where
//! the boundary actually is.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_git::error::LaneError;
use crate::replen_git::hardening;

/// The namespace every branch the harness writes lives under.
///
/// The workspace is `replen`, so its branches are `replen/*`. This is the one place
/// the name is spelled: the integration branch and every item lane derive from
/// it, so a future rename is this line. `scripts/coord/dispatch.py` carries the
/// same value as `BRANCH_NAMESPACE`, and the two cannot be one constant - the
/// board is Python and this crate is Rust - so each side pins its own.
pub const BRANCH_NAMESPACE: &str = "replen";

/// The branch the coordinator writes and every item lane starts from.
///
/// A function rather than a constant for the reason [`worktree_directory`] is
/// one: a `const` cannot concatenate, and a literal here would be a second
/// spelling of [`BRANCH_NAMESPACE`], which makes a rename two edits and one of
/// them forgettable. `OnceLock` keeps the one allocation for the process.
#[must_use]
pub fn integration_branch() -> &'static str {
    static BRANCH: OnceLock<String> = OnceLock::new();
    BRANCH.get_or_init(|| format!("{BRANCH_NAMESPACE}/dev"))
}

/// The directory every worktree lives under, relative to the main worktree.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the worktree directory.
#[must_use]
pub fn worktree_directory() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("worktrees")
}

/// The coordinator's worktree, relative to the main worktree.
#[must_use]
pub fn coordinator_worktree() -> PathBuf {
    worktree_directory().join("coord")
}

/// How many dirty entries a retirement refusal names before it stops.
const DIRTY_ENTRIES_SHOWN: usize = 5;

/// How many unmerged paths a merge refusal names before it says how many are
/// still pending.
pub const MERGE_PATHS_SHOWN: usize = 5;

/// One item's name, as a branch component and a directory name.
///
/// Validated once, at construction, because the same string becomes both
/// `replen/dev-<name>` and a worktree directory named after it. A name that is
/// safe for one and
/// not the other is how a path escape or a git refusal becomes a mystery three
/// commands later.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LaneName(String);

impl LaneName {
    /// The longest name accepted, in bytes.
    pub const MAX_LEN: usize = 48;

    /// Read a name, refusing anything that is not a safe lane component.
    ///
    /// # Errors
    ///
    /// [`LaneError::InvalidName`] for an empty name, one over [`Self::MAX_LEN`],
    /// a name starting with `.` or `-`, a `..` path component, a `.lock`
    /// suffix, or a character outside ASCII alphanumerics, `-`, `_` and `.`.
    pub fn new(name: &str) -> Result<Self, LaneError> {
        let invalid = |reason: &'static str| LaneError::InvalidName {
            name: name.to_owned(),
            reason,
        };
        if name.is_empty() {
            return Err(invalid("an empty name has no branch and no directory"));
        }
        if name.len() > Self::MAX_LEN {
            return Err(invalid("a lane name is at most 48 bytes"));
        }
        if name.starts_with('.') || name.starts_with('-') {
            return Err(invalid("a lane name may not start with `.` or `-`"));
        }
        if name.contains("..") {
            return Err(invalid("a lane name may not contain `..`"));
        }
        if name.ends_with('.') {
            return Err(invalid("a lane name may not end with `.`"));
        }
        if Path::new(name).extension() == Some(OsStr::new("lock")) {
            return Err(invalid("a lane name may not end with `.lock`"));
        }
        if !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(invalid(
                "a lane name uses ASCII letters, digits, `-`, `_` and `.` only",
            ));
        }
        Ok(Self(name.to_owned()))
    }

    /// The name as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The branch an item lane checks out.
    #[must_use]
    pub fn branch(&self) -> String {
        format!("{}-{}", integration_branch(), self.0)
    }

    /// The worktree an item lane occupies, under `main`.
    #[must_use]
    pub fn worktree(&self, main: &Path) -> PathBuf {
        main.join(worktree_directory()).join(&self.0)
    }

    /// The worktree a frozen reviewer checkout occupies, under `main`.
    #[must_use]
    pub fn review_worktree(&self, main: &Path) -> PathBuf {
        main.join(worktree_directory())
            .join(format!("{}-review", self.0))
    }
}

impl std::fmt::Display for LaneName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// An item's lane: its name, its worktree and its branch.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ItemLane {
    name: LaneName,
    path: PathBuf,
    branch: String,
}

impl ItemLane {
    fn at(main: &Path, name: LaneName) -> Self {
        Self {
            path: name.worktree(main),
            branch: name.branch(),
            name,
        }
    }

    /// The item's name.
    #[must_use]
    pub const fn name(&self) -> &LaneName {
        &self.name
    }

    /// The worktree the lane occupies.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The branch the worktree checks out.
    #[must_use]
    pub fn branch(&self) -> &str {
        &self.branch
    }
}

/// The integration lane: `replen/dev` in the coordinator worktree.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Integration {
    path: PathBuf,
    branch: String,
}

impl Integration {
    fn at(main: &Path) -> Self {
        Self {
            path: main.join(coordinator_worktree()),
            branch: integration_branch().to_owned(),
        }
    }

    /// The coordinator worktree.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The integration branch.
    #[must_use]
    pub fn branch(&self) -> &str {
        &self.branch
    }
}

/// What a successful merge landed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Merge {
    /// The merge commit on `replen/dev`.
    pub commit: String,
}

/// What a successful retirement removed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Retirement {
    /// The worktree that was removed.
    pub path: PathBuf,
    /// The branch that was deleted.
    pub branch: String,
}

/// One registered worktree, as `git worktree list` describes it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Worktree {
    /// The absolute path.
    pub path: PathBuf,
    /// The commit it points at.
    pub head: String,
    /// The branch it holds, or `None` for a detached checkout.
    pub branch: Option<String>,
}

impl Worktree {
    /// Whether the checkout is detached.
    #[must_use]
    pub const fn is_detached(&self) -> bool {
        self.branch.is_none()
    }
}

/// A repository, found from any of its worktrees.
#[derive(Clone, Debug)]
pub struct Repository {
    main: PathBuf,
    current: PathBuf,
}

impl Repository {
    /// Find the repository that contains `start`.
    ///
    /// The main worktree is the directory that owns the shared `.git`
    /// directory; `current` is the worktree the call was made from. They are
    /// the same for the primary checkout and different for every linked lane.
    ///
    /// # Errors
    ///
    /// [`LaneError::NotARepository`] when `start` is not in a git worktree, and
    /// [`LaneError::Git`] when git itself fails.
    pub fn discover(start: impl AsRef<Path>) -> Result<Self, LaneError> {
        let start = start.as_ref();
        let current = toplevel(start)?;
        let common = common_dir(start)?;
        let Some(main) = common.parent() else {
            return Err(LaneError::NotARepository {
                path: start.to_path_buf(),
                detail: format!("{} has no parent directory", common.display()),
            });
        };
        if common.file_name() != Some(OsStr::new(".git")) || !common.is_dir() {
            return Err(LaneError::NotARepository {
                path: start.to_path_buf(),
                detail: format!(
                    "the shared directory is {}, not a `.git` directory; a bare repository \
                     has no lanes",
                    common.display()
                ),
            });
        }
        Ok(Self {
            main: main.to_path_buf(),
            current,
        })
    }

    /// The primary worktree: the one whose `.git` is a directory.
    #[must_use]
    pub fn main(&self) -> &Path {
        &self.main
    }

    /// The worktree this handle was discovered from.
    #[must_use]
    pub fn current(&self) -> &Path {
        &self.current
    }

    /// The integration lane, if it has been bootstrapped.
    ///
    /// # Errors
    ///
    /// [`LaneError::IntegrationMissing`] when either the branch or its worktree
    /// is absent, and [`LaneError::WrongWorktree`] when the path is registered
    /// but holds another branch.
    pub fn integration(&self) -> Result<Integration, LaneError> {
        let integration = Integration::at(&self.main);
        let worktrees = self.worktrees()?;
        let Some(entry) = worktrees
            .iter()
            .find(|entry| same_path(&entry.path, &integration.path))
        else {
            return Err(LaneError::IntegrationMissing {
                branch: integration.branch.clone(),
                worktree: integration.path,
            });
        };
        match entry.branch.as_deref() {
            Some(found) if found == integration_branch() => Ok(integration),
            other => Err(LaneError::WrongWorktree {
                path: integration.path,
                expected: integration_branch().to_owned(),
                found: other.unwrap_or("detached").to_owned(),
            }),
        }
    }

    /// Create `replen/dev` and the coordinator worktree, once, from the main
    /// checkout.
    ///
    /// This is the only lane mutation that does not take a [`Coordinator`],
    /// because the proof it would take cannot exist yet. It refuses to run from
    /// a linked worktree, and it is idempotent: a second call returns the
    /// existing integration lane.
    ///
    /// `base` is the revision `replen/dev` starts from when it does not exist. It
    /// is ignored when the branch is already there.
    ///
    /// # Errors
    ///
    /// [`LaneError::NotMainWorktree`], [`LaneError::BranchCheckedOut`],
    /// [`LaneError::PathOccupied`] and [`LaneError::InvalidCommit`] when `base`
    /// does not resolve.
    pub fn bootstrap(&self, base: &str) -> Result<Integration, LaneError> {
        if !same_path(&self.current, &self.main) {
            return Err(LaneError::NotMainWorktree {
                current: self.current.clone(),
                main: self.main.clone(),
            });
        }
        let integration = Integration::at(&self.main);
        let worktrees = self.worktrees()?;
        if let Some(entry) = worktrees
            .iter()
            .find(|entry| same_path(&entry.path, &integration.path))
        {
            return match entry.branch.as_deref() {
                Some(found) if found == integration_branch() => Ok(integration),
                other => Err(LaneError::WrongWorktree {
                    path: integration.path,
                    expected: integration_branch().to_owned(),
                    found: other.unwrap_or("detached").to_owned(),
                }),
            };
        }
        if let Some(entry) = worktrees
            .iter()
            .find(|entry| entry.branch.as_deref() == Some(integration_branch()))
        {
            return Err(LaneError::BranchCheckedOut {
                branch: integration_branch().to_owned(),
                path: entry.path.clone(),
            });
        }
        if integration.path.exists() {
            return Err(LaneError::PathOccupied {
                path: integration.path,
                reason: String::from("the path exists but is not a registered worktree"),
            });
        }
        if !self.branch_exists(integration_branch())? {
            let _ = self.resolve_commit(base)?;
            Self::checked(&self.main, &args(&["branch", integration_branch(), base]))?;
        }
        create_parent(&integration.path)?;
        Self::checked(
            &self.main,
            &[
                OsString::from("worktree"),
                OsString::from("add"),
                integration.path.clone().into_os_string(),
                OsString::from(integration_branch()),
            ],
        )?;
        Ok(integration)
    }

    /// Take the coordinator proof, or explain why this worktree cannot have it.
    ///
    /// # Errors
    ///
    /// [`LaneError::NotCoordinator`] when the handle was discovered outside
    /// the coordinator worktree under the marker, and
    /// [`LaneError::CoordinatorBranch`] when that
    /// worktree is not on `replen/dev`.
    pub fn coordinator(&self) -> Result<Coordinator<'_>, LaneError> {
        let expected = self.main.join(coordinator_worktree());
        if !same_path(&self.current, &expected) {
            return Err(LaneError::NotCoordinator {
                current: self.current.clone(),
                expected,
            });
        }
        match self.current_branch(&self.current)?.as_deref() {
            Some(found) if found == integration_branch() => Ok(Coordinator { repository: self }),
            Some(found) => Err(LaneError::CoordinatorBranch {
                found: found.to_owned(),
            }),
            None => Err(LaneError::CoordinatorBranch {
                found: String::from("detached"),
            }),
        }
    }

    /// The lane an item would occupy, without checking that it exists.
    #[must_use]
    pub fn item_lane(&self, name: &LaneName) -> ItemLane {
        ItemLane::at(&self.main, name.clone())
    }

    /// Every registered worktree, in git's order.
    ///
    /// # Errors
    ///
    /// [`LaneError::Git`] when `git worktree list` fails.
    pub fn worktrees(&self) -> Result<Vec<Worktree>, LaneError> {
        let text = Self::checked(&self.main, &args(&["worktree", "list", "--porcelain"]))?;
        Ok(parse_worktrees(&text))
    }

    /// The commit a worktree points at.
    ///
    /// # Errors
    ///
    /// [`LaneError::Git`] when git refuses, for example when the path is not a
    /// worktree.
    pub fn head_of(&self, worktree: &Path) -> Result<String, LaneError> {
        Self::checked(worktree, &args(&["rev-parse", "HEAD"]))
    }

    /// The branch a worktree holds, or `None` when it is detached.
    ///
    /// # Errors
    ///
    /// [`LaneError::Git`] when the worktree cannot be read.
    pub fn current_branch(&self, worktree: &Path) -> Result<Option<String>, LaneError> {
        let output = git(
            worktree,
            &args(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
        )?;
        match output.status.code() {
            Some(0) => Ok(Some(trimmed(&output.stdout))),
            Some(1) => Ok(None),
            _ => Err(git_error(
                &["symbolic-ref", "--quiet", "--short", "HEAD"],
                &output,
            )),
        }
    }

    /// Whether a local branch exists.
    fn branch_exists(&self, branch: &str) -> Result<bool, LaneError> {
        let reference = format!("refs/heads/{branch}");
        let output = git(
            &self.main,
            &[
                OsString::from("rev-parse"),
                OsString::from("--verify"),
                OsString::from("--quiet"),
                OsString::from(reference),
            ],
        )?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(git_error(&["rev-parse", "--verify", "--quiet"], &output)),
        }
    }

    /// Resolve a user-supplied revision to a full commit id.
    fn resolve_commit(&self, commit: &str) -> Result<String, LaneError> {
        let peeled = format!("{commit}^{{commit}}");
        let output = git(
            &self.main,
            &[
                OsString::from("rev-parse"),
                OsString::from("--verify"),
                OsString::from(peeled),
            ],
        )?;
        if output.status.success() {
            return Ok(trimmed(&output.stdout));
        }
        Err(LaneError::InvalidCommit {
            commit: commit.to_owned(),
            detail: trimmed(&output.stderr),
        })
    }

    /// Whether `branch` is an ancestor of `base`.
    fn is_ancestor(&self, branch: &str, base: &str) -> Result<bool, LaneError> {
        let output = git(
            &self.main,
            &[
                OsString::from("merge-base"),
                OsString::from("--is-ancestor"),
                OsString::from(branch),
                OsString::from(base),
            ],
        )?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(git_error(
                &["merge-base", "--is-ancestor", branch, base],
                &output,
            )),
        }
    }

    /// The entries `git status` reports for a worktree, bounded for a message.
    fn dirty_entries(worktree: &Path) -> Result<Vec<String>, LaneError> {
        let output = git(worktree, &args(&["status", "--porcelain=v1", "-z"]))?;
        if !output.status.success() {
            return Err(git_error(&["status", "--porcelain=v1", "-z"], &output));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .take(DIRTY_ENTRIES_SHOWN)
            .map(|entry| entry.replace('\n', "\\n"))
            .collect())
    }

    /// The administrative directory of a linked worktree.
    fn admin_dir(worktree: &Path) -> Result<PathBuf, LaneError> {
        let path = Self::checked(worktree, &args(&["rev-parse", "--absolute-git-dir"]))?;
        Ok(PathBuf::from(path))
    }

    /// Run a git command and return its stdout, refusing a non-zero exit.
    fn checked(at: &Path, command: &[OsString]) -> Result<String, LaneError> {
        let output = git(at, command)?;
        if !output.status.success() {
            return Err(git_error(command, &output));
        }
        Ok(trimmed(&output.stdout))
    }
}

/// The coordinator's proof: a handle discovered from the coordinator worktree.
///
/// Every mutation that can create, freeze or remove a lane is a method here,
/// so an implementer's worktree has no path to one. The proof is a policy
/// token, not a security boundary: the boundary is the permission broker and
/// the filesystem, and `SPEC.md` section 13 says so.
#[derive(Debug)]
pub struct Coordinator<'a> {
    repository: &'a Repository,
}

impl<'a> Coordinator<'a> {
    /// The integration lane this coordinator holds.
    ///
    /// # Errors
    ///
    /// [`LaneError::IntegrationMissing`] when the branch or its worktree is
    /// gone.
    pub fn integration(&self) -> Result<Integration, LaneError> {
        self.repository.integration()
    }

    /// Create the item's worktree, or return the one it already holds.
    ///
    /// The branch is `replen/dev-<item>`, based on `replen/dev` when it does not exist
    /// yet. A second call with the same name is a no-op; a branch already
    /// checked out somewhere else is refused, and the path is never reused for
    /// a different branch.
    ///
    /// # Errors
    ///
    /// [`LaneError::IntegrationMissing`], [`LaneError::BranchCheckedOut`],
    /// [`LaneError::PathOccupied`] and [`LaneError::WrongWorktree`].
    pub fn start(&self, name: &LaneName) -> Result<ItemLane, LaneError> {
        let integration = self.repository.integration()?;
        let lane = self.repository.item_lane(name);
        let worktrees = self.repository.worktrees()?;
        if let Some(entry) = worktrees
            .iter()
            .find(|entry| same_path(&entry.path, lane.path()))
        {
            return match entry.branch.as_deref() {
                Some(branch) if branch == lane.branch() => Ok(lane),
                other => Err(LaneError::WrongWorktree {
                    path: lane.path().to_path_buf(),
                    expected: lane.branch().to_owned(),
                    found: other.unwrap_or("detached").to_owned(),
                }),
            };
        }
        if let Some(entry) = worktrees
            .iter()
            .find(|entry| entry.branch.as_deref() == Some(lane.branch()))
        {
            return Err(LaneError::BranchCheckedOut {
                branch: lane.branch().to_owned(),
                path: entry.path.clone(),
            });
        }
        if lane.path().exists() {
            return Err(LaneError::PathOccupied {
                path: lane.path().to_path_buf(),
                reason: String::from("the path exists but is not a registered worktree"),
            });
        }
        create_parent(lane.path())?;
        let branch = lane.branch().to_owned();
        if self.repository.branch_exists(&branch)? {
            Repository::checked(
                &self.repository.main,
                &[
                    OsString::from("worktree"),
                    OsString::from("add"),
                    lane.path().as_os_str().to_owned(),
                    OsString::from(&branch),
                ],
            )?;
        } else {
            Repository::checked(
                &self.repository.main,
                &[
                    OsString::from("worktree"),
                    OsString::from("add"),
                    OsString::from("-b"),
                    OsString::from(&branch),
                    lane.path().as_os_str().to_owned(),
                    OsString::from(&integration.branch),
                ],
            )?;
        }
        Ok(lane)
    }

    /// Freeze a reviewer checkout at `commit`.
    ///
    /// The worktree is a `<item>-review` directory under the marker's worktree
    /// directory, detached at the resolved
    /// commit, and read-only after creation. Freezing the same commit twice
    /// returns the existing checkout; any other content at that path is a
    /// refusal rather than a replacement.
    ///
    /// # Errors
    ///
    /// [`LaneError::InvalidCommit`], [`LaneError::PathOccupied`],
    /// [`LaneError::BranchCheckedOut`] and the I/O failures from making the
    /// checkout read-only.
    pub fn freeze(&self, name: &LaneName, commit: &str) -> Result<ReviewCheckout<'a>, LaneError> {
        let commit = self.repository.resolve_commit(commit)?;
        let path = name.review_worktree(&self.repository.main);
        let worktrees = self.repository.worktrees()?;
        if let Some(entry) = worktrees.iter().find(|entry| same_path(&entry.path, &path)) {
            if entry.is_detached() && entry.head == commit {
                let admin = Repository::admin_dir(&path)?;
                // A second freeze of the same commit is idempotent, but it is
                // also the moment to restore a permission somebody widened by
                // hand: the checkout is frozen means frozen.
                hardening::make_read_only(&path)?;
                hardening::make_read_only(&admin)?;
                let checkout = ReviewCheckout {
                    repository: self.repository,
                    name: name.clone(),
                    path,
                    commit,
                    admin,
                };
                checkout.verify()?;
                return Ok(checkout);
            }
            return Err(LaneError::PathOccupied {
                path,
                reason: String::from("a reviewer checkout for another commit is already there"),
            });
        }
        if path.exists() {
            return Err(LaneError::PathOccupied {
                path,
                reason: String::from("the path exists but is not a registered worktree"),
            });
        }
        create_parent(&path)?;
        Repository::checked(
            &self.repository.main,
            &[
                OsString::from("worktree"),
                OsString::from("add"),
                OsString::from("--detach"),
                path.as_os_str().to_owned(),
                OsString::from(&commit),
            ],
        )?;
        let admin = Repository::admin_dir(&path)?;
        hardening::make_read_only(&path)?;
        hardening::make_read_only(&admin)?;
        let checkout = ReviewCheckout {
            repository: self.repository,
            name: name.clone(),
            path,
            commit,
            admin,
        };
        checkout.verify()?;
        Ok(checkout)
    }

    /// Remove an item's worktree and branch, after checking that nothing is
    /// lost.
    ///
    /// A dirty worktree and an unmerged branch are refusals; neither is a
    /// prompt and neither is bypassed. The branch is deleted with git's
    /// ordinary delete, not the one that skips the ancestor check.
    ///
    /// # Errors
    ///
    /// [`LaneError::LaneMissing`], [`LaneError::WrongWorktree`],
    /// [`LaneError::DirtyWorktree`] and [`LaneError::UnmergedBranch`].
    pub fn retire(&self, name: &LaneName) -> Result<Retirement, LaneError> {
        // The branch delete checks ancestry against the worktree it runs in,
        // so it runs in the coordinator worktree, where `HEAD` is `replen/dev`.
        let integration = self.repository.integration()?;
        let lane = self.repository.item_lane(name);
        let worktrees = self.repository.worktrees()?;
        let Some(entry) = worktrees
            .iter()
            .find(|entry| same_path(&entry.path, lane.path()))
        else {
            return Err(LaneError::LaneMissing {
                path: lane.path().to_path_buf(),
            });
        };
        match entry.branch.as_deref() {
            Some(branch) if branch == lane.branch() => {}
            other => {
                return Err(LaneError::WrongWorktree {
                    path: lane.path().to_path_buf(),
                    expected: lane.branch().to_owned(),
                    found: other.unwrap_or("detached").to_owned(),
                });
            }
        }
        let dirty = Repository::dirty_entries(lane.path())?;
        if !dirty.is_empty() {
            return Err(LaneError::DirtyWorktree {
                path: lane.path().to_path_buf(),
                entries: dirty,
            });
        }
        if !self
            .repository
            .is_ancestor(lane.branch(), integration_branch())?
        {
            return Err(LaneError::UnmergedBranch {
                branch: lane.branch().to_owned(),
                base: integration_branch().to_owned(),
            });
        }
        Repository::checked(
            &self.repository.main,
            &[
                OsString::from("worktree"),
                OsString::from("remove"),
                lane.path().as_os_str().to_owned(),
            ],
        )?;
        let output = git(
            integration.path(),
            &[
                OsString::from("branch"),
                OsString::from("-d"),
                OsString::from(lane.branch()),
            ],
        )?;
        if !output.status.success() {
            return Err(LaneError::BranchNotDeleted {
                branch: lane.branch().to_owned(),
                detail: trimmed(&output.stderr),
            });
        }
        Ok(Retirement {
            path: lane.path().to_path_buf(),
            branch: lane.branch().to_owned(),
        })
    }

    /// Merge a lane into `replen/dev` from the coordinator worktree.
    ///
    /// This is the only method in the crate that moves the integration branch
    /// after its one-time bootstrap, and it is on the proof, so an implementer
    /// has no call that lands its own work. The merge is `--no-ff`, so the
    /// reviewed commit stays a parent of the merge commit and `A6.9` can attest
    /// the tree it tested.
    ///
    /// A conflict is not resolved here: git leaves the unmerged paths in the
    /// coordinator worktree, and the typed refusal names them. `A6.14` owns
    /// that state and its evidence; aborting or taking a side here would be the
    /// silent resolution that item exists to prevent.
    ///
    /// # Errors
    ///
    /// [`LaneError::EmptyMergeMessage`], [`LaneError::MergeSelf`],
    /// [`LaneError::MergeConflict`] and [`LaneError::Git`].
    pub fn merge(&self, branch: &str, message: &str) -> Result<Merge, LaneError> {
        if message.trim().is_empty() {
            return Err(LaneError::EmptyMergeMessage);
        }
        if branch == integration_branch() {
            return Err(LaneError::MergeSelf {
                branch: branch.to_owned(),
            });
        }
        let integration = self.repository.integration()?;
        // A merge would carry an unrelated local change into its commit, so
        // the coordinator's own tree is clean before the first merge begins.
        let dirty = Repository::dirty_entries(integration.path())?;
        if !dirty.is_empty() {
            return Err(LaneError::DirtyWorktree {
                path: integration.path,
                entries: dirty,
            });
        }
        let output = git(
            integration.path(),
            &[
                OsString::from("merge"),
                OsString::from("--no-ff"),
                OsString::from("-m"),
                OsString::from(message),
                OsString::from(branch),
            ],
        )?;
        if output.status.success() {
            return Ok(Merge {
                commit: self.repository.head_of(integration.path())?,
            });
        }
        let unmerged = git(
            integration.path(),
            &args(&["diff", "--name-only", "--diff-filter=U"]),
        )?;
        let all: Vec<String> = String::from_utf8_lossy(&unmerged.stdout)
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        if all.is_empty() {
            return Err(git_error(&["merge", branch], &output));
        }
        let total = all.len();
        let paths = all.into_iter().take(MERGE_PATHS_SHOWN).collect();
        Err(LaneError::MergeConflict {
            branch: branch.to_owned(),
            paths,
            total,
        })
    }

    /// Remove a frozen reviewer checkout after restoring its write permission.
    ///
    /// The checkout is verified first, so a reviewer checkout that changed is
    /// reported rather than discarded. A path that is already gone is a
    /// successful no-op, so a retried cleanup does not fail.
    ///
    /// # Errors
    ///
    /// [`LaneError::ReviewChanged`] and the I/O failures from restoring the
    /// mode or removing the worktree.
    pub fn discard(&self, review: &ReviewCheckout<'_>) -> Result<(), LaneError> {
        if !review.path.exists() {
            return Ok(());
        }
        review.verify()?;
        hardening::make_writable(&review.path)?;
        hardening::make_writable(&review.admin)?;
        Repository::checked(
            &self.repository.main,
            &[
                OsString::from("worktree"),
                OsString::from("remove"),
                review.path.as_os_str().to_owned(),
            ],
        )?;
        Ok(())
    }
}

/// A reviewer's frozen checkout.
///
/// It has read-only accessors, [`Self::verify`] and no removal method: only the
/// coordinator's [`Coordinator::discard`] can retire it. The checkout is
/// detached and its files are read-only, so the operations a reviewer role can
/// reach cannot change it.
#[derive(Debug)]
pub struct ReviewCheckout<'a> {
    repository: &'a Repository,
    name: LaneName,
    path: PathBuf,
    commit: String,
    admin: PathBuf,
}

impl ReviewCheckout<'_> {
    /// The item the checkout belongs to.
    #[must_use]
    pub const fn name(&self) -> &LaneName {
        &self.name
    }

    /// The checkout's absolute path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The commit the checkout is frozen at.
    #[must_use]
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// The checkout's administrative directory inside the shared `.git`.
    #[must_use]
    pub fn admin(&self) -> &Path {
        &self.admin
    }

    /// Assert the checkout still points at the frozen commit with no changes.
    ///
    /// # Errors
    ///
    /// [`LaneError::LaneMissing`] when the worktree is gone and
    /// [`LaneError::ReviewChanged`] when it moved or has uncommitted work.
    pub fn verify(&self) -> Result<(), LaneError> {
        let worktrees = self.repository.worktrees()?;
        let Some(entry) = worktrees
            .iter()
            .find(|entry| same_path(&entry.path, &self.path))
        else {
            return Err(LaneError::LaneMissing {
                path: self.path.clone(),
            });
        };
        if let Some(branch) = &entry.branch {
            return Err(LaneError::ReviewChanged {
                path: self.path.clone(),
                commit: self.commit.clone(),
                found: format!("branch `{branch}`"),
            });
        }
        let head = self.repository.head_of(&self.path)?;
        if head != self.commit || entry.head != self.commit {
            return Err(LaneError::ReviewChanged {
                path: self.path.clone(),
                commit: self.commit.clone(),
                found: head,
            });
        }
        let dirty = Repository::dirty_entries(&self.path)?;
        if !dirty.is_empty() {
            return Err(LaneError::ReviewChanged {
                path: self.path.clone(),
                commit: self.commit.clone(),
                found: format!("{} uncommitted entries", dirty.len()),
            });
        }
        Ok(())
    }
}

/// Parse `git worktree list --porcelain`.
fn parse_worktrees(text: &str) -> Vec<Worktree> {
    let mut worktrees = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut head: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut detached = false;
    let flush = |path: &mut Option<PathBuf>,
                 head: &mut Option<String>,
                 branch: &mut Option<String>,
                 detached: &mut bool,
                 worktrees: &mut Vec<Worktree>| {
        if let (Some(path), Some(head)) = (path.take(), head.take()) {
            worktrees.push(Worktree {
                path,
                head,
                branch: branch.take().filter(|_| !*detached),
            });
        }
        *detached = false;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(
                &mut path,
                &mut head,
                &mut branch,
                &mut detached,
                &mut worktrees,
            );
            path = Some(PathBuf::from(rest));
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            head = Some(rest.to_owned());
        } else if let Some(rest) = line.strip_prefix("branch refs/heads/") {
            branch = Some(rest.to_owned());
        } else if line == "detached" {
            detached = true;
        } else if line.is_empty() {
            flush(
                &mut path,
                &mut head,
                &mut branch,
                &mut detached,
                &mut worktrees,
            );
        }
    }
    flush(
        &mut path,
        &mut head,
        &mut branch,
        &mut detached,
        &mut worktrees,
    );
    worktrees
}

/// The main worktree root of the repository containing `start`.
fn toplevel(start: &Path) -> Result<PathBuf, LaneError> {
    let output = git(start, &args(&["rev-parse", "--show-toplevel"]))?;
    if output.status.success() {
        return Ok(PathBuf::from(trimmed(&output.stdout)));
    }
    Err(LaneError::NotARepository {
        path: start.to_path_buf(),
        detail: trimmed(&output.stderr),
    })
}

/// The shared `.git` directory of the repository containing `start`.
fn common_dir(start: &Path) -> Result<PathBuf, LaneError> {
    let output = git(
        start,
        &args(&["rev-parse", "--path-format=absolute", "--git-common-dir"]),
    )?;
    if output.status.success() {
        return Ok(PathBuf::from(trimmed(&output.stdout)));
    }
    Err(LaneError::NotARepository {
        path: start.to_path_buf(),
        detail: trimmed(&output.stderr),
    })
}

/// Run git at `at` with the environment that keeps its output stable.
fn git(at: &Path, command: &[OsString]) -> Result<Output, LaneError> {
    Command::new("git")
        .arg("-C")
        .arg(at)
        .args(command)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        // Opportunistic locks only guard a refresh of the index. A read should
        // not need to write, and a read-only reviewer checkout must be readable
        // by ordinary tools; explicit writes still write.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .map_err(|source| LaneError::GitMissing { source })
}

/// Build a fixed argument vector.
fn args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

/// Trim the line terminator git writes and nothing else.
fn trimmed(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches(['\n', '\r'])
        .to_owned()
}

/// Turn a failed git invocation into the typed refusal.
fn git_error<S: AsRef<OsStr>>(command: &[S], output: &Output) -> LaneError {
    let command = command
        .iter()
        .map(|arg| arg.as_ref().to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    LaneError::Git {
        command,
        code: output.status.code(),
        stderr: trimmed(&output.stderr),
    }
}

/// Create the parent directory of a worktree path.
fn create_parent(path: &Path) -> Result<(), LaneError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    fs::create_dir_all(parent).map_err(|source| LaneError::Io {
        what: "create the worktree directory",
        path: parent.to_path_buf(),
        source,
    })
}

/// Whether two paths name the same location, following links when both exist.
fn same_path(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}
