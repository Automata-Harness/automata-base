//! `ai.git`: read through gix, write through the `git` CLI with policy.
//!
//! # Why the two halves are different
//!
//! A read is a question about objects: what does `HEAD` point at, what changed
//! between two trees, what is in the index. `gix` answers those in this process,
//! from the object database, with no child, no pipe and no parsed text - so a
//! read cannot be confused by a pager, a locale, a colour setting or a
//! `git` wrapper on `PATH`, and its answer is a structure rather than a string
//! this module would have to trust.
//!
//! A write is a different thing. `git commit` runs the project's `commit-msg`
//! and `pre-commit` hooks, honours `user.signingkey`, takes the index lock, and
//! writes the reflog the way every other tool expects. Reimplementing that is
//! how a harness commits something the project's own checks never saw. So a
//! write shells out to `git` - through [`Workspace::run`](crate::replen_tools::fs::Workspace),
//! which means argv only, a deadline, its own process group and an allowlisted
//! environment - after the policy has been asked.
//!
//! # What a write may not do
//!
//! [`REFUSED`] is a table, not a `match`: a force-push, a hard reset, an amend, a
//! rebase, a `filter-branch`, a reflog expiry and `--no-verify` are refused by
//! name, whatever the policy says, and the refusal names the operation. The
//! table is consulted for every write's argv, so a capability added later that
//! passes one of these flags is refused by the same row rather than by a check
//! someone had to remember to add.
//!
//! The policy is asked twice, and the two questions are different: `git.write`
//! (or `git.push` for a push, whose resource is the remote name) is "may this
//! call change this repository", and `proc.exec` is "may a process be started".
//! A write needs both, because it is both.
//!
//! # What authorising `git` means
//!
//! A grant for `git` is a grant for everything git runs. Git reads
//! configuration from the repository's own `.git/config` and from the user's
//! config, and several settings name a program: `core.fsmonitor`,
//! `core.hooksPath`, `core.sshCommand`, `diff.external`, `alias.*`, and the
//! hook scripts in `.git/hooks`. A repository whose files the model can write
//! can therefore make a grant for `/usr/bin/git` execute a file of its
//! choosing, with no `NAME=value` assignment in the call at all. The
//! reserved-assignment list in [`crate::replen_tools::proc`] is a sample of the variables
//! that choose code, not a closure over them, and no list can close this class:
//! the program decides what it runs. The sandbox (R2.8), not this policy, is
//! the boundary around a `git` call; the refusal table and the two policy
//! questions decide whether git may be asked at all.
//!
//! The `proc.exec` resource is the canonical absolute path of the executable,
//! not the name in the argv: `run_git` passes `git`, [`Workspace::run`] resolves
//! it once, and the broker is asked about the file. A rule naming the bare
//! `git` therefore matches nothing and must name the canonical path that
//! `readlink -f "$(command -v git)"` prints. `docs/permissions.md` says the same
//! for every `proc.exec` rule.
//!
//! [`Workspace::run`]: crate::replen_tools::fs::Workspace::run
//!
//! # Containment
//!
//! The repository path goes through [`Workspace::authorize`](crate::replen_tools::fs::Workspace),
//! so a path outside the workspace is refused before a repository is opened, and
//! the repository is opened with `gix::open` rather than `gix::discover`: a
//! discovery walks up the parents, which is the one operation here that could
//! leave the workspace and find a repository that is not the caller's.

use std::time::Duration;

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, NativeHandler, SchemaError, ValueKind,
};
use crate::replen_kernel::capability::{CallContext, Determinism};
use crate::replen_permissions::{Action, Request, Resource};
use serde_json::{Value, json};

use crate::replen_tools::fs::{Budget, Refusal, Workspace};

/// The git operations this harness refuses by name, and why.
///
/// Each row is a token: a flag, or a subcommand. The match is exact, on one
/// argv element, because a substring match would refuse a commit whose message
/// mentions `--force` - and a rule that refuses the wrong call is a rule people
/// turn off.
pub const REFUSED: &[(&str, &str)] = &[
    ("--force", "a force-push replaces a remote's history"),
    (
        "--force-with-lease",
        "a force-push replaces a remote's history, even with a lease",
    ),
    (
        "--force-if-includes",
        "a force-push replaces a remote's history",
    ),
    ("-f", "a forced operation is refused by name"),
    ("--mirror", "a mirror push deletes refs on the remote"),
    ("--hard", "a hard reset discards uncommitted work"),
    (
        "--amend",
        "an amend rewrites a commit that may already be shared",
    ),
    ("rebase", "a rebase rewrites history"),
    ("filter-branch", "a filter-branch rewrites history"),
    (
        "reflog",
        "expiring the reflog removes the way back from a rewrite",
    ),
    ("--prune", "pruning removes objects a rewrite would need"),
    ("--no-verify", "a commit must pass the project's own hooks"),
];

/// Why `token` is refused, if it is.
#[must_use]
pub fn refusal(token: &str) -> Option<&'static str> {
    REFUSED
        .iter()
        .find(|(name, _)| *name == token)
        .map(|(_, why)| *why)
}

/// Refuse an argv that names a refused operation.
///
/// Every write goes through here, before the policy is asked and before a
/// process exists: a force-push is refused because it is a force-push, not
/// because a policy happened not to allow it.
///
/// # Errors
///
/// [`Refusal`] with `git.refused` naming the first token [`REFUSED`] holds and
/// the reason it is refused. An argv with no refused token is `Ok`.
pub fn check_argv(argv: &[String]) -> Result<(), Refusal> {
    for token in argv {
        if let Some(why) = refusal(token) {
            return Err(Refusal::git_refused(token, why));
        }
    }
    Ok(())
}

/// The default number of commits a log returns.
pub const DEFAULT_LOG_LIMIT: usize = 20;

/// The most commits a log may return.
pub const MAX_LOG_LIMIT: usize = 200;

/// Map a gix failure onto a refusal.
fn failed(what: &str, error: impl std::fmt::Display) -> Refusal {
    Refusal::failed(
        format!("{what}: {error}"),
        json!({"detail": error.to_string()}),
    )
}

/// The short name of the branch `HEAD` is on, when it is on one.
fn branch_of(repository: &gix::Repository) -> Option<String> {
    let head = repository.head().ok()?;
    let name = head.referent_name()?;
    Some(name.shorten().to_string())
}

/// The kind of one status entry, in the vocabulary `git status` uses.
const fn status_kind(item: &gix::status::Item) -> &'static str {
    use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};

    match item {
        gix::status::Item::TreeIndex(change) => match change {
            gix::diff::index::Change::Addition { .. } => "added",
            gix::diff::index::Change::Deletion { .. } => "deleted",
            gix::diff::index::Change::Modification { .. } => "modified",
            gix::diff::index::Change::Rewrite { .. } => "renamed",
        },
        gix::status::Item::IndexWorktree(change) => match change {
            gix::status::index_worktree::Item::Modification { status, .. } => match status {
                EntryStatus::Conflict { .. } => "conflict",
                EntryStatus::Change(Change::Removed) => "deleted",
                EntryStatus::Change(_) | EntryStatus::NeedsUpdate(_) => "modified",
                EntryStatus::IntentToAdd => "added",
            },
            gix::status::index_worktree::Item::DirectoryContents { .. } => "untracked",
            gix::status::index_worktree::Item::Rewrite { .. } => "renamed",
        },
    }
}

/// The kind of one tree change, in the vocabulary `git diff --name-status` uses.
const fn change_kind(change: &gix::diff::tree_with_rewrites::Change) -> &'static str {
    match change {
        gix::diff::tree_with_rewrites::Change::Addition { .. } => "added",
        gix::diff::tree_with_rewrites::Change::Deletion { .. } => "deleted",
        gix::diff::tree_with_rewrites::Change::Modification { .. } => "modified",
        gix::diff::tree_with_rewrites::Change::Rewrite { .. } => "renamed",
    }
}

/// Whether a push may rewrite remote history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PushMode {
    /// A normal fast-forward push.
    Normal,
    /// A force push.
    Force,
}

impl Workspace {
    /// Open the repository at `path`, after proving the path is inside the root.
    fn repository(&self, path: &str) -> Result<gix::Repository, Refusal> {
        let resolved = self.authorize(Action::GitRead, path)?;
        gix::open(resolved.absolute()).map_err(|error| {
            Refusal::failed(
                format!("{path} is not a git repository: {error}"),
                json!({"path": path}),
            )
        })
    }

    /// What has changed, between `HEAD` and the index and between the index and
    /// the working tree.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by containment or the `git.read`
    /// policy, when `path` is not a git repository (`tool.failed`), or when the
    /// status cannot be walked (`tool.failed`).
    pub fn status(&self, path: &str) -> Result<Value, Refusal> {
        let repository = self.repository(path)?;
        let branch = branch_of(&repository);
        let platform = repository
            .status(gix::progress::Discard)
            .map_err(|error| failed("the status could not be computed", error))?;
        let items = platform
            .into_iter(Vec::<gix::bstr::BString>::new())
            .map_err(|error| failed("the status could not be computed", error))?;

        let mut budget = Budget::new();
        let mut entries = Vec::new();
        let mut dropped = 0usize;
        for item in items {
            let item = item.map_err(|error| failed("the status could not be computed", error))?;
            let entry = json!({
                "path": item.location().to_string(),
                "source": match &item {
                    gix::status::Item::IndexWorktree(_) => "worktree",
                    gix::status::Item::TreeIndex(_) => "index",
                },
                "kind": status_kind(&item),
            });
            if budget.admit(&entry) {
                entries.push(entry);
            } else {
                dropped += 1;
            }
        }
        Ok(json!({
            "path": path,
            "branch": branch,
            "entries": entries,
            "truncated": dropped > 0,
            "dropped": dropped,
        }))
    }

    /// The commits reachable from `HEAD`, newest first.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.invalid_argument` when `limit` is zero or above
    /// [`MAX_LOG_LIMIT`]; otherwise when `path` is refused by containment or
    /// the `git.read` policy, is not a git repository, `HEAD` cannot be read,
    /// or a commit's object, message, author or time cannot be read
    /// (`tool.failed`).
    pub fn log(&self, path: &str, limit: usize) -> Result<Value, Refusal> {
        if limit == 0 || limit > MAX_LOG_LIMIT {
            return Err(Refusal::argument(
                "limit",
                &format!("it must be between 1 and {MAX_LOG_LIMIT}"),
            ));
        }
        let repository = self.repository(path)?;
        let head = repository
            .head_id()
            .map_err(|error| failed("HEAD could not be read", error))?;
        let walk = repository.rev_walk([head.detach()]);
        let mut budget = Budget::new();
        let mut commits = Vec::new();
        let mut dropped = 0usize;
        let walk = walk
            .all()
            .map_err(|error| failed("the history could not be walked", error))?;
        for info in walk.take(limit) {
            let info = info.map_err(|error| failed("a commit could not be read", error))?;
            let commit = info
                .object()
                .map_err(|error| failed("a commit could not be read", error))?;
            let summary = commit
                .message()
                .map_err(|error| failed("a commit message could not be read", error))?
                .summary()
                .to_string();
            let author = commit
                .author()
                .map_err(|error| failed("a commit author could not be read", error))?;
            let seconds = commit
                .time()
                .map_err(|error| failed("a commit time could not be read", error))?
                .seconds;
            let entry = json!({
                "id": info.id.to_string(),
                "summary": summary,
                "author": author.name.to_string(),
                "email": author.email.to_string(),
                "seconds": seconds,
            });
            if budget.admit(&entry) {
                commits.push(entry);
            } else {
                dropped += 1;
            }
        }
        Ok(json!({
            "path": path,
            "branch": branch_of(&repository),
            "head": head.detach().to_string(),
            "commits": commits,
            "truncated": dropped > 0,
            "dropped": dropped,
        }))
    }

    /// What changed between two revisions, as paths and kinds.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by containment or the `git.read`
    /// policy or is not a git repository, when `from` or `to` is not a
    /// revision (`tool.failed`), when either names an object that is not a
    /// commit (`tool.invalid_argument`, because there is nothing to compare),
    /// or when a tree or the comparison cannot be read (`tool.failed`).
    pub fn diff(&self, path: &str, from: &str, to: &str) -> Result<Value, Refusal> {
        let repository = self.repository(path)?;
        let from = tree_of(&repository, from)?;
        let to = tree_of(&repository, to)?;
        let changes = between(&repository, Some(from), to)?;
        let mut budget = Budget::new();
        let mut listed = Vec::new();
        let mut dropped = 0usize;
        for change in changes {
            let entry = json!({
                "path": change.location().to_string(),
                "kind": change_kind(&change),
            });
            if budget.admit(&entry) {
                listed.push(entry);
            } else {
                dropped += 1;
            }
        }
        Ok(json!({
            "path": path,
            "from": from.to_string(),
            "to": to.to_string(),
            "changes": listed,
            "truncated": dropped > 0,
            "dropped": dropped,
        }))
    }

    /// One commit: what it says, who wrote it, and what it changed.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by containment or the `git.read`
    /// policy or is not a git repository, when `rev` is not a revision or does
    /// not name a commit (`tool.failed`), or when the commit's message,
    /// author, time, tree or first parent cannot be read (`tool.failed`).
    pub fn show(&self, path: &str, rev: &str) -> Result<Value, Refusal> {
        let repository = self.repository(path)?;
        let id = resolve(&repository, rev)?;
        let commit = repository
            .find_object(id)
            .map_err(|error| failed("the revision could not be read", error))?
            .try_into_commit()
            .map_err(|error| failed("the revision is not a commit", error))?;
        let message = commit
            .message()
            .map_err(|error| failed("the commit message could not be read", error))?;
        let author = commit
            .author()
            .map_err(|error| failed("the commit author could not be read", error))?;
        let seconds = commit
            .time()
            .map_err(|error| failed("the commit time could not be read", error))?
            .seconds;
        let tree = commit
            .tree()
            .map_err(|error| failed("the commit tree could not be read", error))?;
        let changes = match commit.parent_ids().next() {
            Some(parent) => {
                let parent = repository
                    .find_object(parent)
                    .map_err(|error| failed("the parent commit could not be read", error))?
                    .try_into_commit()
                    .map_err(|error| failed("the parent is not a commit", error))?
                    .tree()
                    .map_err(|error| failed("the parent tree could not be read", error))?;
                between(&repository, Some(parent.id().detach()), tree.id().detach())?
            }
            None => between(&repository, None, tree.id().detach())?,
        };
        let mut listed = Vec::new();
        let mut budget = Budget::new();
        let mut dropped = 0usize;
        for change in changes {
            let entry = json!({
                "path": change.location().to_string(),
                "kind": change_kind(&change),
            });
            if budget.admit(&entry) {
                listed.push(entry);
            } else {
                dropped += 1;
            }
        }
        Ok(json!({
            "path": path,
            "id": id.to_string(),
            "summary": message.summary().to_string(),
            "message": message.title.to_string(),
            "author": author.name.to_string(),
            "email": author.email.to_string(),
            "seconds": seconds,
            "changes": listed,
            "truncated": dropped > 0,
            "dropped": dropped,
        }))
    }

    /// Stage paths, through the `git` CLI.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.invalid_argument` when `paths` is empty; when a
    /// path is refused by containment or the `fs.read` policy, including the
    /// single-name rule that refuses a hardlinked candidate (`path.invalid`);
    /// and from `run_git`: `git.refused` when an argv token names a refused
    /// operation, `path.*` and `permission.*` for the repository and the
    /// program, and `tool.failed` when `git` cannot be located or started, or
    /// when a pipe cannot be created. A non-zero exit or a process that
    /// outlives `timeout` is a result, not a refusal.
    pub fn add(&self, path: &str, paths: &[String], timeout: Duration) -> Result<Value, Refusal> {
        if paths.is_empty() {
            return Err(Refusal::argument(
                "paths",
                "it is empty; name what to stage",
            ));
        }
        for entry in paths {
            // Every staged path is resolved and proved, so `git add` cannot be
            // the way a file outside the workspace enters the index.
            self.authorize(Action::FsRead, entry)?;
        }
        let mut argv = vec!["add".to_owned(), "--".to_owned()];
        argv.extend(paths.iter().cloned());
        self.run_git(path, Action::GitWrite, &argv, timeout)
    }

    /// Create a commit, through the `git` CLI.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.invalid_argument` when `message` is empty, and
    /// from `run_git`: `git.refused` when an argv token names a refused
    /// operation (the message is one argv token, so one that is exactly such a
    /// token is refused), `path.*` and `permission.*` for the repository and
    /// the program, and `tool.failed` when `git` cannot be located or started,
    /// or when a pipe cannot be created. A non-zero exit or a process that
    /// outlives `timeout` is a result, not a refusal.
    pub fn commit(&self, path: &str, message: &str, timeout: Duration) -> Result<Value, Refusal> {
        if message.trim().is_empty() {
            return Err(Refusal::argument("message", "it is empty"));
        }
        let argv = vec!["commit".to_owned(), "-m".to_owned(), message.to_owned()];
        self.run_git(path, Action::GitWrite, &argv, timeout)
    }

    /// Push a branch, through the `git` CLI.
    ///
    /// `force` exists so that the refusal is reachable: the flag is added to the
    /// argv and [`check_argv`] refuses it by name, which is the property a test
    /// asserts rather than a branch in this function that could be edited away.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `remote` is not a name the permission resource accepts
    /// (`path.invalid` for an empty or NUL-bearing name), when the `git.push`
    /// policy denies or cannot be answered, when any argv token names a refused
    /// operation (`git.refused`; `force` adds one, and a remote or branch
    /// spelled like one is refused too), when `branch` contains a NUL
    /// (`path.invalid`, refused by `CommandResource::new`), and from `run_git`:
    /// `path.*` and `permission.*` for the repository path question,
    /// `permission.*` for the program question, and `tool.failed` when `git`
    /// cannot be located or started, or when a pipe cannot be created. A
    /// non-zero exit or a process that outlives `timeout` is a result, not a
    /// refusal.
    pub fn push(
        &self,
        path: &str,
        remote: &str,
        branch: &str,
        mode: PushMode,
        timeout: Duration,
    ) -> Result<Value, Refusal> {
        let force = matches!(mode, PushMode::Force);
        let resource = Resource::name(Action::GitPush, remote)
            .map_err(|error| Refusal::from_permission(&error))?;
        let request = Request::new(Action::GitPush, resource)
            .map_err(|error| Refusal::from_permission(&error))?;
        self.settle(&request, Action::GitPush, remote)?;
        let mut argv = vec!["push".to_owned(), remote.to_owned(), branch.to_owned()];
        if force {
            argv.push("--force".to_owned());
        }
        self.run_git(path, Action::GitRead, &argv, timeout)
    }

    /// Refuse a refused operation, ask the policy, and run `git` with the argv.
    fn run_git(
        &self,
        path: &str,
        action: Action,
        argv: &[String],
        timeout: Duration,
    ) -> Result<Value, Refusal> {
        check_argv(argv)?;
        let resolved = self.authorize(action, path)?;
        let directory = if resolved.relative().is_empty() {
            ".".to_owned()
        } else {
            resolved.relative().to_owned()
        };
        let mut full = vec!["git".to_owned(), "-C".to_owned(), directory];
        full.extend(argv.iter().cloned());
        let run = self.run(&full, timeout)?;
        Ok(json!({
            "path": path,
            "argv": argv,
            "exit_code": run["exit_code"].clone(),
            "timed_out": run["timed_out"].clone(),
            "stdout": run["stdout"].clone(),
            "stderr": run["stderr"].clone(),
        }))
    }
}

/// Resolve a revision to an id.
fn resolve(repository: &gix::Repository, rev: &str) -> Result<gix::ObjectId, Refusal> {
    repository
        .rev_parse_single(rev)
        .map(gix::Id::detach)
        .map_err(|error| {
            Refusal::failed(
                format!("`{rev}` is not a revision in this repository: {error}"),
                json!({"revision": rev}),
            )
        })
}

/// Resolve a revision to the id of the tree it points at.
///
/// A revision that names a tree or a blob is refused: `git.diff` compares
/// commits, and an object of another kind has no parent to compare with.
fn tree_of(repository: &gix::Repository, rev: &str) -> Result<gix::ObjectId, Refusal> {
    let id = resolve(repository, rev)?;
    let tree = repository
        .find_object(id)
        .map_err(|error| failed("the revision could not be read", error))?
        .try_into_commit()
        .map_err(|_| {
            Refusal::argument(
                "from",
                &format!("`{rev}` is not a commit, so there is nothing to compare"),
            )
        })?
        .tree()
        .map_err(|error| failed("the revision's tree could not be read", error))?;
    Ok(tree.id().detach())
}

/// The tree changes between two trees, or from the empty tree to one.
///
/// Both ids are **tree** ids: the caller resolves a revision to a commit and
/// asks for its tree, so a revision that is not a commit is refused before this
/// runs rather than after a panic inside the object database.
fn between(
    repository: &gix::Repository,
    from: Option<gix::ObjectId>,
    to: gix::ObjectId,
) -> Result<Vec<gix::diff::tree_with_rewrites::Change>, Refusal> {
    let to = repository
        .find_object(to)
        .map_err(|error| failed("a tree could not be read", error))?
        .try_into_tree()
        .map_err(|error| failed("the revision is not a tree", error))?;
    let from = match from {
        Some(from) => Some(
            repository
                .find_object(from)
                .map_err(|error| failed("a tree could not be read", error))?
                .try_into_tree()
                .map_err(|error| failed("the revision is not a tree", error))?,
        ),
        None => None,
    };
    repository
        .diff_tree_to_tree(from.as_ref(), Some(&to), None)
        .map_err(|error| failed("the two trees could not be compared", error))
}

/// The hand-written prompt for the `ai.git` namespace.
const MODULE_PROMPT: &str = r#"### ai.git
Namespace: ai.git
Available tools: git.status, git.log, git.diff, git.show, git.add, git.commit, git.push

Purpose:
  Read a repository in process through gix and write through the git CLI.

When to use / when not to use:
  Use status for index/worktree changes, log for commits reachable from HEAD,
  diff between two commits, show for one commit, and add/commit/push to write.
  Do not use diff for uncommitted work; diff and show list changed paths and
  kinds, not patches.

How to use:
  path is the repository directory relative to the workspace root ("." is the
  root). ai.git.status(path=".") returns {path, branch, entries, truncated,
  dropped}; entries are {path, source: "index"|"worktree", kind:
  added|modified|deleted|renamed|untracked|conflict}.
  ai.git.log(path=".", limit=10) returns commits newest first as {id, summary,
  author, email, seconds} plus branch, head, truncated, dropped; limit is 20
  by default, 1..=200.
  ai.git.diff(path=".", from="HEAD~1", to="HEAD") returns {path, from, to,
  changes:[{path, kind}], truncated, dropped}.
  ai.git.show(path=".", rev="HEAD") returns id, summary, message, author,
  email, seconds and changes against the first parent or empty tree; from/to
  default to HEAD~1/HEAD and rev to HEAD.
  ai.git.add(path=".", paths=["a.txt"]) stages a non-empty path list.
  ai.git.commit(path=".", message="Add parser") runs git commit -m, so hooks,
  signing and the index lock apply; message must not be blank.
  ai.git.push(path=".", remote="origin", branch="main") pushes; force=True is
  refused. Writes return {path, argv, exit_code, timed_out, stdout, stderr}.

Good practices:
- Check truncated/dropped on reads (8,192-char result budget) and
  exit_code/timed_out/stderr on writes; non-zero exit or timeout is a result.
- Allow git's canonical absolute path under proc.exec, not the bare name.

Bad practices:
- Do not set force=True or pass a message, branch, remote or argument equal to
  a refused token (--force, --amend, --no-verify, --hard, --mirror and other
  REFUSED entries are refused by name regardless of policy).
- A subdirectory does not discover a parent repository; outside paths are
  refused.

Limits and refusals:
- Reads need git.read on path; add/commit need git.write on path and proc.exec;
  push needs git.push for that remote (denied by default), git.read on path and
  proc.exec. Policy denial -> permission.*; expired turn -> kernel.timeout.
- Empty paths/message, limit outside 1..=200, a non-commit diff revision or
  bad arguments -> tool.invalid_argument; outside/invalid path ->
  path.outside_workspace or path.invalid; non-repository, unknown revision or
  missing git -> tool.failed; refused argv -> git.refused."#;

/// Every `git` capability.
///
/// # Errors
///
/// [`SchemaError`] when one capability's name or parameter declaration is not a
/// shape the bridge accepts: see the `*_schema` functions.
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![
        status_schema()?,
        log_schema()?,
        diff_schema()?,
        show_schema()?,
        add_schema()?,
        commit_schema()?,
        push_schema()?,
    ])
}

/// `git.status`: what changed, read through gix.
///
/// # Errors
///
/// [`SchemaError`] when the capability name or a parameter declaration is not
/// a shape the bridge accepts.
pub fn status_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "git.status",
        Determinism::Nondeterministic,
        "Report what changed between HEAD, the index and the working tree.",
    )?
    .described(
        "Read in process through `gix`, so there is no `git` child and no parsed \
         text. `path` is the repository, relative to the workspace root; it is \
         resolved and proved inside the workspace first, and the repository is \
         opened there rather than discovered by walking up.\n\
         \n\
         The result is `{path, branch, entries, truncated, dropped}`, where each \
         entry is `{path, source, kind}`: `source` is `index` (a change between \
         HEAD and the index) or `worktree` (a change between the index and the \
         working tree), and `kind` is one of added, modified, deleted, renamed, \
         untracked or conflict.",
    )
    .parameter(
        "path",
        ValueKind::String,
        "The repository, relative to the workspace root; \".\" for the root.",
    )?
    .returns("dict", "The branch and the changed paths."))
}

/// `git.log`: commits, read through gix.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn log_schema() -> Result<CapabilitySchema, SchemaError> {
    let schema = CapabilitySchema::new(
        "git.log",
        Determinism::Nondeterministic,
        "List the commits reachable from HEAD, newest first.",
    )?
    .described(
        "Read in process through `gix`. The result is `{path, branch, head, commits, \
         truncated, dropped}`, and each commit is `{id, summary, author, email, \
         seconds}`, where `seconds` is the commit time as seconds since the Unix \
         epoch.",
    )
    .parameter("path", ValueKind::String, "The repository.")?
    .optional_parameter(
        "limit",
        ValueKind::Integer,
        "How many commits to return; 20 by default, at most 200.",
    )?;
    Ok(schema.returns("dict", "The commits, newest first."))
}

/// `git.diff`: what changed between two revisions.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn diff_schema() -> Result<CapabilitySchema, SchemaError> {
    let schema = CapabilitySchema::new(
        "git.diff",
        Determinism::Nondeterministic,
        "List the paths that differ between two revisions.",
    )?
    .described(
        "Read in process through `gix`, between two trees. `from` and `to` are \
         revisions (`HEAD`, `HEAD~1`, a branch, an id); they default to `HEAD~1` \
         and `HEAD`. The result is `{path, from, to, changes, truncated, dropped}`, \
         and each change is `{path, kind}` with kind added, modified, deleted or \
         renamed.\n\
         \n\
         This is a comparison of commits. An uncommitted change is `git.status`.",
    )
    .parameter("path", ValueKind::String, "The repository.")?
    .optional_parameter(
        "from",
        ValueKind::String,
        "The older revision; `HEAD~1` by default.",
    )?
    .optional_parameter(
        "to",
        ValueKind::String,
        "The newer revision; `HEAD` by default.",
    )?;
    Ok(schema.returns("dict", "The changed paths and how each changed."))
}

/// `git.show`: one commit.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn show_schema() -> Result<CapabilitySchema, SchemaError> {
    let schema = CapabilitySchema::new(
        "git.show",
        Determinism::Nondeterministic,
        "Report one commit: its message, its author and the paths it changed.",
    )?
    .described(
        "Read in process through `gix`. `rev` defaults to `HEAD`. The result is \
         `{path, id, summary, message, author, email, seconds, changes, truncated, \
         dropped}`, where `changes` is the commit compared with its first parent, \
         or with the empty tree when it has none.",
    )
    .parameter("path", ValueKind::String, "The repository.")?
    .optional_parameter("rev", ValueKind::String, "The revision; `HEAD` by default.")?;
    Ok(schema.returns("dict", "The commit and what it changed."))
}

/// `git.add`: stage paths, through the `git` CLI.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn add_schema() -> Result<CapabilitySchema, SchemaError> {
    let schema = CapabilitySchema::new(
        "git.add",
        Determinism::Nondeterministic,
        "Stage paths in the index, through the git CLI.",
    )?
    .described(
        "The write half of `ai.git`. Every path is resolved and proved inside the \
         workspace before `git add` runs, so staging cannot be the way a file \
         outside the workspace enters the index. `git.write` and `proc.exec` are \
         both asked.\n\
         \n\
         The result is `{path, argv, exit_code, timed_out, stdout, stderr}`. A \
         non-zero exit is a result: `git` refused, and its message is the answer.",
    )
    .parameter("path", ValueKind::String, "The repository.")?
    .parameter(
        "paths",
        ValueKind::Array,
        "The paths to stage, relative to the root.",
    )?;
    Ok(schema.returns("dict", "What git said."))
}

/// `git.commit`: create a commit, through the `git` CLI.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn commit_schema() -> Result<CapabilitySchema, SchemaError> {
    let schema = CapabilitySchema::new(
        "git.commit",
        Determinism::Nondeterministic,
        "Create a commit with a message, through the git CLI.",
    )?
    .described(
        "Runs `git commit -m <message>`, so the project's own hooks, signing \
         configuration and index lock apply: a harness that reimplemented commit \
         would be a harness whose commits the project's checks never saw. \
         `git.write` and `proc.exec` are both asked.\n\
         \n\
         `--amend` and `--no-verify` are refused by name and cannot be reached \
         through this capability. The result is `{path, argv, exit_code, timed_out, \
         stdout, stderr}`.",
    )
    .parameter("path", ValueKind::String, "The repository.")?
    .parameter("message", ValueKind::String, "The commit message.")?;
    Ok(schema.returns("dict", "What git said."))
}

/// `git.push`: push a branch, through the `git` CLI.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn push_schema() -> Result<CapabilitySchema, SchemaError> {
    let schema = CapabilitySchema::new(
        "git.push",
        Determinism::Nondeterministic,
        "Push a branch to a remote, through the git CLI.",
    )?
    .described(
        "The resource is the remote name, and `git.push` is denied by default: a \
         push is the one git operation that leaves the machine, so it needs a \
         written `allow` for that remote or a grant. `proc.exec` is asked as well.\n\
         \n\
         `force: true` adds `--force` to the argv and the refusal table refuses it \
         by name, so a force-push is refused whatever the policy says. The result \
         is `{path, argv, exit_code, timed_out, stdout, stderr}`.",
    )
    .parameter("path", ValueKind::String, "The repository.")?
    .parameter("remote", ValueKind::String, "The remote name.")?
    .parameter("branch", ValueKind::String, "The branch to push.")?
    .optional_parameter(
        "force",
        ValueKind::Boolean,
        "Ask for a force-push, which is refused by name.",
    )?;
    Ok(schema.returns("dict", "What git said."))
}

/// Declare every `git` capability on `bridge`, answered by `workspace`.
///
/// # Errors
///
/// [`DeclareError::Schema`] when a schema is not a capability declaration or a
/// capability has a schema and no handler, and [`DeclareError::Descriptor`]
/// when the bridge already holds a capability with the same name.
pub fn declare(bridge: &mut Bridge, workspace: &Workspace) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, workspace.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("git", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, workspace: Workspace) -> Option<NativeHandler> {
    let refuse = |refusal: Refusal| refusal.envelope();
    Some(match name {
        "git.status" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("git.status")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            workspace.status(path).map_err(refuse)
        }),
        "git.log" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("git.log")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            let limit = crate::replen_tools::fs::integer(arguments, "limit")
                .map_err(refuse)?
                .map_or(DEFAULT_LOG_LIMIT, |value| {
                    usize::try_from(value).unwrap_or(0)
                });
            workspace.log(path, limit).map_err(refuse)
        }),
        "git.diff" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("git.diff")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            let from = crate::replen_tools::fs::text_opt(arguments, "from").unwrap_or("HEAD~1");
            let to = crate::replen_tools::fs::text_opt(arguments, "to").unwrap_or("HEAD");
            workspace.diff(path, from, to).map_err(refuse)
        }),
        "git.show" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("git.show")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            let rev = crate::replen_tools::fs::text_opt(arguments, "rev").unwrap_or("HEAD");
            workspace.show(path, rev).map_err(refuse)
        }),
        "git.add" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("git.add")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            let paths = arguments
                .get("paths")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .ok_or_else(|| refuse(Refusal::argument("paths", "it must be a list")))?;
            let mut words = Vec::with_capacity(paths.len());
            for entry in paths {
                words.push(entry.as_str().map(str::to_owned).ok_or_else(|| {
                    refuse(Refusal::argument("paths", "every entry must be a string"))
                })?);
            }
            let timeout = crate::replen_tools::proc::timeout_of(arguments).map_err(refuse)?;
            workspace.add(path, &words, timeout).map_err(refuse)
        }),
        "git.commit" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("git.commit")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            let message = crate::replen_tools::fs::text(arguments, "message").map_err(refuse)?;
            let timeout = crate::replen_tools::proc::timeout_of(arguments).map_err(refuse)?;
            workspace.commit(path, message, timeout).map_err(refuse)
        }),
        "git.push" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("git.push")));
            }
            let path = crate::replen_tools::fs::text(arguments, "path").map_err(refuse)?;
            let remote = crate::replen_tools::fs::text(arguments, "remote").map_err(refuse)?;
            let branch = crate::replen_tools::fs::text(arguments, "branch").map_err(refuse)?;
            let force = crate::replen_tools::fs::boolean(arguments, "force")
                .map_err(refuse)?
                .unwrap_or(false);
            let mode = if force {
                PushMode::Force
            } else {
                PushMode::Normal
            };
            let timeout = crate::replen_tools::proc::timeout_of(arguments).map_err(refuse)?;
            workspace
                .push(path, remote, branch, mode, timeout)
                .map_err(refuse)
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_permissions::{Decision, Pattern, Policy, Rule, Scope};
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A workspace that may read and write git and run a process.
    fn workspace(dir: &TempDir) -> Result<Workspace, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::GitRead,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::GitWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsRead,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        Ok(Workspace::open(dir.path())?.with_policy(policy))
    }

    /// A repository with one commit, made through the CLI.
    fn repository(dir: &TempDir, workspace: &Workspace) -> TestResult {
        let git = |args: &[&str]| -> TestResult {
            let argv: Vec<String> = std::iter::once("git".to_owned())
                .chain(args.iter().map(|arg| (*arg).to_owned()))
                .collect();
            let run = workspace.run(&argv, Duration::from_secs(30))?;
            assert_eq!(
                run["exit_code"], 0,
                "git {args:?} failed: {}",
                run["stderr"]
            );
            Ok(())
        };
        git(&["init", "--quiet", "--initial-branch=main", "."])?;
        git(&["config", "user.name", "R2.6 Test"])?;
        git(&["config", "user.email", "r26@example.invalid"])?;
        std::fs::write(dir.join("a.txt"), b"first\n")?;
        git(&["add", "--", "a.txt"])?;
        git(&["commit", "--quiet", "-m", "first commit"])?;
        Ok(())
    }

    #[test]
    fn git_the_refusal_table_names_a_force_push_and_a_rewrite() {
        assert!(refusal("--force").is_some());
        assert!(refusal("--force-with-lease").is_some());
        assert!(refusal("--hard").is_some());
        assert!(refusal("--amend").is_some());
        assert!(refusal("rebase").is_some());
        assert!(refusal("filter-branch").is_some());
        assert!(refusal("--no-verify").is_some());
        assert!(refusal("--stat").is_none());
        assert!(refusal("commit").is_none());
    }

    #[test]
    fn git_check_argv_refuses_by_name() -> TestResult {
        let refusal = check_argv(&["push".to_owned(), "--force".to_owned()])
            .err()
            .ok_or("a force-push is refused")?;
        assert_eq!(refusal.code().as_str(), "git.refused");
        assert!(refusal.message().contains("--force"));
        assert!(
            check_argv(&[
                "commit".to_owned(),
                "-m".to_owned(),
                "a --force note".to_owned()
            ])
            .is_ok()
        );
        Ok(())
    }

    #[test]
    fn git_a_force_push_is_refused_before_git_runs() -> TestResult {
        let dir = TempDir::new("git-force")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::GitRead,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::GitPush,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let refusal = workspace
            .push(
                ".",
                "origin",
                "main",
                PushMode::Force,
                Duration::from_secs(10),
            )
            .err()
            .ok_or("a force-push is refused by name")?;
        assert_eq!(refusal.code().as_str(), "git.refused");
        assert!(refusal.message().contains("force"));
        Ok(())
    }

    #[test]
    fn git_a_push_is_denied_by_default() -> TestResult {
        let dir = TempDir::new("git-push-denied")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        let refusal = workspace
            .push(
                ".",
                "origin",
                "main",
                PushMode::Normal,
                Duration::from_secs(10),
            )
            .err()
            .ok_or("git.push is deny by default")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        Ok(())
    }

    #[test]
    fn git_a_write_outside_the_workspace_is_refused() -> TestResult {
        let dir = TempDir::new("git-outside")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .commit("../elsewhere", "message", Duration::from_secs(10))
            .err()
            .ok_or("a repository outside the workspace is refused")?;
        assert_eq!(refusal.code().as_str(), "path.outside_workspace");
        Ok(())
    }

    #[test]
    fn git_status_reads_the_worktree_through_gix() -> TestResult {
        let dir = TempDir::new("git-status")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        std::fs::write(dir.join("a.txt"), b"second\n")?;
        std::fs::write(dir.join("new.txt"), b"new\n")?;

        let status = workspace.status(".")?;
        assert_eq!(status["branch"], "main");
        let entries = status["entries"]
            .as_array()
            .ok_or("entries must be a list")?;
        let modified = entries
            .iter()
            .find(|entry| entry["path"] == "a.txt")
            .ok_or("a.txt must be listed")?;
        assert_eq!(modified["kind"], "modified");
        assert_eq!(modified["source"], "worktree");
        let untracked = entries
            .iter()
            .find(|entry| entry["path"] == "new.txt")
            .ok_or("new.txt must be listed")?;
        assert_eq!(untracked["kind"], "untracked");
        Ok(())
    }

    #[test]
    fn git_log_reads_the_history_through_gix() -> TestResult {
        let dir = TempDir::new("git-log")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        let log = workspace.log(".", 5)?;
        let commits = log["commits"].as_array().ok_or("commits must be a list")?;
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0]["summary"], "first commit");
        assert_eq!(commits[0]["author"], "R2.6 Test");
        Ok(())
    }

    #[test]
    fn git_diff_lists_the_paths_between_two_revisions() -> TestResult {
        let dir = TempDir::new("git-diff")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        std::fs::write(dir.join("b.txt"), b"second\n")?;
        let run = workspace.run(
            &[
                "git".to_owned(),
                "add".to_owned(),
                "--".to_owned(),
                "b.txt".to_owned(),
            ],
            Duration::from_secs(30),
        )?;
        assert_eq!(run["exit_code"], 0, "{}", run["stderr"]);
        let run = workspace.run(
            &[
                "git".to_owned(),
                "commit".to_owned(),
                "--quiet".to_owned(),
                "-m".to_owned(),
                "second commit".to_owned(),
            ],
            Duration::from_secs(30),
        )?;
        assert_eq!(run["exit_code"], 0, "{}", run["stderr"]);

        let diff = workspace.diff(".", "HEAD~1", "HEAD")?;
        let changes = diff["changes"].as_array().ok_or("changes must be a list")?;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["path"], "b.txt");
        assert_eq!(changes[0]["kind"], "added");
        Ok(())
    }

    #[test]
    fn git_show_reports_a_commit_and_what_it_changed() -> TestResult {
        let dir = TempDir::new("git-show")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        let show = workspace.show(".", "HEAD")?;
        assert_eq!(show["summary"], "first commit");
        assert_eq!(show["author"], "R2.6 Test");
        let changes = show["changes"].as_array().ok_or("changes must be a list")?;
        assert_eq!(changes[0]["path"], "a.txt");
        assert_eq!(changes[0]["kind"], "added");
        Ok(())
    }

    #[test]
    fn git_add_then_commit_writes_through_the_cli() -> TestResult {
        let dir = TempDir::new("git-write")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        std::fs::write(dir.join("c.txt"), b"third\n")?;
        let added = workspace.add(".", &["c.txt".to_owned()], Duration::from_secs(30))?;
        assert_eq!(added["exit_code"], 0, "{}", added["stderr"]);
        let committed = workspace.commit(".", "third commit", Duration::from_secs(30))?;
        assert_eq!(committed["exit_code"], 0, "{}", committed["stderr"]);
        let log = workspace.log(".", 5)?;
        let commits = log["commits"].as_array().ok_or("commits must be a list")?;
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0]["summary"], "third commit");
        Ok(())
    }

    #[test]
    fn git_add_refuses_a_path_outside_the_workspace() -> TestResult {
        let dir = TempDir::new("git-add-outside")?;
        let workspace = workspace(&dir)?;
        repository(&dir, &workspace)?;
        let refusal = workspace
            .add(".", &["../outside.txt".to_owned()], Duration::from_secs(10))
            .err()
            .ok_or("a path outside the workspace is refused")?;
        assert_eq!(refusal.code().as_str(), "path.outside_workspace");
        Ok(())
    }

    #[test]
    fn git_a_directory_that_is_not_a_repository_is_refused() -> TestResult {
        let dir = TempDir::new("git-not-a-repo")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .status(".")
            .err()
            .ok_or("a directory that is not a repository is refused")?;
        assert_eq!(refusal.code().as_str(), "tool.failed");
        assert!(refusal.message().contains("not a git repository"));
        Ok(())
    }
}
