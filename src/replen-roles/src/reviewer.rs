//! The reviewer loop: a frozen commit in, findings out, a verdict last.
//!
//! `SPEC.md` section 10 gives the reviewer one sentence: "It reads a frozen
//! commit, runs the acceptance commands, and returns a verdict with findings."
//! This module is that sentence, as types. A [`Review`] is begun against a
//! [`Contract`] (the item's obligations), a [`Commit`] (the frozen tree) and a
//! [`Record`] (the design record it implements); it reruns the contract's
//! acceptance commands through a [`Checkout`], answers the contract's checklist,
//! and produces a [`Verdict`]. Pass carries the attestations, fail carries the
//! blocking findings.
//!
//! # The six checks
//!
//! The item that built this module names them, and each one is a rule with a
//! test that reddens without it:
//!
//! | check | rule | where it lives |
//! |---|---|---|
//! | each acceptance line | `evidence.missing`, `evidence.exit` | [`Review::conduct`] |
//! | each review checklist box | `checklist.unanswered`, `checklist.failed` | [`Review::answer`] and [`Review::conduct`] |
//! | the scope boundary | `scope.outside` | [`Scope::covers`] |
//! | the evidence artifacts | `artifact.missing` | [`Review::conduct`] |
//! | the commit message | `commit.format` | `check_commit_message` |
//! | the record's invariants | `record.*` | [`Record`], [`Invariant`] |
//!
//! A check that cannot be made - a diff that will not read, a message that will
//! not read, a command that did not run - is [`Rule::CheckSkipped`], never a
//! pass. `SPEC.md` section 11: "A skip is not a pass. A missing tool is exit 2,
//! never green."
//!
//! # The reviewer reruns, and does not read the report
//!
//! [`Review::conduct`] takes a [`Checkout`] and nothing else. There is no
//! parameter for an implementer's report, no field that holds one and no
//! accessor that returns one: "it does not read the implementer's log" is a
//! property of the signature. The checkout is the reviewer's own view of the
//! frozen tree, and every command in the contract is handed to it exactly once,
//! in the order the item declared them. [`Invariant::EvidenceIsRerun`] attests
//! that count in the verdict.
//!
//! # What "cannot write" means here, and where the boundary is
//!
//! [`Review::begin`] builds [`RoleId::Reviewer`] itself rather than accepting a
//! role from the caller, and refuses to run unless the authority is
//! [`Authority::ReadOnly`]. [`Review::admit`] is the role's own door, so a write
//! named by a tool call is [`Refusal::ReadOnly`] and the reviewer's run record
//! carries no write scope. The *boundary* is not in this crate: `A6.5` freezes
//! the review worktree read-only, and the permission broker answers every tool
//! call. This module is the dispatcher's ceiling and the bookkeeping of the
//! verdict, and its docs say so rather than claiming containment.
//!
//! "Cannot run a mutating command" is a guardrail for the same reason. A
//! [`Command`] is parsed once, and one that names a file or git mutation,
//! redirects output, or hides itself behind an inline shell is refused before
//! it reaches the checkout. The classification is a named list and cannot see
//! everything a shell can spell; the read-only checkout is what makes a missed
//! classification fail instead of succeed.
//!
//! "Cannot approve a merge" is absence, not a check: the reviewer holds no
//! `git.write` and no `item.transition`, this crate has no merge method, and a
//! [`Verdict`] is not a board transition. Only the coordinator merges
//! (`SPEC.md` section 10).
//!
//! # Findings are typed, and every one names its evidence
//!
//! A [`Finding`] is [`Severity::Blocking`] or [`Severity::Advisory`], and it
//! carries a [`Rule`], a [`Location`] (a file and, where the defect has one, a
//! line), the evidence that shows the defect, and a detail. Only blocking
//! findings reopen an item, and [`Verdict`] makes that structural: it is
//! [`Verdict::Fail`] if and only if the blocking list is non-empty, so an
//! advisory finding cannot block even by being present. The test
//! `reviewer_advisory_finding_does_not_block` is the witness.
//!
//! # The record's invariants, attested
//!
//! The reviewer's design record is `SPEC.md` sections 10 (roles and build
//! method) and 11 (the evidence contract). [`Record`] is the closed table of
//! that record's mechanically checkable invariants, and a passing verdict lists
//! one [`Attestation::Invariant`] for each. The two properties that are
//! structural rather than checked - only blocking findings reopen, and an
//! advisory finding never blocks - are kept by [`Verdict`]'s constructor and
//! pinned by its tests; they are not attestations, because a check that
//! restates its own implementation proves nothing.
//!
//! # Determinism, and what is not here
//!
//! This module reads no clock, opens no file, spawns no process and calls no
//! model. Its inputs are the contract, the commit and the observations of a
//! [`Checkout`]; its output is a value. The two implementations it expects -
//! a git-backed checkout that reads the diff and the message, and a process
//! runner for the acceptance commands - are the runtime's, not this crate's:
//! `replen-git`'s frozen worktree is the tree, `A6.5`'s delegate is the run, and
//! the kernel is the process. The reviewer's JSON answer is checked by the
//! role's output schema ([`Role::validate_output`]); this module produces the
//! mechanical verdict that answer is about.
//!
//! # The verdict, projected
//!
//! [`Reviewed::record`] is the one place a [`Verdict`] leaves this crate. It
//! builds the reviewer's answer from the typed verdict - the word, every
//! finding with its rule and location, and one attestation per command,
//! artifact and invariant - and validates that value against the reviewer's
//! schema before a [`ReviewRecord`] exists. The record is the value an event
//! store writes: the [`RoleRecord`] a replay needs, the frozen commit, and the
//! checked output. The summary is derived from what the loop proved, because a
//! mechanical review has no prose of its own; a model's answer carries its own
//! summary and is checked by [`Role::validate_output`] directly.
//!
//! ```ignore
//! use replen_base::replen_roles::reviewer::{Checkout, Contract};
//!
//! // A checkout is the reviewer's own observations. There is no way to hand
//! // the loop an implementer's report and have it count as evidence.
//! fn score(_: &dyn Checkout, _: &Contract) {}
//! # score(&(), &unimplemented!());
//! ```

use core::fmt;
use core::fmt::Write as _;
use std::collections::BTreeSet;

use crate::replen_core::WORKSPACE_MARKER;
use serde_json::{Value, json};

use crate::replen_roles::error::RoleError;
use crate::replen_roles::grant::{Admitted, Authority, Refusal};
use crate::replen_roles::role::{Role, RoleId, RoleRecord};
use crate::replen_roles::schema::{SchemaError, Validated};

/// The commit message types this repository accepts.
///
/// `scripts/check-commit-msg` is the machine gate for the format, and
/// `reviewer_commit_types_are_the_checker_types` reads that script and fails if
/// this list and the script's `TYPES` disagree. A second list that drifts is a
/// reviewer that refuses a commit the gate accepts, which is the kind of
/// disagreement this repository has an item for.
const TYPES: [&str; 11] = [
    "build", "chore", "ci", "docs", "feat", "fix", "perf", "refactor", "revert", "style", "test",
];

/// The longest subject accepted, in characters.
const SUBJECT_MAX: usize = 72;

/// The longest body line accepted, in characters.
const BODY_MAX: usize = 80;

/// The longest item name accepted, in bytes.
const ITEM_MAX: usize = 48;

/// The longest acceptance command accepted, in bytes.
const COMMAND_MAX: usize = 4096;

/// Description starts that read as a state rather than an instruction.
///
/// The list is the checker's, and the same test that pins [`TYPES`] pins this
/// one: a prompt that says "lowercase imperative" and a checker that enforces
/// it must agree with the script that refuses a commit at `git commit` time.
const NON_IMPERATIVE_STARTS: [&str; 36] = [
    "added",
    "adds",
    "adding",
    "fixed",
    "fixes",
    "fixing",
    "removed",
    "removes",
    "removing",
    "updated",
    "updates",
    "updating",
    "changed",
    "changes",
    "changing",
    "refactored",
    "refactors",
    "refactoring",
    "improved",
    "improves",
    "improving",
    "implemented",
    "implements",
    "implementing",
    "created",
    "creates",
    "creating",
    "moved",
    "moves",
    "renamed",
    "renames",
    "deleted",
    "deletes",
    "this commit",
    "we ",
    "i ",
];

/// A full commit id: what "frozen" means.
///
/// A branch, a tag or an abbreviated id is not a frozen commit. The reviewer is
/// dispatched against a resolved commit, and accepting a name here would let the
/// tree move between the evidence run and the verdict. SHA-1 (`40`) and SHA-256
/// (`64`) are both accepted, lowercase hex only, because git renders both that
/// way.
///
/// This is not the implementer's commit. [`crate::replen_roles::RunCommit`] is the sha and
/// the paths a run reports to [`crate::replen_roles::Worker::commit`]; this type is the id a
/// review is frozen at. The root name `Commit` is this type, and the
/// implementer's is only ever `RunCommit`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Commit(String);

impl Commit {
    /// How many characters of the id are shown in a finding.
    pub const SHORT_LEN: usize = 7;

    /// The length of a SHA-1 commit id.
    pub const SHA1_LEN: usize = 40;

    /// The length of a SHA-256 commit id.
    pub const SHA256_LEN: usize = 64;

    /// Read a full commit id.
    ///
    /// # Errors
    ///
    /// [`ReviewError::InvalidCommit`] when the text is not 40 or 64 lowercase
    /// hexadecimal characters.
    pub fn parse(text: &str) -> Result<Self, ReviewError> {
        let reason = match text.len() {
            Self::SHA1_LEN | Self::SHA256_LEN
                if text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')) =>
            {
                return Ok(Self(text.to_owned()));
            }
            Self::SHA1_LEN | Self::SHA256_LEN => {
                "a commit id is lowercase hexadecimal, and this one is not"
            }
            _ => {
                "a frozen commit needs a full 40- or 64-character id, not a name or an abbreviation"
            }
        };
        Err(ReviewError::InvalidCommit {
            commit: text.to_owned(),
            reason,
        })
    }

    /// The id as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first seven characters, which is how a finding names it.
    #[must_use]
    pub fn short(&self) -> &str {
        &self.0[..Self::SHORT_LEN]
    }
}

impl fmt::Display for Commit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One item's declared boundary: a pattern no changed path may leave.
///
/// The language is the board's, not a new one: a directory glob (`dir/**`),
/// whose head before the `/**` may itself carry `*` and `?`, a suffix glob
/// (`src/fs*.rs`), an exact path, or a bare name that matches at any depth.
/// `scripts/coord/dispatch.py`'s `glob_matches` is the authority the merge
/// check uses; this type calls `crate::replen_roles::scope_language`, the same matcher the
/// implementer's `in_scope` calls, rather than keeping a second copy. A path
/// with a `..` component, an absolute path or an empty component is never
/// covered, whatever the pattern says. Bracket classes are the one gap: the
/// board's `fnmatch` accepts them, no item scope uses one, and this type
/// refuses one at parse rather than reading it as a bare name and checking the
/// wrong language.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Scope(String);

impl Scope {
    /// Read one scope pattern.
    ///
    /// # Errors
    ///
    /// [`ReviewError::InvalidScope`] for an empty pattern, an absolute one, one
    /// that names a `..` component, or one with a backslash or NUL.
    pub fn parse(pattern: &str) -> Result<Self, ReviewError> {
        let trimmed = pattern.trim().trim_end_matches('/');
        let reason = if trimmed.is_empty() {
            "an empty scope covers nothing and refuses everything"
        } else if trimmed.starts_with('/') {
            "a scope is repository-relative, so it may not start with `/`"
        } else if trimmed.split('/').any(|component| component == "..") {
            "a scope may not name a `..` component"
        } else if trimmed.contains('\\') {
            "a scope uses `/`, because the board's matcher does"
        } else if trimmed.contains('[') || trimmed.contains(']') {
            "a scope uses `*` and `?`; character classes are not checked here"
        } else if trimmed.contains('\0') {
            "a scope may not contain a NUL"
        } else {
            return Ok(Self(trimmed.to_owned()));
        };
        Err(ReviewError::InvalidScope {
            scope: pattern.to_owned(),
            reason,
        })
    }

    /// The pattern as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `path` is inside this pattern.
    ///
    /// The path is repository-relative, as git reports it. A path that is
    /// absolute, empty, or carries a `..` or empty component is never covered:
    /// a scope check that followed a path out of the tree would be a check that
    /// can be walked around.
    #[must_use]
    pub fn covers(&self, path: &str) -> bool {
        if !safe_path(path) {
            return false;
        }
        crate::replen_roles::scope_language::matches(&self.0, path)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Whether a path is a plain repository-relative path.
fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

/// One acceptance command, checked before it can run.
///
/// A command is the whole of what the reviewer runs, and it comes from the item
/// file, not from the model. Parsing refuses an empty or oversized command, a
/// command with a newline, and - the guardrail this item asks for - a command
/// that appears to mutate the tree, git state or the plan. The classification
/// is a named list (`mutation`) and is best-effort by construction; the
/// read-only checkout is the boundary, and this type says so in its refusals.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Command(String);

impl Command {
    /// The longest command accepted, in bytes.
    pub const MAX_LEN: usize = COMMAND_MAX;

    /// Read one acceptance command.
    ///
    /// # Errors
    ///
    /// [`ReviewError::EmptyCommand`], [`ReviewError::CommandTooLong`],
    /// [`ReviewError::InvalidCommand`] and [`ReviewError::MutatingCommand`].
    pub fn parse(text: &str) -> Result<Self, ReviewError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ReviewError::EmptyCommand);
        }
        if trimmed.len() > Self::MAX_LEN {
            return Err(ReviewError::CommandTooLong {
                len: trimmed.len(),
                max: Self::MAX_LEN,
            });
        }
        if let Some(reason) = [
            ("\n", "a command is one line; a newline hides a second one"),
            (
                "\r",
                "a command is one line; a carriage return hides a second one",
            ),
            ("\0", "a command may not contain a NUL"),
        ]
        .iter()
        .find_map(|(needle, reason)| trimmed.contains(needle).then_some(*reason))
        {
            return Err(ReviewError::InvalidCommand {
                command: trimmed.to_owned(),
                reason,
            });
        }
        if let Some(verb) = mutation(trimmed) {
            return Err(ReviewError::MutatingCommand {
                command: trimmed.to_owned(),
                verb,
            });
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// The command as it will be handed to the checkout.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Command {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Why a command looks like a mutation, or `None` when it does not.
///
/// This is a guardrail against accident, not a containment boundary: a shell
/// can spell a write in more ways than a list can hold, and `A6.5`'s read-only
/// checkout is what makes a missed spelling fail. The list refuses the three
/// shapes an acceptance command has no business having - a file or git
/// mutation, an output redirection, and an inline interpreter - and it refuses
/// the obvious indirect launchers (`xargs`, `eval`) because the verb behind
/// them is unreadable.
fn mutation(text: &str) -> Option<&'static str> {
    if text.contains("$(") || text.contains('`') {
        return Some("command substitution, which hides the verb");
    }
    if text.contains('>') || text.contains("<<") {
        return Some("output redirection, which writes a file");
    }
    for segment in text.split([';', '&', '|', '\n']) {
        let mut words = segment.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        let first = first.rsplit('/').next().unwrap_or(first);
        let rest: Vec<&str> = words.collect();
        // `env VAR=value command` and `command command` wrap the real word.
        let mut after: Vec<&str> = rest;
        let mut first = first;
        loop {
            match first {
                "command" => {
                    while after.first().is_some_and(|word| word.starts_with('-')) {
                        after.remove(0);
                    }
                    match after.first() {
                        Some(next) => {
                            first = next;
                            after.remove(0);
                        }
                        None => return Some("a launcher with no command"),
                    }
                }
                "env" => {
                    while after
                        .first()
                        .is_some_and(|word| word.starts_with('-') || word.contains('='))
                    {
                        after.remove(0);
                    }
                    match after.first() {
                        Some(next) => {
                            first = next;
                            after.remove(0);
                        }
                        None => return Some("a launcher with no command"),
                    }
                }
                _ => break,
            }
        }
        if matches!(first, "xargs" | "eval" | "exec" | "source" | ".") {
            return Some("an indirect launcher, whose verbs cannot be read");
        }
        if matches!(first, "sh" | "bash" | "dash" | "zsh" | "fish" | "ksh")
            && after.iter().any(|word| inline_flag(word, 'c'))
        {
            return Some("an inline shell, whose verbs cannot be read");
        }
        if matches!(first, "python" | "python3" | "perl" | "ruby" | "node")
            && after
                .iter()
                .any(|word| inline_flag(word, 'c') || inline_flag(word, 'e'))
        {
            return Some("an inline script, whose verbs cannot be read");
        }
        if first == "git"
            && git_subcommand(&after).is_some_and(|command| GIT_MUTATORS.contains(&command))
        {
            return Some("a git subcommand that writes");
        }
        if first == "cargo" {
            match cargo_subcommand(&after) {
                Some("fix" | "update" | "add" | "remove" | "publish" | "install" | "clean") => {
                    return Some("a cargo subcommand that writes");
                }
                Some("fmt") if !after.contains(&"--check") => {
                    return Some("cargo fmt without `--check` rewrites sources");
                }
                _ => {}
            }
        }
        if first == "sed" && after.iter().any(|word| word.starts_with("-i")) {
            return Some("sed in place");
        }
        if first == "perl" && after.iter().any(|word| word.starts_with("-i")) {
            return Some("perl in place");
        }
        if first == "awk" && after.contains(&"inplace") {
            return Some("awk in place");
        }
        if first == "find"
            && after
                .iter()
                .any(|word| matches!(*word, "-delete" | "-exec" | "-execdir" | "-ok"))
        {
            return Some("find with an action");
        }
        if MUTATORS.contains(&first) {
            return Some("a command that writes the tree");
        }
    }
    None
}

/// Whether `word` is a short option cluster that carries `letter`.
///
/// `-c` and `-ec` both carry `c`; `--norc` does not, because a long option is
/// a word and not a cluster.
fn inline_flag(word: &str, letter: char) -> bool {
    word.starts_with('-') && !word.starts_with("--") && word.contains(letter)
}

/// The git subcommand in an argument list, skipping flags that take a value.
fn git_subcommand<'a>(arguments: &[&'a str]) -> Option<&'a str> {
    let mut arguments = arguments.iter().copied();
    while let Some(argument) = arguments.next() {
        if matches!(
            argument,
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix"
        ) {
            arguments.next();
            continue;
        }
        if argument.starts_with('-') {
            continue;
        }
        return Some(argument);
    }
    None
}

/// The cargo subcommand in an argument list.
fn cargo_subcommand<'a>(arguments: &[&'a str]) -> Option<&'a str> {
    arguments
        .iter()
        .copied()
        .find(|argument| !argument.starts_with('-'))
}

/// Commands that write the tree, git state or both.
const MUTATORS: [&str; 22] = [
    "chmod", "chown", "chgrp", "cp", "dd", "install", "ln", "mkdir", "mv", "patch", "rm", "rmdir",
    "rsync", "scp", "shred", "tee", "touch", "truncate", "unlink", "unzip", "tar", "xargs",
];

/// Git subcommands that write state a reviewer may not write.
const GIT_MUTATORS: [&str; 26] = [
    "add",
    "am",
    "apply",
    "branch",
    "checkout",
    "cherry-pick",
    "clean",
    "commit",
    "config",
    "fetch",
    "gc",
    "init",
    "merge",
    "mv",
    "prune",
    "pull",
    "push",
    "rebase",
    "reset",
    "restore",
    "revert",
    "rm",
    "stash",
    "switch",
    "tag",
    "worktree",
];

/// One piece of the item's evidence: a command the reviewer reruns, or an
/// artifact it checks for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Obligation {
    /// An acceptance command, rerun by the reviewer.
    Command(Command),
    /// An artifact the item's evidence names, checked in the frozen tree.
    Artifact(Artifact),
}

impl Obligation {
    /// The obligation as the item wrote it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Command(command) => command.as_str(),
            Self::Artifact(artifact) => artifact.as_str(),
        }
    }
}

/// A repository-relative artifact path the item's evidence names.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Artifact(String);

impl Artifact {
    /// Read one artifact path.
    ///
    /// # Errors
    ///
    /// [`ReviewError::EmptyArtifact`] for an empty path and
    /// [`ReviewError::InvalidArtifact`] for one that is absolute, escapes with
    /// `..`, or contains a NUL.
    pub fn parse(path: &str) -> Result<Self, ReviewError> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(ReviewError::EmptyArtifact);
        }
        let reason = if trimmed.starts_with('/') {
            "an artifact is repository-relative, so it may not start with `/`"
        } else if !safe_path(trimmed) {
            "an artifact may not contain `.`, `..` or empty components, or a NUL"
        } else {
            return Ok(Self(trimmed.to_owned()));
        };
        Err(ReviewError::InvalidArtifact {
            path: path.to_owned(),
            reason,
        })
    }

    /// The path as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Artifact {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// What an item file promises a reviewer.
///
/// The file itself is read by the caller - the board's parser today - and this
/// type is the part of it a review acts on. A review never parses prose: the
/// obligations, the scope and the checklist arrive already structured, so a
/// reworded paragraph cannot quietly change what the loop checks.
///
/// The two halves that matter are [`Contract::scope`], the boundary the frozen
/// commit must stay inside, and [`Contract::obligations`], the evidence lines
/// the reviewer reruns. [`Contract::checks`] is the item's own review
/// checklist: every box is a question with a yes or no answer, and an unanswered
/// box is a blocking finding rather than a silent pass.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Contract {
    item: String,
    scope: Vec<Scope>,
    obligations: Vec<Obligation>,
    checks: Vec<String>,
}

impl Contract {
    /// Begin a contract for `item` with the scope patterns the item declares.
    ///
    /// # Errors
    ///
    /// [`ReviewError::EmptyItem`], [`ReviewError::ItemTooLong`],
    /// [`ReviewError::InvalidItem`], [`ReviewError::EmptyScope`] and
    /// [`ReviewError::InvalidScope`].
    pub fn new(
        item: &str,
        scope: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, ReviewError> {
        let item = item.trim();
        if item.is_empty() {
            return Err(ReviewError::EmptyItem);
        }
        if item.len() > ITEM_MAX {
            return Err(ReviewError::ItemTooLong {
                len: item.len(),
                max: ITEM_MAX,
            });
        }
        if !item
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            || item.starts_with(['.', '-'])
            || item.contains("..")
        {
            return Err(ReviewError::InvalidItem {
                item: item.to_owned(),
                reason: "an item name is ASCII letters, digits, `-`, `_` and `.`; it may not \
                         start with `.` or `-` or contain `..`",
            });
        }
        let scope: Vec<Scope> = scope
            .into_iter()
            .map(|pattern| Scope::parse(pattern.as_ref()))
            .collect::<Result<_, _>>()?;
        if scope.is_empty() {
            return Err(ReviewError::EmptyScope);
        }
        Ok(Self {
            item: item.to_owned(),
            scope,
            obligations: Vec::new(),
            checks: Vec::new(),
        })
    }

    /// Add one acceptance command.
    ///
    /// # Errors
    ///
    /// Every refusal [`Command::parse`] names.
    pub fn with_command(mut self, command: &str) -> Result<Self, ReviewError> {
        self.obligations
            .push(Obligation::Command(Command::parse(command)?));
        Ok(self)
    }

    /// Add one artifact the evidence names.
    ///
    /// # Errors
    ///
    /// Every refusal [`Artifact::parse`] names.
    pub fn with_artifact(mut self, path: &str) -> Result<Self, ReviewError> {
        self.obligations
            .push(Obligation::Artifact(Artifact::parse(path)?));
        Ok(self)
    }

    /// Add one review checklist box.
    ///
    /// # Errors
    ///
    /// [`ReviewError::EmptyCheck`] for a blank box.
    pub fn with_check(mut self, text: &str) -> Result<Self, ReviewError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ReviewError::EmptyCheck);
        }
        self.checks.push(text.to_owned());
        Ok(self)
    }

    /// The item's name.
    #[must_use]
    pub fn item(&self) -> &str {
        &self.item
    }

    /// The patterns the commit must stay inside.
    #[must_use]
    pub fn scope(&self) -> &[Scope] {
        &self.scope
    }

    /// The evidence lines the reviewer reruns or checks.
    #[must_use]
    pub fn obligations(&self) -> &[Obligation] {
        &self.obligations
    }

    /// The item's review checklist, in the order it was written.
    #[must_use]
    pub fn checks(&self) -> &[String] {
        &self.checks
    }

    /// The acceptance commands alone, in order.
    pub fn commands(&self) -> impl Iterator<Item = &Command> {
        self.obligations
            .iter()
            .filter_map(|obligation| match obligation {
                Obligation::Command(command) => Some(command),
                Obligation::Artifact(_) => None,
            })
    }

    /// Whether `path` is inside one of the contract's scope patterns.
    #[must_use]
    pub fn covers(&self, path: &str) -> bool {
        self.scope.iter().any(|scope| scope.covers(path))
    }
}

/// Which design record a review answers to.
///
/// The two are the `SPEC.md` sections the reviewer's contract comes from. A
/// closed enum rather than a path or a string, for the same reason
/// [`RoleId`] is one: a review that named a record this module
/// cannot check would be a review with an unenforced invariant.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum RecordId {
    /// `SPEC.md` section 10: roles and build method.
    Roles,
    /// `SPEC.md` section 11: the evidence contract.
    Evidence,
}

impl RecordId {
    /// Every record the loop knows.
    pub const ALL: [Self; 2] = [Self::Roles, Self::Evidence];

    /// The file the record lives in, as a finding names it.
    ///
    /// Owned rather than `&'static str` because the marker's name is formatted
    /// into the path, and a `const` cannot concatenate it.
    pub fn file(self) -> String {
        format!("{WORKSPACE_MARKER}/todo/SPEC.md")
    }

    /// The section, in the record's own words.
    pub const fn section(self) -> &'static str {
        match self {
            Self::Roles => "section 10",
            Self::Evidence => "section 11",
        }
    }

    /// The invariants of this record the loop checks mechanically.
    pub const fn invariants(self) -> &'static [Invariant] {
        match self {
            Self::Roles => &ROLE_INVARIANTS,
            Self::Evidence => &EVIDENCE_INVARIANTS,
        }
    }
}

impl fmt::Display for RecordId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SPEC.md {}", self.section())
    }
}

/// `SPEC.md` section 10, as the properties a review can check.
const ROLE_INVARIANTS: [Invariant; 2] =
    [Invariant::ReviewerCannotWrite, Invariant::ReviewerCannotAsk];

/// `SPEC.md` section 11, as the properties a review can check.
const EVIDENCE_INVARIANTS: [Invariant; 3] = [
    Invariant::EvidenceIsRerun,
    Invariant::MissingToolIsNotGreen,
    Invariant::EveryEvidenceLineRecorded,
];

/// One invariant of the design record, checked by the loop and attested by a
/// passing verdict.
///
/// The enum is closed and every variant is checked in `Review::attest`; a new
/// invariant without a check does not compile, which is the same argument
/// `crate::replen_roles::role::authority_of` makes about a fifth role.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Invariant {
    /// `SPEC.md` section 10: the reviewer never writes.
    ReviewerCannotWrite,
    /// `SPEC.md` section 10: the reviewer cannot ask the user.
    ReviewerCannotAsk,
    /// `SPEC.md` section 11: the reviewer reruns the evidence itself.
    EvidenceIsRerun,
    /// `SPEC.md` section 11: a missing tool is not green.
    MissingToolIsNotGreen,
    /// `SPEC.md` section 11: every evidence line is recorded.
    EveryEvidenceLineRecorded,
}

impl Invariant {
    /// The invariant in one line, as an attestation reads it.
    pub const fn statement(self) -> &'static str {
        match self {
            Self::ReviewerCannotWrite => {
                "the reviewer's grant is read-only, so a write is not a call it can make"
            }
            Self::ReviewerCannotAsk => {
                "the reviewer reports; the coordinator decides what is a question"
            }
            Self::EvidenceIsRerun => {
                "every acceptance command was handed to the checkout once, in order"
            }
            Self::MissingToolIsNotGreen => {
                "a command that did not run is a blocking finding, never a pass"
            }
            Self::EveryEvidenceLineRecorded => {
                "every evidence line is attested or has a blocking finding"
            }
        }
    }

    /// The finding rule a violated invariant reports.
    pub const fn rule(self) -> &'static str {
        match self {
            Self::ReviewerCannotWrite => "record.reviewer_cannot_write",
            Self::ReviewerCannotAsk => "record.reviewer_cannot_ask",
            Self::EvidenceIsRerun => "record.evidence_rerun",
            Self::MissingToolIsNotGreen => "record.missing_tool",
            Self::EveryEvidenceLineRecorded => "record.evidence_recorded",
        }
    }

    /// The record the invariant belongs to.
    pub const fn record(self) -> RecordId {
        match self {
            Self::ReviewerCannotWrite | Self::ReviewerCannotAsk => RecordId::Roles,
            Self::EvidenceIsRerun
            | Self::MissingToolIsNotGreen
            | Self::EveryEvidenceLineRecorded => RecordId::Evidence,
        }
    }
}

/// The design record a review answers to: one section or both.
///
/// Built from [`RecordId`] and nowhere else, so a review cannot be run against a
/// record this module does not know how to check.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Record {
    ids: Vec<RecordId>,
}

impl Record {
    /// The record of one section.
    #[must_use]
    pub fn of(id: RecordId) -> Self {
        Self { ids: vec![id] }
    }

    /// Both sections, in `SPEC.md` order.
    #[must_use]
    pub fn spec() -> Self {
        Self {
            ids: RecordId::ALL.to_vec(),
        }
    }

    /// The sections this record names, in order.
    #[must_use]
    pub fn ids(&self) -> &[RecordId] {
        &self.ids
    }

    /// Every invariant of the record, in section order.
    #[must_use]
    pub fn invariants(&self) -> Vec<Invariant> {
        self.ids
            .iter()
            .flat_map(|id| id.invariants().iter().copied())
            .collect()
    }
}

/// How serious a finding is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Severity {
    /// The item's own words refuse this. The item reopens.
    Blocking,
    /// A real improvement the item did not promise. It does not reopen.
    Advisory,
}

impl Severity {
    /// The word a verdict uses.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blocking => "blocking",
            Self::Advisory => "advisory",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Where a finding is: a file, a command or an artifact, and a line when the
/// defect has one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Location {
    file: String,
    line: Option<usize>,
}

impl Location {
    /// A finding about a whole artifact: a path, a command, a checklist box.
    #[must_use]
    pub fn at(file: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            line: None,
        }
    }

    /// A finding about one line. A line of zero means "the artifact as a whole",
    /// because a message can be wrong without a line being wrong.
    #[must_use]
    pub fn line(file: impl Into<String>, line: usize) -> Self {
        Self {
            file: file.into(),
            line: (line > 0).then_some(line),
        }
    }

    /// The file, command or artifact the finding names.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The line, when the defect has one.
    #[must_use]
    pub const fn number(&self) -> Option<usize> {
        self.line
    }
}

impl fmt::Display for Location {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(formatter, "{}:{line}", self.file),
            None => formatter.write_str(&self.file),
        }
    }
}

/// The rule a finding reports.
///
/// A closed set, because a finding a coordinator cannot group is a paragraph.
/// [`Rule::Judgement`] is the reviewer's own observation, and its detail is
/// where the reasoning goes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Rule {
    /// An acceptance command was not rerun.
    EvidenceMissing,
    /// An acceptance command exited non-zero.
    EvidenceExit,
    /// A review checklist box was not answered.
    ChecklistUnanswered,
    /// A review checklist box was answered no.
    ChecklistFailed,
    /// The commit changed a path the item's scope does not name.
    ScopeOutside,
    /// An artifact the evidence names is absent.
    ArtifactMissing,
    /// The commit message does not match the repository's format.
    CommitFormat,
    /// A design record invariant did not hold.
    RecordViolated,
    /// The reviewer's own observation, which the mechanical checks cannot make.
    Judgement,
    /// A check could not be made; a skip is not a pass.
    CheckSkipped,
}

impl Rule {
    /// The dotted name a coordinator groups by.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EvidenceMissing => "evidence.missing",
            Self::EvidenceExit => "evidence.exit",
            Self::ChecklistUnanswered => "checklist.unanswered",
            Self::ChecklistFailed => "checklist.failed",
            Self::ScopeOutside => "scope.outside",
            Self::ArtifactMissing => "artifact.missing",
            Self::CommitFormat => "commit.format",
            Self::RecordViolated => "record.violated",
            Self::Judgement => "review.judgement",
            Self::CheckSkipped => "check.skipped",
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One defect a review found, with the rule it breaks and the evidence for it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Finding {
    severity: Severity,
    rule: Rule,
    at: Location,
    evidence: String,
    detail: String,
}

impl Finding {
    /// A defect the item's own words refuse.
    #[must_use]
    pub fn blocking(
        rule: Rule,
        at: Location,
        evidence: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            severity: Severity::Blocking,
            rule,
            at,
            evidence: evidence.into(),
            detail: detail.into(),
        }
    }

    /// An improvement the item did not promise.
    #[must_use]
    pub fn advisory(
        rule: Rule,
        at: Location,
        evidence: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            severity: Severity::Advisory,
            rule,
            at,
            evidence: evidence.into(),
            detail: detail.into(),
        }
    }

    /// How serious the finding is.
    #[must_use]
    pub const fn severity(&self) -> Severity {
        self.severity
    }

    /// Whether the finding reopens the item.
    #[must_use]
    pub const fn is_blocking(&self) -> bool {
        matches!(self.severity, Severity::Blocking)
    }

    /// The rule the finding reports.
    #[must_use]
    pub const fn rule(&self) -> Rule {
        self.rule
    }

    /// Where the defect is.
    #[must_use]
    pub const fn at(&self) -> &Location {
        &self.at
    }

    /// The observation or artifact that shows the defect.
    #[must_use]
    pub fn evidence(&self) -> &str {
        &self.evidence
    }

    /// What is wrong, in the reviewer's words.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// The answer to one review checklist box.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Answer {
    /// The box is true of the commit.
    Yes,
    /// The box is false, and the detail is the finding.
    No {
        /// What the reviewer saw.
        detail: String,
    },
}

/// What a command did when the reviewer ran it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Observation {
    /// The command ran and exited with `code`.
    Exited {
        /// The exit status. Zero is a pass; any other code is a finding.
        code: i32,
    },
    /// The command did not run: a missing tool, a timeout, a spawn refusal.
    ///
    /// It is never a pass, whatever the reason says.
    NotRun {
        /// Why it did not run, in the words a finding will carry.
        reason: String,
    },
}

impl Observation {
    /// A completed run with `code`.
    #[must_use]
    pub const fn exited(code: i32) -> Self {
        Self::Exited { code }
    }

    /// A command that did not run.
    #[must_use]
    pub fn not_run(reason: impl Into<String>) -> Self {
        Self::NotRun {
            reason: reason.into(),
        }
    }

    /// Whether this observation is a pass.
    #[must_use]
    pub const fn passed(&self) -> bool {
        matches!(self, Self::Exited { code: 0 })
    }

    /// The exit code, when there was one.
    #[must_use]
    pub const fn code(&self) -> Option<i32> {
        match self {
            Self::Exited { code } => Some(*code),
            Self::NotRun { .. } => None,
        }
    }

    /// Why the command did not run, when it did not.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Exited { .. } => None,
            Self::NotRun { reason } => Some(reason),
        }
    }
}

/// The reviewer's own view of the frozen tree.
///
/// Implemented by the runtime: a git-backed checkout reads the diff and the
/// commit message and runs the acceptance commands in the frozen worktree. The
/// loop only asks; it never touches the filesystem itself, which is what makes
/// the loop deterministic and testable without a repository.
pub trait Checkout {
    /// Rerun one acceptance command.
    fn run(&self, command: &Command) -> Observation;

    /// Whether the artifact exists in the frozen tree.
    fn has_artifact(&self, path: &Artifact) -> bool;

    /// The paths the frozen commit changed, relative to the repository root.
    ///
    /// # Errors
    ///
    /// The reason the diff could not be read. A skip is not a pass.
    fn changed(&self) -> Result<Vec<String>, String>;

    /// The frozen commit's message, subject first.
    ///
    /// # Errors
    ///
    /// The reason the message could not be read.
    fn message(&self) -> Result<String, String>;
}

/// One thing a passing verdict can point at.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Attestation {
    /// An acceptance command the reviewer ran, and its exit code.
    Command {
        /// The command as the item wrote it.
        command: String,
        /// The exit code the reviewer observed.
        exit: i32,
    },
    /// An artifact the reviewer found.
    Artifact {
        /// The repository-relative path.
        path: String,
    },
    /// A design record invariant the review upheld.
    Invariant {
        /// The invariant.
        invariant: Invariant,
    },
}

impl Attestation {
    /// The command this attests, if it is one.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        match self {
            Self::Command { command, .. } => Some(command),
            Self::Artifact { .. } | Self::Invariant { .. } => None,
        }
    }

    /// The exit code this attests, if it is a command.
    #[must_use]
    pub const fn exit(&self) -> Option<i32> {
        match self {
            Self::Command { exit, .. } => Some(*exit),
            Self::Artifact { .. } | Self::Invariant { .. } => None,
        }
    }

    /// The artifact this attests, if it is one.
    #[must_use]
    pub fn artifact(&self) -> Option<&str> {
        match self {
            Self::Artifact { path } => Some(path),
            Self::Command { .. } | Self::Invariant { .. } => None,
        }
    }

    /// The invariant this attests, if it is one.
    #[must_use]
    pub const fn invariant(&self) -> Option<Invariant> {
        match self {
            Self::Invariant { invariant } => Some(*invariant),
            Self::Command { .. } | Self::Artifact { .. } => None,
        }
    }
}

/// A review that has been conducted: every check has run, and the verdict is
/// the next call.
///
/// The type exists so [`Review::conduct`] cannot run twice and a verdict cannot
/// be taken before the checks. [`Reviewed::verdict`] consumes it.
#[derive(Debug)]
pub struct Reviewed {
    review: Review,
}

impl Reviewed {
    /// The findings so far, before the verdict's invariant attestations.
    #[must_use]
    pub fn findings(&self) -> &[Finding] {
        &self.review.findings
    }

    /// The verdict: pass with attestations, or fail with the blocking findings.
    #[must_use]
    pub fn verdict(mut self) -> Verdict {
        self.review.attest();
        let Review {
            findings,
            attestations,
            ..
        } = self.review;
        let mut blocking = Vec::new();
        let mut advisory = Vec::new();
        for finding in findings {
            if finding.is_blocking() {
                blocking.push(finding);
            } else {
                advisory.push(finding);
            }
        }
        if blocking.is_empty() {
            Verdict::Pass {
                attestations,
                advisory,
            }
        } else {
            Verdict::Fail {
                blocking,
                advisory,
                attestations,
            }
        }
    }

    /// Project the verdict and its attestations into the reviewer's output
    /// schema and the run record.
    ///
    /// The value is built from the typed verdict - the word, every finding with
    /// its rule and location, and one entry per attestation - and validated
    /// against the reviewer's schema before the [`ReviewRecord`] exists. The
    /// summary is derived from what the loop proved, because a mechanical
    /// review has no prose of its own; a model's answer carries its own summary
    /// and is checked by [`Role::validate_output`] directly.
    ///
    /// # Errors
    ///
    /// [`SchemaError`] naming the first value this projection produced that the
    /// reviewer's schema refuses. That cannot happen while the schema and this
    /// projection agree, and `reviewer_projection_reaches_the_output_schema` is
    /// what keeps them agreeing.
    pub fn record(self) -> Result<ReviewRecord, SchemaError> {
        let role = self.review.role.clone();
        let role_record = role.record();
        let commit = self.review.commit.clone();
        let verdict = self.verdict();
        let value = projection(&verdict);
        let proof = role.validate_output(&value)?;
        Ok(ReviewRecord {
            proof,
            role: role_record,
            commit,
            verdict,
        })
    }
}

/// What a review concluded.
///
/// The variant is the verdict: `Pass` exists only when the blocking list is
/// empty, so "only blocking findings reopen an item" is not a rule the caller is
/// asked to apply. `Fail` names every blocking finding and keeps the advisory
/// ones beside it; an advisory finding is never the reason for the variant, and
/// a pass that carries advisory findings is still a pass.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// Nothing blocking: the item may go to the coordinator for a merge.
    Pass {
        /// Every command the reviewer ran, every artifact it found, and every
        /// invariant it upheld.
        attestations: Vec<Attestation>,
        /// Real improvements the item did not promise.
        advisory: Vec<Finding>,
    },
    /// At least one blocking finding: the item reopens.
    Fail {
        /// The findings that reopen it.
        blocking: Vec<Finding>,
        /// The advisory findings, kept for the next round.
        advisory: Vec<Finding>,
        /// The evidence the reviewer did collect.
        attestations: Vec<Attestation>,
    },
}

impl Verdict {
    /// Whether the verdict is a pass.
    #[must_use]
    pub const fn passed(&self) -> bool {
        matches!(self, Self::Pass { .. })
    }

    /// The word the board and the reviewer's schema use: `pass` or `fail`.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Pass { .. } => "pass",
            Self::Fail { .. } => "fail",
        }
    }

    /// The blocking findings.
    #[must_use]
    pub fn blocking(&self) -> &[Finding] {
        match self {
            Self::Pass { .. } => &[],
            Self::Fail { blocking, .. } => blocking,
        }
    }

    /// The advisory findings.
    #[must_use]
    pub fn advisory(&self) -> &[Finding] {
        match self {
            Self::Pass { advisory, .. } | Self::Fail { advisory, .. } => advisory,
        }
    }

    /// The attestations collected, whether or not the verdict passed.
    #[must_use]
    pub fn attestations(&self) -> &[Attestation] {
        match self {
            Self::Pass { attestations, .. } | Self::Fail { attestations, .. } => attestations,
        }
    }

    /// Every acceptance command the reviewer ran, with its exit code.
    pub fn commands(&self) -> impl Iterator<Item = (&str, i32)> {
        self.attestations()
            .iter()
            .filter_map(|attestation| match attestation {
                Attestation::Command { command, exit } => Some((command.as_str(), *exit)),
                Attestation::Artifact { .. } | Attestation::Invariant { .. } => None,
            })
    }
}

/// The value an event store writes for one review: the role it ran under, the
/// frozen commit, and the verdict projected into the reviewer's schema.
///
/// Built by [`Reviewed::record`] and nowhere else. A record that exists has an
/// answer the reviewer's own schema accepted and a [`RoleRecord`] with the
/// prompt version and fingerprint a replay needs, so the event log cannot carry
/// a verdict nobody checked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReviewRecord {
    proof: Validated,
    role: RoleRecord,
    commit: Commit,
    verdict: Verdict,
}

impl ReviewRecord {
    /// The reviewer's answer, as the JSON its schema checked.
    #[must_use]
    pub fn value(&self) -> &Value {
        self.proof.value()
    }

    /// The role record: prompt file, version and fingerprint, the invocation,
    /// and the absent write scope of a read-only role.
    #[must_use]
    pub fn role(&self) -> &RoleRecord {
        &self.role
    }

    /// The frozen commit the review was run against.
    #[must_use]
    pub const fn commit(&self) -> &Commit {
        &self.commit
    }

    /// The verdict the projection came from.
    #[must_use]
    pub const fn verdict(&self) -> &Verdict {
        &self.verdict
    }

    /// Every attestation, in the order the loop collected it.
    #[must_use]
    pub fn attestations(&self) -> &[Attestation] {
        self.verdict.attestations()
    }

    /// The run record as one JSON value: the role record, the frozen commit and
    /// the checked answer.
    ///
    /// # Errors
    ///
    /// [`serde_json::Error`] when the role record cannot be encoded. Its fields
    /// are a role name, strings and a bool, so the error is the API's rather
    /// than a state this crate reaches; a caller is told instead of being
    /// handed a null.
    pub fn to_value(&self) -> Result<Value, serde_json::Error> {
        let role = serde_json::to_value(&self.role)?;
        Ok(json!({
            "role": role,
            "commit": self.commit.as_str(),
            "output": self.proof.value(),
        }))
    }
}

/// The reviewer's answer, built from the typed verdict.
///
/// The keys are the reviewer schema's, and the test `reviewer_projection_...`
/// validates this value against that schema rather than trusting this function
/// to agree with it.
fn projection(verdict: &Verdict) -> Value {
    let findings: Vec<Value> = verdict
        .blocking()
        .iter()
        .chain(verdict.advisory().iter())
        .map(|finding| {
            json!({
                "blocking": finding.is_blocking(),
                "rule": finding.rule().as_str(),
                "where": finding.at().to_string(),
                "detail": finding.detail(),
            })
        })
        .collect();
    let attestations: Vec<Value> = verdict
        .attestations()
        .iter()
        .map(|attestation| match attestation {
            Attestation::Command { command, exit } => {
                json!({ "command": command, "exit": exit })
            }
            Attestation::Artifact { path } => json!({ "artifact": path }),
            Attestation::Invariant { invariant } => json!({ "invariant": invariant.rule() }),
        })
        .collect();
    json!({
        "verdict": verdict.word(),
        "findings": findings,
        "summary": projected_summary(verdict),
        "attestations": attestations,
    })
}

/// One sentence a coordinator can act on, derived from what the loop proved.
fn projected_summary(verdict: &Verdict) -> String {
    let attestations = verdict.attestations().len();
    match verdict {
        Verdict::Pass { advisory, .. } => {
            let commands = verdict.commands().count();
            let mut summary = format!(
                "pass: {commands} acceptance commands rerun and {attestations} attestations \
                 recorded"
            );
            if !advisory.is_empty() {
                let rules: BTreeSet<&str> = advisory
                    .iter()
                    .map(|finding| finding.rule().as_str())
                    .collect();
                let rules: Vec<&str> = rules.into_iter().collect();
                let _ = write!(
                    summary,
                    ", with {} advisory findings ({})",
                    advisory.len(),
                    rules.join(", ")
                );
            }
            summary
        }
        Verdict::Fail { blocking, .. } => {
            let rules: BTreeSet<&str> = blocking
                .iter()
                .map(|finding| finding.rule().as_str())
                .collect();
            let rules: Vec<&str> = rules.into_iter().collect();
            format!(
                "fail: {} blocking findings ({}), {attestations} attestations recorded",
                blocking.len(),
                rules.join(", ")
            )
        }
    }
}

/// A reviewer run in progress.
///
/// Built by [`Review::begin`], which constructs the reviewer role itself and
/// refuses anything but a read-only grant. The lifecycle is deliberately narrow:
/// answer the checklist, add the findings a model saw, conduct the mechanical
/// checks once, take the verdict. There is no method that writes, merges,
/// transitions an item or reads an implementer's report.
#[derive(Debug)]
pub struct Review {
    role: Role,
    contract: Contract,
    commit: Commit,
    record: Record,
    findings: Vec<Finding>,
    answers: Vec<Option<Answer>>,
    attestations: Vec<Attestation>,
    ran: Vec<Command>,
    unrun: Vec<Command>,
    settled: usize,
}

impl Review {
    /// Begin a review of `commit` against `contract` under `record`.
    ///
    /// # Errors
    ///
    /// [`ReviewError::Role`] when this crate's own reviewer definition cannot
    /// be built, and [`ReviewError::RoleNotReadOnly`] if the reviewer's
    /// authority is ever changed to a writing one. The second cannot fire
    /// today; it is the assertion that the loop is a read-only thing to run.
    pub fn begin(contract: Contract, commit: Commit, record: Record) -> Result<Self, ReviewError> {
        let role = Role::of(RoleId::Reviewer)?;
        if !matches!(role.authority(), Authority::ReadOnly(_)) {
            return Err(ReviewError::RoleNotReadOnly);
        }
        let answers = vec![None; contract.checks().len()];
        Ok(Self {
            role,
            contract,
            commit,
            record,
            findings: Vec::new(),
            answers,
            attestations: Vec::new(),
            ran: Vec::new(),
            unrun: Vec::new(),
            settled: 0,
        })
    }

    /// The contract the review is judged against.
    #[must_use]
    pub const fn contract(&self) -> &Contract {
        &self.contract
    }

    /// The frozen commit.
    #[must_use]
    pub const fn commit(&self) -> &Commit {
        &self.commit
    }

    /// The record the review answers to.
    #[must_use]
    pub const fn record(&self) -> &Record {
        &self.record
    }

    /// What a run record says about the role that ran.
    #[must_use]
    pub fn role_record(&self) -> RoleRecord {
        self.role.record()
    }

    /// The one door a tool call comes through, exactly as [`Role::admit`]
    /// returns it.
    ///
    /// # Errors
    ///
    /// [`Refusal::ReadOnly`] for every write, and [`Refusal`] for a read or a
    /// run the reviewer's grant does not hold.
    pub fn admit(&self, name: &str) -> Result<Admitted, Refusal> {
        self.role.admit(name)
    }

    /// Record the reviewer's answer to one checklist box, by index.
    ///
    /// # Errors
    ///
    /// [`ReviewError::UnknownCheck`] for an index the item does not declare, and
    /// [`ReviewError::AlreadyAnswered`] for a second answer to one box.
    pub fn answer(&mut self, index: usize, answer: Answer) -> Result<(), ReviewError> {
        let Some(slot) = self.answers.get_mut(index) else {
            return Err(ReviewError::UnknownCheck {
                index,
                count: self.answers.len(),
            });
        };
        if slot.is_some() {
            return Err(ReviewError::AlreadyAnswered { index });
        }
        *slot = Some(answer);
        Ok(())
    }

    /// Add a finding the mechanical checks cannot make.
    ///
    /// A model's blocking finding reopens the item exactly like a mechanical one;
    /// an advisory one never does. The loop does not judge the judgement, but it
    /// holds every finding to the item's checklist: one that names no artifact or
    /// shows no evidence is replaced by a blocking finding that says so, because
    /// "findings name a rule and an artifact" is a property of the verdict and
    /// not a request to the model.
    pub fn finding(&mut self, finding: Finding) {
        if finding.evidence.trim().is_empty() || finding.at.file.trim().is_empty() {
            self.findings.push(Finding::blocking(
                Rule::Judgement,
                Location::at(format!("{}#finding", self.contract.item())),
                "a finding named no artifact or no evidence",
                "the reviewer reported a finding that cannot be located; it is kept as blocking",
            ));
            return;
        }
        self.findings.push(finding);
    }

    /// Run every check, rerunning the contract's acceptance commands through
    /// `checkout`.
    ///
    /// The commands are handed over one at a time, in the order the item wrote
    /// them. A command that exits non-zero is `evidence.exit`; one that did not
    /// run is `evidence.missing`; either way the recheck is recorded, so a failed
    /// command is not silently skipped. This is the only method that takes a
    /// [`Checkout`], and it takes nothing else: an implementer's report has no
    /// way in.
    #[must_use]
    pub fn conduct(mut self, checkout: &impl Checkout) -> Reviewed {
        self.check_evidence(checkout);
        self.check_checklist();
        self.check_scope(checkout);
        self.check_commit_message(checkout);
        Reviewed { review: self }
    }

    /// Rerun the evidence lines, or check the artifact each one names.
    fn check_evidence(&mut self, checkout: &impl Checkout) {
        let obligations = self.contract.obligations().to_vec();
        for obligation in obligations {
            match obligation {
                Obligation::Command(command) => {
                    self.ran.push(command.clone());
                    match checkout.run(&command) {
                        Observation::Exited { code: 0 } => {
                            self.attestations.push(Attestation::Command {
                                command: command.as_str().to_owned(),
                                exit: 0,
                            });
                        }
                        Observation::Exited { code } => {
                            self.findings.push(Finding::blocking(
                                Rule::EvidenceExit,
                                Location::at(command.as_str()),
                                format!("exit {code}"),
                                format!(
                                    "the acceptance command exited {code}, and the item's \
                                     evidence says it passes"
                                ),
                            ));
                        }
                        Observation::NotRun { reason } => {
                            self.unrun.push(command.clone());
                            self.findings.push(Finding::blocking(
                                Rule::EvidenceMissing,
                                Location::at(command.as_str()),
                                reason,
                                "the acceptance command was not rerun; a skip is not a pass",
                            ));
                        }
                    }
                }
                Obligation::Artifact(artifact) => {
                    if checkout.has_artifact(&artifact) {
                        self.attestations.push(Attestation::Artifact {
                            path: artifact.as_str().to_owned(),
                        });
                    } else {
                        self.findings.push(Finding::blocking(
                            Rule::ArtifactMissing,
                            Location::at(artifact.as_str()),
                            "the artifact is absent from the frozen tree",
                            "the item's evidence names this artifact and it does not exist",
                        ));
                    }
                }
            }
            self.settled += 1;
        }
    }

    /// Every checklist box needs a yes or a no; silence is a blocking finding.
    fn check_checklist(&mut self) {
        for (index, check) in self.contract.checks().iter().enumerate() {
            let at = Location::at(format!("{}#checklist-{}", self.contract.item(), index + 1));
            match self.answers.get(index).and_then(Option::as_ref) {
                Some(Answer::Yes) => {}
                Some(Answer::No { detail }) => {
                    let detail = if detail.trim().is_empty() {
                        "the box was answered no without a reason"
                    } else {
                        detail
                    };
                    self.findings.push(Finding::blocking(
                        Rule::ChecklistFailed,
                        at,
                        format!("the box `{check}` was answered no"),
                        detail,
                    ));
                }
                None => {
                    self.findings.push(Finding::blocking(
                        Rule::ChecklistUnanswered,
                        at,
                        format!("the box `{check}` has no answer"),
                        "the reviewer did not answer this box; an unanswered box is not a yes",
                    ));
                }
            }
        }
    }

    /// The commit may not leave the item's scope.
    fn check_scope(&mut self, checkout: &impl Checkout) {
        let changed = match checkout.changed() {
            Ok(changed) => changed,
            Err(reason) => {
                self.findings.push(Finding::blocking(
                    Rule::CheckSkipped,
                    Location::at(format!("commit:{}", self.commit.short())),
                    reason,
                    "the frozen commit's diff could not be read, so its scope was not checked",
                ));
                return;
            }
        };
        for path in changed {
            if !self.contract.covers(&path) {
                self.findings.push(Finding::blocking(
                    Rule::ScopeOutside,
                    Location::at(path),
                    "the frozen commit changes this path",
                    "the item's scope does not name this path",
                ));
            }
        }
    }

    /// The commit message must match the repository's format.
    fn check_commit_message(&mut self, checkout: &impl Checkout) {
        let where_ = format!("commit:{}", self.commit.short());
        let message = match checkout.message() {
            Ok(message) => message,
            Err(reason) => {
                self.findings.push(Finding::blocking(
                    Rule::CheckSkipped,
                    Location::at(where_),
                    reason,
                    "the commit message could not be read, so its format was not checked",
                ));
                return;
            }
        };
        for problem in message_problems(&message) {
            self.findings.push(Finding::blocking(
                Rule::CommitFormat,
                Location::line(where_.clone(), problem.line),
                format!("line {} of the frozen commit's message", problem.line),
                problem.detail,
            ));
        }
    }

    /// Check each invariant of the record, and attest the ones that hold.
    ///
    /// A violation is a blocking finding. Every invariant is checkable from the
    /// review's own state, which is what lets it be attested rather than
    /// asserted: an invariant this module stopped checking would show up as an
    /// `Attestation::Invariant` without a witness, and the test pins the list.
    fn attest(&mut self) {
        let invariants = self.record.invariants();
        for invariant in invariants {
            if self.holds(invariant) {
                self.attestations.push(Attestation::Invariant { invariant });
            } else {
                let record = invariant.record();
                self.findings.push(Finding::blocking(
                    Rule::RecordViolated,
                    Location::at(record.file()),
                    invariant.statement(),
                    format!("the review violated `{}` from {record}", invariant.rule()),
                ));
            }
        }
    }

    /// Whether `invariant` held for this review.
    fn holds(&self, invariant: Invariant) -> bool {
        match invariant {
            Invariant::ReviewerCannotWrite => {
                matches!(self.role.authority(), Authority::ReadOnly(_))
            }
            Invariant::ReviewerCannotAsk => !self.role.asks_user(),
            Invariant::EvidenceIsRerun => {
                let declared: Vec<&Command> = self.contract.commands().collect();
                declared.len() == self.ran.len()
                    && declared
                        .iter()
                        .zip(self.ran.iter())
                        .all(|(declared, ran)| *declared == ran)
            }
            Invariant::MissingToolIsNotGreen => self.unrun.iter().all(|command| {
                self.findings.iter().any(|finding| {
                    finding.is_blocking()
                        && finding.rule() == Rule::EvidenceMissing
                        && finding.at().file() == command.as_str()
                })
            }),
            Invariant::EveryEvidenceLineRecorded => {
                self.settled == self.contract.obligations().len()
            }
        }
    }
}

/// One reason a commit message is refused, and the line it is on.
struct Problem {
    line: usize,
    detail: String,
}

/// Every reason `message` is not a commit message this repository accepts.
///
/// The rules are `scripts/check-commit-msg`'s, and the type list and the
/// non-imperative list are pinned to that script by a test. The divergence is
/// deliberate and small: the script reads `git commit`'s editor buffer and
/// strips comment and scissors lines, while a review reads the committed
/// message, where a `#` line is content and not template noise.
fn message_problems(message: &str) -> Vec<Problem> {
    let mut lines: Vec<&str> = message.lines().collect();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let Some(subject) = lines.first().copied() else {
        return vec![Problem {
            line: 1,
            detail: String::from("the commit message is empty"),
        }];
    };
    if subject.trim().is_empty() {
        return vec![Problem {
            line: 1,
            detail: String::from("the first line is blank"),
        }];
    }
    let (mut problems, readable) = subject_problems(subject);
    if readable {
        problems.extend(body_problems(&lines));
    }
    problems
}

/// The subject's problems, and whether the rest of the message can be read.
///
/// The second value is false when the subject is not
/// `type(scope): description` at all: the body rules then have no meaning and
/// the caller returns exactly what the subject earned.
fn subject_problems(subject: &str) -> (Vec<Problem>, bool) {
    let mut problems = Vec::new();
    let mut push = |line: usize, detail: &str| {
        problems.push(Problem {
            line,
            detail: detail.to_owned(),
        });
    };
    if subject.chars().count() > SUBJECT_MAX {
        push(
            1,
            &format!(
                "the subject is {} characters, over {SUBJECT_MAX}",
                subject.chars().count()
            ),
        );
    }
    if subject.ends_with('.') {
        push(1, "the subject ends with a period");
    }
    let Some((head, description)) = subject.split_once(": ") else {
        push(
            1,
            "the subject is not `type(scope): description` or `type: description`",
        );
        return (problems, false);
    };
    let (kind, scope) = match head.split_once('(') {
        Some((kind, scope)) => {
            let Some(scope) = scope.strip_suffix(')') else {
                push(1, &format!("the scope `{scope}` is not closed with `)`"));
                return (problems, false);
            };
            (kind, Some(scope))
        }
        None => (head, None),
    };
    if !TYPES.contains(&kind) {
        push(
            1,
            &format!("the type `{kind}` is not one of {}", TYPES.join(", ")),
        );
    }
    if let Some(scope) = scope
        && (scope.is_empty()
            || !scope
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            || !scope
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
    {
        push(1, "the scope is not lowercase letters, digits or hyphens");
    }
    if description.is_empty() {
        push(1, "the description is empty");
    } else {
        if description != description.trim() {
            push(1, "the description has leading or trailing space");
        }
        if description.chars().next().is_some_and(char::is_uppercase) {
            push(1, "the description starts with a capital letter");
        }
        if description.ends_with('.') {
            push(1, "the description ends with a period");
        }
        let lowered = description.to_lowercase();
        if let Some(start) = NON_IMPERATIVE_STARTS
            .iter()
            .find(|start| lowered.starts_with(**start))
        {
            push(
                1,
                &format!("the description starts with `{start}`, which is not imperative"),
            );
        }
    }
    (problems, true)
}

/// The body's problems: the blank separator and the line budget.
fn body_problems(lines: &[&str]) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut push = |line: usize, detail: &str| {
        problems.push(Problem {
            line,
            detail: detail.to_owned(),
        });
    };
    if let Some(second) = lines.get(1) {
        if !second.trim().is_empty() {
            push(
                2,
                "the body must be separated from the subject by a blank line",
            );
        }
        for (offset, line) in lines.iter().enumerate().skip(2) {
            if line.chars().count() > BODY_MAX {
                push(
                    offset + 1,
                    &format!(
                        "line {} is {} characters, over {BODY_MAX}",
                        offset + 1,
                        line.chars().count()
                    ),
                );
            }
        }
    }
    problems
}

/// Why a review could not begin, or a contract could not be read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReviewError {
    /// This crate's own reviewer definition could not be built.
    Role(RoleError),
    /// The reviewer's authority was not read-only, which this loop refuses to
    /// run under.
    RoleNotReadOnly,
    /// A contract with no item name.
    EmptyItem,
    /// An item name over `ITEM_MAX`.
    ItemTooLong {
        /// The length that was offered.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// An item name that is not a safe lane component.
    InvalidItem {
        /// The name that was offered.
        item: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A contract with no scope pattern, which would call every path in scope.
    EmptyScope,
    /// A scope pattern this module cannot check.
    InvalidScope {
        /// The pattern that was offered.
        scope: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// An acceptance command that is blank.
    EmptyCommand,
    /// An acceptance command over [`Command::MAX_LEN`].
    CommandTooLong {
        /// The length that was offered.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// A command with a newline or a NUL.
    InvalidCommand {
        /// The command that was offered.
        command: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A command that looks like a mutation and may not be rerun.
    MutatingCommand {
        /// The command that was offered.
        command: String,
        /// The shape it has.
        verb: &'static str,
    },
    /// An artifact path that is blank.
    EmptyArtifact,
    /// An artifact path that is not repository-relative.
    InvalidArtifact {
        /// The path that was offered.
        path: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A blank review checklist box.
    EmptyCheck,
    /// An answer to a box the item does not declare.
    UnknownCheck {
        /// The index that was offered.
        index: usize,
        /// The number of boxes the item declares.
        count: usize,
    },
    /// A second answer to one box.
    AlreadyAnswered {
        /// The index that was answered twice.
        index: usize,
    },
    /// A commit id that is not a full lowercase hexadecimal id.
    InvalidCommit {
        /// The text that was offered.
        commit: String,
        /// What is wrong with it.
        reason: &'static str,
    },
}

impl ReviewError {
    /// The dotted name a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Role(_) => "review.role",
            Self::RoleNotReadOnly => "review.role_not_read_only",
            Self::EmptyItem | Self::ItemTooLong { .. } | Self::InvalidItem { .. } => "review.item",
            Self::EmptyScope | Self::InvalidScope { .. } => "review.scope",
            Self::EmptyCommand
            | Self::CommandTooLong { .. }
            | Self::InvalidCommand { .. }
            | Self::MutatingCommand { .. } => "review.command",
            Self::EmptyArtifact | Self::InvalidArtifact { .. } => "review.artifact",
            Self::EmptyCheck => "review.check",
            Self::UnknownCheck { .. } | Self::AlreadyAnswered { .. } => "review.answer",
            Self::InvalidCommit { .. } => "review.commit",
        }
    }
}

impl fmt::Display for ReviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Role(error) => write!(formatter, "the reviewer role did not load: {error}"),
            Self::RoleNotReadOnly => {
                formatter.write_str("the reviewer role holds a writing grant; a review cannot run")
            }
            Self::EmptyItem => formatter.write_str("an item contract needs an item name"),
            Self::ItemTooLong { len, max } => {
                write!(formatter, "the item name is {len} bytes, over {max}")
            }
            Self::InvalidItem { item, reason } => write!(formatter, "`{item}`: {reason}"),
            Self::EmptyScope => formatter.write_str("a contract needs at least one scope pattern"),
            Self::InvalidScope { scope, reason } => write!(formatter, "`{scope}`: {reason}"),
            Self::EmptyCommand => formatter.write_str("an acceptance command is empty"),
            Self::CommandTooLong { len, max } => {
                write!(formatter, "the command is {len} bytes, over {max}")
            }
            Self::InvalidCommand { command, reason } => {
                write!(formatter, "`{command}`: {reason}")
            }
            Self::MutatingCommand { command, verb } => write!(
                formatter,
                "`{command}` is refused before it runs: it is {verb}; the reviewer cannot run a \
                 mutating command"
            ),
            Self::EmptyArtifact => formatter.write_str("an evidence artifact path is empty"),
            Self::InvalidArtifact { path, reason } => write!(formatter, "`{path}`: {reason}"),
            Self::EmptyCheck => formatter.write_str("a review checklist box is empty"),
            Self::UnknownCheck { index, count } => write!(
                formatter,
                "checklist box {index} does not exist; the item declares {count}"
            ),
            Self::AlreadyAnswered { index } => {
                write!(formatter, "checklist box {index} already has an answer")
            }
            Self::InvalidCommit { commit, reason } => write!(formatter, "`{commit}`: {reason}"),
        }
    }
}

impl std::error::Error for ReviewError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Role(error) => Some(error),
            _ => None,
        }
    }
}

impl From<RoleError> for ReviewError {
    fn from(error: RoleError) -> Self {
        Self::Role(error)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    use super::{
        Answer, Artifact, Attestation, Checkout, Command, Commit, Contract, Finding, Invariant,
        Location, Observation, Record, RecordId, Review, ReviewError, Rule, Scope, Severity,
        Verdict,
    };
    use crate::replen_roles::capability::WriteCapability;
    use crate::replen_roles::grant::Refusal;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// A full SHA-1, which is what a frozen commit is.
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    /// The message every test starts from: a well-formed one.
    const GOOD_MESSAGE: &str = "feat(roles): add the reviewer loop\n\n\
                                A frozen commit, a contract and a record go in; a verdict comes \
                                out.\n";

    fn commit() -> Result<Commit, ReviewError> {
        Commit::parse(SHA)
    }

    /// The reviewer's contract for this item, as its file declares it.
    fn contract() -> Result<Contract, ReviewError> {
        Contract::new(
            "A6.7",
            [
                "crates/replen-roles/src/reviewer*.rs",
                "crates/replen-roles/src/lib.rs",
            ],
        )?
        .with_command("cargo test -p replen-roles --locked -- reviewer_")?
        .with_command("cargo test -p replen-roles --locked -- reviewer_cannot_write")?
        .with_check("Findings name a rule and an artifact.")?
        .with_check("The reviewer reran the commands.")?
        .with_check("No advisory finding blocks a merge.")
    }

    /// The same contract with every checklist box answered yes.
    fn answered(mut review: Review) -> Result<Review, ReviewError> {
        for index in 0..review.contract().checks().len() {
            review.answer(index, Answer::Yes)?;
        }
        Ok(review)
    }

    /// A checkout that answers from a table instead of a repository.
    #[derive(Default)]
    struct Fake {
        runs: RefCell<Vec<String>>,
        results: BTreeMap<String, Observation>,
        artifacts: BTreeSet<String>,
        changes: Vec<String>,
        message: Option<Result<String, String>>,
        diff: Option<Result<Vec<String>, String>>,
    }

    impl Fake {
        fn with_result(mut self, command: &str, observation: Observation) -> Self {
            self.results.insert(command.to_owned(), observation);
            self
        }

        fn with_changes(mut self, changes: &[&str]) -> Self {
            self.changes = changes.iter().map(|path| (*path).to_owned()).collect();
            self
        }

        fn with_artifact(mut self, path: &str) -> Self {
            self.artifacts.insert(path.to_owned());
            self
        }

        fn with_message(mut self, message: &str) -> Self {
            self.message = Some(Ok(message.to_owned()));
            self
        }

        fn with_message_error(mut self, reason: &str) -> Self {
            self.message = Some(Err(reason.to_owned()));
            self
        }

        fn with_diff_error(mut self, reason: &str) -> Self {
            self.diff = Some(Err(reason.to_owned()));
            self
        }
    }

    impl Checkout for Fake {
        fn run(&self, command: &Command) -> Observation {
            self.runs.borrow_mut().push(command.as_str().to_owned());
            self.results
                .get(command.as_str())
                .cloned()
                .unwrap_or(Observation::exited(0))
        }

        fn has_artifact(&self, path: &Artifact) -> bool {
            self.artifacts.contains(path.as_str())
        }

        fn changed(&self) -> Result<Vec<String>, String> {
            self.diff
                .as_ref()
                .map_or_else(|| Ok(self.changes.clone()), Clone::clone)
        }

        fn message(&self) -> Result<String, String> {
            self.message
                .as_ref()
                .map_or_else(|| Ok(GOOD_MESSAGE.to_owned()), Clone::clone)
        }
    }

    /// A passing review of the item's contract.
    fn passing(fake: &Fake) -> Result<Verdict, Box<dyn std::error::Error>> {
        let review = answered(Review::begin(contract()?, commit()?, Record::spec())?)?;
        Ok(review.conduct(fake).verdict())
    }

    #[test]
    fn reviewer_reruns_every_acceptance_command() -> Fallible {
        let fake = Fake::default();
        let verdict = passing(&fake)?;
        assert!(verdict.passed(), "{verdict:?}");
        let borrowed = fake.runs.borrow();
        let ran: Vec<&str> = borrowed.iter().map(String::as_str).collect();
        assert_eq!(
            ran,
            vec![
                "cargo test -p replen-roles --locked -- reviewer_",
                "cargo test -p replen-roles --locked -- reviewer_cannot_write",
            ],
            "the loop did not rerun the contract's commands, in order"
        );
        // The pass lists every command it ran, with the exit code it observed.
        let commands: Vec<(&str, i32)> = verdict.commands().collect();
        assert_eq!(
            commands,
            vec![
                ("cargo test -p replen-roles --locked -- reviewer_", 0),
                (
                    "cargo test -p replen-roles --locked -- reviewer_cannot_write",
                    0
                ),
            ]
        );
        // And the record's rerun invariant is attested.
        assert!(
            verdict
                .attestations()
                .iter()
                .any(|attestation| attestation.invariant() == Some(Invariant::EvidenceIsRerun))
        );
        Ok(())
    }

    #[test]
    fn reviewer_missing_evidence_line_is_blocking() -> Fallible {
        let first = "cargo test -p replen-roles --locked -- reviewer_";
        let fake = Fake::default().with_result(first, Observation::not_run("the tool is missing"));
        let verdict = passing(&fake)?;
        assert!(!verdict.passed());
        assert_eq!(verdict.word(), "fail");
        let missing: Vec<&Finding> = verdict
            .blocking()
            .iter()
            .filter(|finding| finding.rule() == Rule::EvidenceMissing)
            .collect();
        assert_eq!(missing.len(), 1, "{verdict:?}");
        assert_eq!(missing[0].at().file(), first);
        assert!(missing[0].evidence().contains("the tool is missing"));
        assert!(missing[0].is_blocking());
        // The command that did run is still attested; the missing one is not.
        let commands: Vec<(&str, i32)> = verdict.commands().collect();
        assert_eq!(commands.len(), 1);
        assert_eq!(
            commands[0].0,
            "cargo test -p replen-roles --locked -- reviewer_cannot_write"
        );
        // And the missing-tool invariant notices that the finding is there.
        assert!(
            verdict.attestations().iter().any(
                |attestation| attestation.invariant() == Some(Invariant::MissingToolIsNotGreen)
            )
        );
        Ok(())
    }

    #[test]
    fn reviewer_cannot_write() -> Fallible {
        let review = Review::begin(contract()?, commit()?, Record::spec())?;
        for capability in WriteCapability::ALL {
            let refusal = review.admit(capability.name());
            assert!(
                matches!(refusal, Err(Refusal::ReadOnly { .. })),
                "the reviewer accepted {}: {refusal:?}",
                capability.name()
            );
        }
        // The grant type is the boundary: read-only, no write set, no scope.
        assert_eq!(review.contract().scope().len(), 2);
        let record = review.role_record();
        assert_eq!(record.role, crate::replen_roles::RoleId::Reviewer);
        assert_eq!(record.write_scope, None);
        assert!(!record.can_ask_user);
        assert!(record.prompt_version >= 2);
        Ok(())
    }

    #[test]
    fn reviewer_cannot_approve_a_merge() -> Fallible {
        let review = Review::begin(contract()?, commit()?, Record::spec())?;
        // A merge is a git write, and a transition is the board's; neither is a
        // name this run can carry.
        for name in [
            "git.write",
            "plan.write",
            "plan.transition",
            "item.transition",
        ] {
            assert!(
                matches!(review.admit(name), Err(Refusal::ReadOnly { .. })),
                "the reviewer accepted `{name}`"
            );
        }
        // No capability in the vocabulary is a merge or an approval.
        for capability in crate::replen_roles::Capability::all() {
            let name = capability.name();
            assert!(
                !name.contains("merge") && !name.contains("approve"),
                "the capability vocabulary grew a `{name}`"
            );
        }
        // And the verdict is a verdict: a pass is `pass`, never a transition.
        let verdict = passing(&Fake::default())?;
        assert_eq!(verdict.word(), "pass");
        assert!(verdict.passed());
        Ok(())
    }

    #[test]
    fn reviewer_refuses_a_mutating_acceptance_command() -> Fallible {
        let scope = ["crates/replen-roles/src/reviewer*.rs"];
        let refused = [
            "git commit -am x",
            "git -C . merge ai/dev",
            "git status && git commit -am x",
            "git reset --hard HEAD",
            "rm -f target/x",
            "sed -i s/a/b/ src/lib.rs",
            "echo x > src/lib.rs",
            "bash -c 'git commit -am x'",
            "sh -ec 'git commit -am x'",
            "python3 -c 'open(\"x\", \"w\")'",
            "python3 -uc 'open(\"x\", \"w\")'",
            "env X=1 rm -f x",
            "env -i git commit -am x",
            "command -p git commit -am x",
            "find . -name target -delete",
        ];
        for command in refused {
            let outcome = Contract::new("A6.7", scope)?.with_command(command);
            assert!(
                matches!(outcome, Err(ReviewError::MutatingCommand { .. })),
                "`{command}` was accepted"
            );
        }
        let accepted = [
            "cargo test -p replen-roles --locked",
            "cargo run -q -p replen-cli -- improve analyse --dry-run",
            "bash scripts/gates/offline.sh",
            "git status --short",
            "git log --oneline -1",
            "cargo fmt --all -- --check",
        ];
        for command in accepted {
            Contract::new("A6.7", scope)?.with_command(command)?;
        }
        Ok(())
    }

    #[test]
    fn reviewer_projection_reaches_the_output_schema_and_the_run_record() -> Fallible {
        let artifact = "target/evidence/A6.7/gates.log";
        let fake = Fake::default().with_artifact(artifact);
        let contract = contract()?.with_artifact(artifact)?;
        let review = answered(Review::begin(contract, commit()?, Record::spec())?)?;
        let record = review.conduct(&fake).record()?;

        // The verdict and its attestations are in the value the schema checked.
        let value = record.value();
        assert_eq!(value["verdict"], "pass");
        assert!(
            value["summary"]
                .as_str()
                .is_some_and(|summary| summary.starts_with("pass:"))
        );
        let attestations = value["attestations"]
            .as_array()
            .ok_or("the projection has no attestations array")?;
        assert!(
            attestations.iter().any(|attestation| {
                attestation["command"] == "cargo test -p replen-roles --locked -- reviewer_"
                    && attestation["exit"] == 0
            }),
            "the command attestation is missing: {attestations:?}"
        );
        assert!(
            attestations
                .iter()
                .any(|attestation| attestation["artifact"] == artifact),
            "the artifact attestation is missing: {attestations:?}"
        );
        assert!(
            attestations
                .iter()
                .any(|attestation| attestation["invariant"] == "record.evidence_rerun"),
            "the invariant attestation is missing: {attestations:?}"
        );
        assert!(
            value["findings"].as_array().is_some_and(Vec::is_empty),
            "a passing review projected a finding"
        );

        // A second look through the role's own validator: the projection is
        // not merely shaped like the schema, it is the schema's answer.
        let role = crate::replen_roles::Role::of(crate::replen_roles::RoleId::Reviewer).map_err(|error| error.to_string())?;
        role.validate_output(value)?;

        // The run record carries the role, the frozen commit and the answer.
        assert_eq!(record.role().role, crate::replen_roles::RoleId::Reviewer);
        assert_eq!(record.role().write_scope, None);
        assert_eq!(record.role().prompt_file, "prompts/reviewer.md");
        assert_eq!(record.commit().as_str(), SHA);
        assert!(record.verdict().passed());
        assert_eq!(record.attestations().len(), attestations.len());
        let json = record.to_value()?;
        assert_eq!(json["role"]["role"], "reviewer");
        assert_eq!(json["role"]["can_ask_user"], false);
        assert_eq!(json["commit"], SHA);
        assert_eq!(json["output"]["verdict"], "pass");
        assert!(
            json["output"]["attestations"]
                .as_array()
                .is_some_and(|all| all.len() == attestations.len())
        );
        Ok(())
    }

    #[test]
    fn reviewer_projection_carries_a_fail_and_its_blocking_findings() -> Fallible {
        let missing_command = "cargo test -p replen-roles --locked -- reviewer_";
        let fake = Fake::default()
            .with_result(missing_command, Observation::not_run("the tool is missing"));
        let review = answered(Review::begin(contract()?, commit()?, Record::spec())?)?;
        let record = review.conduct(&fake).record()?;
        let value = record.value();
        assert_eq!(value["verdict"], "fail");
        assert!(
            value["summary"].as_str().is_some_and(
                |summary| summary.starts_with("fail:") && summary.contains("evidence.missing")
            ),
            "the summary does not name the blocking rule: {}",
            value["summary"]
        );
        let findings = value["findings"]
            .as_array()
            .ok_or("the projection has no findings array")?;
        let missing = findings
            .iter()
            .find(|finding| finding["rule"] == "evidence.missing")
            .ok_or("the missing command's finding is absent")?;
        assert_eq!(missing["blocking"], true);
        assert_eq!(missing["where"], missing_command);
        assert_eq!(
            missing["detail"],
            "the acceptance command was not rerun; a skip is not a pass"
        );
        assert_eq!(record.verdict().word(), "fail");
        assert!(!record.verdict().passed());
        // The command that did run is attested; the one that did not is not
        // counted as evidence just because a value names it.
        let attestations = value["attestations"]
            .as_array()
            .ok_or("the projection has no attestations array")?;
        assert!(
            !attestations
                .iter()
                .any(|attestation| attestation["command"] == missing_command),
            "the missing command was attested"
        );
        let commands: Vec<&serde_json::Value> = attestations
            .iter()
            .filter(|attestation| attestation.get("command").is_some())
            .collect();
        assert_eq!(commands.len(), 1);
        assert_eq!(
            commands[0]["command"],
            "cargo test -p replen-roles --locked -- reviewer_cannot_write"
        );
        Ok(())
    }

    #[test]
    fn reviewer_scope_boundary_is_a_blocking_finding() -> Fallible {
        let fake = Fake::default().with_changes(&[
            "crates/replen-roles/src/reviewer.rs",
            "crates/replen-roles/src/lib.rs",
            "crates/replen-roles/src/review.rs",
            "README.md",
            "crates/replen-roles/src/../README.md",
        ]);
        let verdict = passing(&fake)?;
        assert!(!verdict.passed());
        let outside: Vec<&Finding> = verdict
            .blocking()
            .iter()
            .filter(|finding| finding.rule() == Rule::ScopeOutside)
            .collect();
        let paths: Vec<&str> = outside.iter().map(|finding| finding.at().file()).collect();
        assert_eq!(
            paths,
            vec![
                "crates/replen-roles/src/review.rs",
                "README.md",
                "crates/replen-roles/src/../README.md",
            ]
        );
        for finding in outside {
            assert!(
                finding
                    .evidence()
                    .contains("the frozen commit changes this path")
            );
            assert!(finding.detail().contains("scope"));
        }
        // A diff that cannot be read is a skip, and a skip is not a pass.
        let skipped = passing(&Fake::default().with_diff_error("git diff failed"))?;
        assert!(!skipped.passed());
        assert!(
            skipped
                .blocking()
                .iter()
                .any(|finding| finding.rule() == Rule::CheckSkipped)
        );
        Ok(())
    }

    #[test]
    fn reviewer_artifact_missing_is_blocking() -> Fallible {
        let path = "target/evidence/A6.7/verdict.log";
        let with_artifact = contract()?.with_artifact(path)?;
        let review = answered(Review::begin(
            with_artifact.clone(),
            commit()?,
            Record::spec(),
        )?)?;
        let verdict = review.conduct(&Fake::default()).verdict();
        assert!(!verdict.passed());
        assert!(verdict.blocking().iter().any(|finding| {
            finding.rule() == Rule::ArtifactMissing && finding.at().file() == path
        }));

        let review = answered(Review::begin(with_artifact, commit()?, Record::spec())?)?;
        let verdict = review
            .conduct(&Fake::default().with_artifact(path))
            .verdict();
        assert!(verdict.passed(), "{verdict:?}");
        assert!(verdict.attestations().iter().any(|attestation| {
            attestation.artifact() == Some(path) && attestation.exit().is_none()
        }));
        Ok(())
    }

    #[test]
    fn reviewer_checks_every_checklist_box() -> Fallible {
        // Silence is not a yes: each unanswered box is its own blocking finding.
        let verdict = passing(&Fake::default())?;
        assert!(verdict.passed(), "the answered review failed: {verdict:?}");

        let review = Review::begin(contract()?, commit()?, Record::spec())?;
        let verdict = review.conduct(&Fake::default()).verdict();
        let unanswered: Vec<&Finding> = verdict
            .blocking()
            .iter()
            .filter(|finding| finding.rule() == Rule::ChecklistUnanswered)
            .collect();
        assert_eq!(unanswered.len(), 3);
        assert_eq!(
            unanswered[0].at().file(),
            "A6.7#checklist-1",
            "the finding must name the box it is about"
        );

        // A no is blocking, and it carries the reviewer's detail.
        let mut review = Review::begin(contract()?, commit()?, Record::spec())?;
        review.answer(
            0,
            Answer::No {
                detail: String::from("the test asserts nothing"),
            },
        )?;
        review.answer(1, Answer::Yes)?;
        review.answer(2, Answer::Yes)?;
        let verdict = review.conduct(&Fake::default()).verdict();
        let failed: Vec<&Finding> = verdict
            .blocking()
            .iter()
            .filter(|finding| finding.rule() == Rule::ChecklistFailed)
            .collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].detail(), "the test asserts nothing");

        // An answer is given once and only to a box that exists.
        let mut review = Review::begin(contract()?, commit()?, Record::spec())?;
        review.answer(0, Answer::Yes)?;
        assert!(matches!(
            review.answer(0, Answer::Yes),
            Err(ReviewError::AlreadyAnswered { index: 0 })
        ));
        assert!(matches!(
            review.answer(9, Answer::Yes),
            Err(ReviewError::UnknownCheck { index: 9, count: 3 })
        ));
        Ok(())
    }

    #[test]
    fn reviewer_checks_the_commit_message() -> Fallible {
        let refused = [
            ("", "empty"),
            ("feat fix", "`type(scope): description`"),
            ("nope(roles): add a thing", "the type"),
            ("feat(Roles): add a thing", "lowercase letters"),
            ("feat(roles): Add a thing", "capital letter"),
            ("feat(roles): added a thing", "not imperative"),
            ("feat(roles): add a thing.", "ends with a period"),
            ("feat(roles): add a thing\nno blank line", "blank line"),
        ];
        for (message, expected) in refused {
            let verdict = passing(&Fake::default().with_message(message))?;
            assert!(!verdict.passed(), "`{message}` was accepted");
            let format_findings: Vec<&Finding> = verdict
                .blocking()
                .iter()
                .filter(|finding| finding.rule() == Rule::CommitFormat)
                .collect();
            assert!(
                !format_findings.is_empty(),
                "`{message}` had no format finding"
            );
            assert!(
                format_findings
                    .iter()
                    .any(|finding| finding.detail().contains(expected)),
                "`{message}`: {format_findings:?} does not mention `{expected}`"
            );
            let where_ = format!("commit:{}", commit()?.short());
            for finding in format_findings {
                assert_eq!(finding.at().file(), where_);
            }
        }
        // A long body line names the line it is on.
        let long = format!("feat(roles): add a thing\n\n{}\n", "x".repeat(81));
        let verdict = passing(&Fake::default().with_message(&long))?;
        let finding = verdict
            .blocking()
            .iter()
            .find(|finding| finding.rule() == Rule::CommitFormat);
        let Some(finding) = finding else {
            return Err("the long body line was accepted".into());
        };
        assert_eq!(finding.at().number(), Some(3));

        // A skip is not a pass: an unreadable message is blocking.
        let verdict = passing(&Fake::default().with_message_error("git log failed"))?;
        assert!(!verdict.passed());
        assert!(
            verdict
                .blocking()
                .iter()
                .any(|finding| finding.rule() == Rule::CheckSkipped)
        );
        Ok(())
    }

    #[test]
    fn reviewer_commit_types_are_the_checker_types() -> Fallible {
        const SCRIPT: &str = include_str!("../tests/fixtures/check-commit-msg");
        let types = block(SCRIPT, "TYPES = (").ok_or("the checker has no TYPES")?;
        assert_eq!(
            types.matches('"').count(),
            super::TYPES.len() * 2,
            "the checker has a type this module does not"
        );
        for kind in super::TYPES {
            assert!(
                types.contains(&format!("\"{kind}\"")),
                "the checker has no `{kind}`"
            );
        }
        let starts =
            block(SCRIPT, "NON_IMPERATIVE_STARTS = (").ok_or("the checker has no start list")?;
        assert_eq!(
            starts.matches('"').count(),
            super::NON_IMPERATIVE_STARTS.len() * 2,
            "the checker has a start this module does not"
        );
        for start in super::NON_IMPERATIVE_STARTS {
            assert!(
                starts.contains(&format!("\"{start}\"")),
                "the checker has no `{start}`"
            );
        }
        Ok(())
    }

    /// The text of one parenthesised Python tuple literal.
    fn block<'a>(script: &'a str, start: &str) -> Option<&'a str> {
        let from = script.find(start)? + start.len();
        let to = script[from..].find(")\n")? + from;
        Some(&script[from..to])
    }

    #[test]
    fn reviewer_advisory_finding_does_not_block() -> Fallible {
        let mut review = answered(Review::begin(contract()?, commit()?, Record::spec())?)?;
        review.finding(Finding::advisory(
            Rule::Judgement,
            Location::line("crates/replen-roles/src/reviewer.rs", 12),
            "the comment says the loop is deterministic",
            "the test does not assert the absence of a clock read",
        ));
        let verdict = review.conduct(&Fake::default()).verdict();
        assert!(verdict.passed(), "an advisory finding blocked: {verdict:?}");
        assert_eq!(verdict.word(), "pass");
        assert_eq!(verdict.advisory().len(), 1);
        assert_eq!(verdict.blocking().len(), 0);
        assert_eq!(
            verdict.advisory()[0].severity(),
            Severity::Advisory,
            "the finding kept its severity"
        );

        // A blocking finding of the reviewer's own does reopen.
        let mut review = answered(Review::begin(contract()?, commit()?, Record::spec())?)?;
        review.finding(Finding::blocking(
            Rule::Judgement,
            Location::at("crates/replen-roles/src/reviewer.rs"),
            "the test asserts nothing",
            "a passing test is not a passing check",
        ));
        let verdict = review.conduct(&Fake::default()).verdict();
        assert!(!verdict.passed());
        assert_eq!(verdict.blocking().len(), 1);
        assert_eq!(verdict.word(), "fail");
        Ok(())
    }

    #[test]
    fn reviewer_pass_attests_every_invariant_of_the_record() -> Fallible {
        let verdict = passing(&Fake::default())?;
        let attested: Vec<Invariant> = verdict
            .attestations()
            .iter()
            .filter_map(Attestation::invariant)
            .collect();
        assert_eq!(attested, Record::spec().invariants());
        for invariant in Record::spec().invariants() {
            assert_ne!(invariant.statement(), "");
            assert_ne!(invariant.rule(), "");
        }
        // A narrower record attests only its own invariants.
        let review = answered(Review::begin(
            contract()?,
            commit()?,
            Record::of(RecordId::Roles),
        )?)?;
        let verdict = review.conduct(&Fake::default()).verdict();
        let attested: Vec<Invariant> = verdict
            .attestations()
            .iter()
            .filter_map(Attestation::invariant)
            .collect();
        assert_eq!(
            attested,
            [Invariant::ReviewerCannotWrite, Invariant::ReviewerCannotAsk]
        );
        Ok(())
    }

    #[test]
    fn reviewer_findings_name_a_rule_and_an_artifact() -> Fallible {
        let fake = Fake::default()
            .with_result(
                "cargo test -p replen-roles --locked -- reviewer_",
                Observation::not_run("no cargo on this host"),
            )
            .with_result(
                "cargo test -p replen-roles --locked -- reviewer_cannot_write",
                Observation::exited(1),
            )
            .with_changes(&["README.md"])
            .with_message("nope: did it");
        let mut review = Review::begin(contract()?, commit()?, Record::spec())?;
        // A finding that names nothing is itself a defect, and the loop keeps
        // it as one rather than passing a paragraph to the coordinator.
        review.finding(Finding::advisory(Rule::Judgement, Location::at(""), "", ""));
        let verdict = review.conduct(&fake).verdict();
        assert!(!verdict.passed());
        let rules: Vec<Rule> = verdict.blocking().iter().map(Finding::rule).collect();
        for rule in [
            Rule::EvidenceMissing,
            Rule::EvidenceExit,
            Rule::ScopeOutside,
            Rule::ChecklistUnanswered,
            Rule::CommitFormat,
            Rule::Judgement,
        ] {
            assert!(
                rules.contains(&rule),
                "no finding carried `{rule}`: {rules:?}"
            );
        }
        for finding in verdict.blocking() {
            assert_ne!(finding.rule().as_str(), "");
            assert!(
                !finding.at().file().is_empty(),
                "a finding names no artifact: {finding:?}"
            );
            assert!(
                !finding.evidence().is_empty(),
                "a finding shows no evidence: {finding:?}"
            );
            assert_ne!(finding.detail(), "");
        }
        Ok(())
    }

    #[test]
    fn reviewer_commit_must_be_a_full_sha() -> Fallible {
        let refused = [
            String::from("ai/dev-A6.7"),
            String::from("0123456"),
            "0".repeat(39),
            "G".repeat(40),
            "A".repeat(40),
            "a".repeat(41),
        ];
        for text in &refused {
            assert!(Commit::parse(text).is_err(), "`{text}` was accepted");
        }
        assert_eq!(Commit::parse(SHA)?.as_str(), SHA);
        assert_eq!(Commit::parse(SHA)?.short(), "0123456");
        assert!(Commit::parse(&"a".repeat(64)).is_ok());
        Ok(())
    }

    #[test]
    fn reviewer_scope_language_is_the_boards() -> Fallible {
        let prefix = Scope::parse("crates/replen-roles/**")?;
        assert!(prefix.covers("crates/replen-roles"));
        assert!(prefix.covers("crates/replen-roles/src/lib.rs"));
        assert!(!prefix.covers("crates/replen-roles-extra/src/lib.rs"));

        let suffix = Scope::parse("crates/replen-roles/src/reviewer*.rs")?;
        assert!(suffix.covers("crates/replen-roles/src/reviewer.rs"));
        assert!(suffix.covers("crates/replen-roles/src/reviewer_lane.rs"));
        assert!(suffix.covers("crates/replen-roles/src/reviewer/mod.rs"));
        assert!(!suffix.covers("crates/replen-roles/src/review.rs"));

        let bare = Scope::parse("Cargo.lock")?;
        assert!(bare.covers("Cargo.lock"));
        assert!(bare.covers("crates/replen-roles/Cargo.lock"));
        assert!(!bare.covers("Cargo.lock.bak"));

        // The head before a trailing `/**` is a glob, not a literal prefix.
        let wildcard_head = Scope::parse("crates/*/src/**")?;
        assert!(wildcard_head.covers("crates/replen-cli/src/selection.rs"));
        assert!(wildcard_head.covers("crates/replen-cli/src"));
        assert!(!wildcard_head.covers("crates/replen-cli/tests/selection.rs"));

        let exact = Scope::parse("crates/replen-roles/src/lib.rs")?;
        assert!(exact.covers("crates/replen-roles/src/lib.rs"));
        assert!(!exact.covers("crates/replen-roles/src/lib.rs.bak"));

        // A path that escapes is never covered, whatever the pattern says.
        assert!(!prefix.covers("../README.md"));
        assert!(!prefix.covers("crates/replen-roles/../README.md"));
        assert!(!prefix.covers("/etc/passwd"));
        assert!(!prefix.covers("crates//replen-roles/src/lib.rs"));

        for bad in ["", "/abs", "a/../b", "a\\b", "src/[ab].rs"] {
            assert!(Scope::parse(bad).is_err(), "`{bad}` was accepted");
        }
        Ok(())
    }

    #[test]
    fn reviewer_contract_refuses_what_it_cannot_check() -> Fallible {
        assert!(matches!(
            Contract::new("", ["src/**"]),
            Err(ReviewError::EmptyItem)
        ));
        assert!(matches!(
            Contract::new("A 6.7", ["src/**"]),
            Err(ReviewError::InvalidItem { .. })
        ));
        assert!(matches!(
            Contract::new("A6.7", Vec::<&str>::new()),
            Err(ReviewError::EmptyScope)
        ));
        let contract = Contract::new("A6.7", ["src/**"])?;
        assert!(matches!(
            contract.clone().with_command("  "),
            Err(ReviewError::EmptyCommand)
        ));
        assert!(matches!(
            contract.clone().with_check("  "),
            Err(ReviewError::EmptyCheck)
        ));
        assert!(matches!(
            contract.with_artifact("../x"),
            Err(ReviewError::InvalidArtifact { .. })
        ));
        Ok(())
    }

    #[test]
    fn reviewer_errors_carry_a_code_and_a_message() {
        let errors = [
            ReviewError::EmptyItem,
            ReviewError::InvalidItem {
                item: String::from("A 6.7"),
                reason: "a space",
            },
            ReviewError::InvalidCommit {
                commit: String::from("nope"),
                reason: "not a sha",
            },
            ReviewError::MutatingCommand {
                command: String::from("rm -f x"),
                verb: "a command that writes the tree",
            },
            ReviewError::UnknownCheck { index: 4, count: 3 },
        ];
        for error in errors {
            assert!(error.code().starts_with("review."));
            assert_ne!(error.to_string(), "");
        }
    }
}
