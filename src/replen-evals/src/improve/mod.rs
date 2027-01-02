//! The improvement loop: propose, test on a frozen set, verify it is better.
//!
//! A loop that proposes changes to its own instructions and then measures them
//! will find ways to reduce the measurement that are not improvements. "Fewer
//! tool calls" is achieved by guessing instead of reading, "fewer errors" by
//! not running the tests, "faster" by not finishing. The single design decision
//! that separates a loop that works from one that games itself is that **the
//! candidate is scored on tasks it was not tuned on**.
//!
//! # The four roles, and they are separate for a reason
//!
//! The analyst ([`crate::replen_evals::analyst`]) reads the four records and writes the defect
//! ledger. The improver ([`Improver`]) reads the ledger, the training set and the
//! current prompts and skills, and proposes a [`Candidate`]. The tester
//! ([`Tester`]) runs the old and the new candidate on the frozen set and returns
//! a [`Pair`] of measurements. The verifier ([`Verifier`]) turns that pair into a
//! three-valued [`Verdict`].
//!
//! Splitting the improver from the tester is the same rule as splitting the
//! implementer from the reviewer: the author of a change does not measure it.
//! Splitting the tester from the verifier is the same rule as the reviewer from
//! the coordinator: measuring is not judging.
//!
//! # The frozen set is committed, and the improver cannot read it
//!
//! The set is data under `<marker>/improve/frozen/`, committed with a lock that
//! records its digest and why it was frozen ([`Frozen`]). The training split is
//! `<marker>/improve/train/`, and it is the only one [`Improver::train`] can load.
//!
//! [`Improver::read`] is the improver's file tool. It allows exactly the five
//! paths of the role - the ledger, the training split, the prompts, the skills
//! and the workspace configuration - and refuses everything else, including the
//! frozen set and the verifier's reports. The frozen check also covers `..`
//! escapes and a symlink that resolves into the directory. There is no typed
//! door on [`Improver`] that can load a [`Frozen`] at all: [`Tester::new`] is
//! the only public constructor, and it belongs to the role that is allowed to
//! measure.
//!
//! The limit is the same one the reviewer crate states for its string door: this
//! is a guardrail at the tool boundary, not containment. The real boundary is
//! `crate::replen_permissions::improver::policy`, the broker table the improver's tools
//! run under, and the sandbox for a skill module's `open()`. The README under
//! `<marker>/improve/` says that in the same words. A process that can read files
//! outside its grant is not stopped by a path predicate in a library.
//!
//! # The candidate is a typed diff, not prose
//!
//! [`Candidate`] is one of five proposal kinds: a prompt edit, a skill edit, a
//! new agent declaration, a brief-template edit, or a configuration change. Each
//! names a closed target family, never a path: [`TextTarget`] has no variant for
//! `scripts/gates/`, `<marker>/improve/frozen/` or a sealed transition, so a candidate
//! that would change the measurement cannot be written down. The proof is a pair
//! of `compile_fail` doctests in candidate.rs.
//!
//! # The verifier compares old and new in the same run
//!
//! Comparing a candidate to a number in a file is how a loop "improves" by 40%
//! when the machine got faster. [`Verifier::compare`] takes a [`Pair`] and
//! nothing else; a `Pair` has no public constructor and carries one run id, one
//! host and one frozen digest for both sides. The old and new measurements are
//! interleaved inside [`Tester::measure`], so a host slowdown affects both. A
//! baseline read from a stored report is not a value this API can express.
//!
//! # The verdict is three-valued, and `equal` is a real answer
//!
//! [`Verdict`] is [`Verdict::Better`], [`Verdict::Equal`] or [`Verdict::Worse`].
//! The rule that reaches it is stated once, in [`Vector::decide`]: a
//! proposal is promoted only when no task's outcome worsened and at least one
//! measure improved. Pass count summed over the set is not the input, because a
//! sum hides a task that flipped one way while another flipped back.
//!
//! # A candidate lands only on `better`, as a commit carrying the report
//!
//! landing.rs writes the candidate's files and the verifier's report under
//! `<marker>/improve/verdicts/`, records the round on the separate improvement board
//! (`<marker>/improve/board.json`), and commits exactly those paths with a message
//! that names the verdict and the report. `equal` and `worse` record a rejected
//! round - with the vector that refused it - and commit nothing.
//!
//! # The board is separate, and the loop has a ceiling
//!
//! [`Board`] is the improvement board: four stages per round (analysed,
//! proposed, tested, verified), the same shape as the plan board because it is
//! the same problem, but a separate document so a self-improvement run never
//! touches `<marker>/todo/`. [`Ceiling`] bounds the number of rounds and [`Board`]
//! stops on two consecutive `equal` verdicts as well. A loop with no stopping
//! rule runs until it finds a regression.
//!
//! # What this module does not do
//!
//! It does not call a model, spawn a live run or read a clock. [`Tester`] takes
//! its measurement as a callback the caller supplies, and `tests/improve.rs`
//! uses a canned one; wiring that callback to a live runner is the runner's
//! work, not this module's. [`Holdout`] is the one exception in the other
//! direction: it runs the committed frozen set through `crate::replen_evals::runner` - the
//! eval crate's own loop, a recorded provider and the fixture clock - because a
//! vector nothing in the tree produces is a number nobody measured. It reaches
//! no provider and no host clock, and it is the producer the loop's
//! [`Verifier`] reads its rule from.

mod board;
mod candidate;
mod holdout;
mod landing;
mod set;
mod verify;

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;

pub use board::{
    Analysed, Board, Ceiling, Closed, Proposed, Round, RoundRecord, Stage, Stop, Tested, Verified,
};
pub use candidate::{
    AgentDeclaration, AuthorityProfile, BriefEdit, Candidate, ConfigEdit, Invocation, Kind,
    PromptEdit, PromptFile, Proposal, RoleName, Setting, SkillEdit, SkillFile, SkillId,
    SkillModule, SkillTarget, TextTarget,
};
pub use holdout::{
    CREDITS, Change, Decision, Holdout, Measure, Measures, Profile, Rejected, Row, Vector,
    recorded_tasks, vector_of,
};
pub use landing::{Commit, REPORT_SCHEMA};
pub use set::{
    Check, Frozen, MIN_TASKS, SET_SCHEMA, Task, TaskVerdict, Train, Visibility, frozen_file,
    lock_file, train_file,
};
pub use verify::{
    Comparison, Numbers, Observation, Outcome, Pair, Side, Tester, Verdict, Verifier,
};

/// The directory the frozen set lives in, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn frozen_dir() -> String {
    format!("{WORKSPACE_MARKER}/improve/frozen")
}

/// The directory the training split lives in, relative to the workspace root.
#[must_use]
pub fn train_dir() -> String {
    format!("{WORKSPACE_MARKER}/improve/train")
}

/// The directory the role prompts live in, relative to the workspace root.
pub const PROMPTS_DIR: &str = "prompts";

/// The directory the project skills live in, relative to the workspace root.
#[must_use]
pub fn skills_dir() -> String {
    format!("{WORKSPACE_MARKER}/skills")
}

/// The separate improvement board, relative to the workspace root.
///
/// It is deliberately not `<marker>/todo/`: a self-improvement run records its rounds
/// here so it can never move an item on the plan board.
#[must_use]
pub fn board_file() -> String {
    format!("{WORKSPACE_MARKER}/improve/board.json")
}

/// The committed defects ledger the improver reads.
#[must_use]
pub fn ledger_file() -> String {
    format!("{WORKSPACE_MARKER}/improve/ledger.json")
}

/// The workspace configuration the improver reads.
#[must_use]
pub fn config_file() -> String {
    format!("{WORKSPACE_MARKER}/workspace.toml")
}

/// The improvement directory itself, whose entry names are not secret.
#[must_use]
pub fn improve_dir() -> String {
    format!("{WORKSPACE_MARKER}/improve")
}

/// The directory a landing writes its verifier reports into.
#[must_use]
pub fn verdict_dir() -> String {
    format!("{WORKSPACE_MARKER}/improve/verdicts")
}

/// The improver's read tool: the ledger, the split and the instructions.
///
/// It is the role the item calls "improver": the side of the loop that may read
/// the defect ledger, the training tasks, the current prompts and skills and the
/// workspace configuration, and may not read the frozen set or the verifier's
/// reports. There is no method on this type that loads a [`Frozen`];
/// [`Tester::new`] is the only constructor, and it belongs to the tester.
///
/// The path set is the same one `crate::replen_permissions::improver::policy` states. The
/// library keeps its own copy because the loop cannot depend on the permission
/// crate; the broker table is the boundary a tool actually meets, and this is
/// the string door in front of the loop's own reads.
#[derive(Clone, Debug)]
pub struct Improver {
    root: PathBuf,
}

impl Improver {
    /// An improver reading `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Read `path`, which is relative to the workspace root.
    ///
    /// This is the string door of the improver's file tool. It refuses an
    /// absolute path, a path with `..`, `~` or a Windows prefix, every path
    /// inside `<marker>/improve/frozen/` or `<marker>/improve/verdicts/` (also through a
    /// symlink whose target resolves there), and every path outside the five
    /// the role may read.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Refused`] for a path outside the improver's reach, and
    /// [`ImproveError::Io`] when the file cannot be read.
    pub fn read(&self, path: &str) -> Result<String, ImproveError> {
        let relative = relative_path(path)?;
        let full = self.root.join(&relative);
        self.permit(path, &relative, &full, Access::Read)?;
        fs::read_to_string(&full).map_err(|source| ImproveError::Io { path: full, source })
    }

    /// List one directory, relative to the workspace root, sorted by name.
    ///
    /// Listing `<marker>/improve/` is allowed and shows the frozen directory's
    /// *name*: the set's existence is not a secret from the improver, only its
    /// contents. The four listable directories are the improvement directory,
    /// the training split, the prompts and the skills; the frozen set and the
    /// reports are refused by name before the `fs::read_dir`.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Refused`] for a directory outside the improver's reach,
    /// and [`ImproveError::Io`] when the directory cannot be read.
    pub fn list(&self, directory: &str) -> Result<Vec<String>, ImproveError> {
        let relative = relative_path(directory)?;
        let full = self.root.join(&relative);
        self.permit(directory, &relative, &full, Access::List)?;
        let entries =
            fs::read_dir(&full).map_err(|source| ImproveError::Io { path: full, source })?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| ImproveError::Io {
                path: self.root.join(&relative),
                source,
            })?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    /// Load the training split.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when the committed corpus is malformed, and
    /// [`ImproveError::Io`] when it cannot be read.
    pub fn train(&self) -> Result<Train, ImproveError> {
        Train::load(&self.root)
    }

    /// Refuse `asked` unless the role may reach it for `access`.
    ///
    /// The check runs on the lexical path and, when the file exists, on the
    /// canonical path relative to the root as well. The second half is what
    /// makes a symlink planted in `train/` answer by its *target's* name: a
    /// link to the frozen corpus resolves under `frozen/` and is refused, and
    /// a link to `crates/` resolves outside the allowlist and is refused as
    /// well.
    fn permit(
        &self,
        asked: &str,
        relative: &Path,
        full: &Path,
        access: Access,
    ) -> Result<(), ImproveError> {
        let resolved = self.resolved_relative(full);
        for candidate in std::iter::once(relative).chain(resolved.as_deref()) {
            if candidate.starts_with(frozen_dir()) {
                return Err(ImproveError::Refused(Refusal::FrozenSet {
                    path: asked.to_owned(),
                }));
            }
            if candidate.starts_with(verdict_dir()) {
                return Err(ImproveError::Refused(Refusal::VerifierReport {
                    path: asked.to_owned(),
                }));
            }
        }
        let allowed = |path: &Path| match access {
            Access::Read => allowed_read(path),
            Access::List => allowed_list(path),
        };
        if !allowed(relative)
            || resolved
                .as_deref()
                .is_some_and(|resolved| !allowed(resolved))
        {
            return Err(ImproveError::Refused(Refusal::OutsideGrant {
                path: asked.to_owned(),
            }));
        }
        Ok(())
    }

    /// The canonical path of `full`, relative to the canonical root.
    fn resolved_relative(&self, full: &Path) -> Option<PathBuf> {
        let root = fs::canonicalize(&self.root).ok()?;
        let target = fs::canonicalize(full).ok()?;
        target.strip_prefix(&root).ok().map(Path::to_path_buf)
    }
}

/// The two ways the improver may reach a path.
#[derive(Clone, Copy)]
enum Access {
    /// Read one file.
    Read,
    /// List one directory.
    List,
}

/// Whether `path` is one of the five files or trees the improver may read.
fn allowed_read(path: &Path) -> bool {
    path == Path::new(&ledger_file())
        || path == Path::new(&config_file())
        || path.starts_with(train_dir())
        || path.starts_with(PROMPTS_DIR)
        || path.starts_with(skills_dir())
}

/// Whether `path` is one of the four directories the improver may list.
fn allowed_list(path: &Path) -> bool {
    [
        improve_dir(),
        train_dir(),
        PROMPTS_DIR.to_owned(),
        skills_dir(),
    ]
    .into_iter()
    .any(|directory| path == Path::new(&directory))
}

/// Check a tool path and return it relative to the workspace root.
///
/// A path the improver's tool accepts is a plain relative path: no root, no
/// parent, no current-directory component. Rejecting `.`/`..` lexically is what
/// stops `<marker>/improve/train/../frozen/corpus.json` before a filesystem sees it.
fn relative_path(path: &str) -> Result<PathBuf, ImproveError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(ImproveError::Refused(Refusal::BadPath {
            path: path.to_owned(),
            reason: String::from("the path is empty"),
        }));
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Err(ImproveError::Refused(Refusal::BadPath {
            path: path.to_owned(),
            reason: String::from("the path is absolute"),
        }));
    }
    if trimmed.starts_with('~') {
        return Err(ImproveError::Refused(Refusal::BadPath {
            path: path.to_owned(),
            reason: String::from(
                "the path starts with `~`, which is a shell expansion, not a path",
            ),
        }));
    }
    for component in candidate.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {
                return Err(ImproveError::Refused(Refusal::BadPath {
                    path: path.to_owned(),
                    reason: String::from("the path contains `.`"),
                }));
            }
            Component::ParentDir => {
                return Err(ImproveError::Refused(Refusal::BadPath {
                    path: path.to_owned(),
                    reason: String::from("the path contains `..`"),
                }));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ImproveError::Refused(Refusal::BadPath {
                    path: path.to_owned(),
                    reason: String::from("the path is not relative"),
                }));
            }
        }
    }
    Ok(candidate.to_path_buf())
}

/// A refusal, with a stable code a caller and a test can match on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A path inside the frozen set; the improver may not read it.
    FrozenSet {
        /// The path the tool was asked for.
        path: String,
    },
    /// A verifier's report; it names frozen task ids, so it is closed too.
    VerifierReport {
        /// The path the tool was asked for.
        path: String,
    },
    /// A path outside the five the improver's role may reach.
    OutsideGrant {
        /// The path the tool was asked for.
        path: String,
    },
    /// A skill manifest change that would alter the `[permissions]` table.
    PermissionChange {
        /// The skill manifest's path.
        path: String,
    },
    /// A brief edit whose texts do not name the kind's section.
    BadBriefSection {
        /// The kind the edit claims.
        kind: String,
    },
    /// A path that is not a plain relative path.
    BadPath {
        /// The path the tool was asked for.
        path: String,
        /// Why it was refused.
        reason: String,
    },
    /// A round started from a ledger with no entries.
    EmptyLedger,
    /// A candidate cited a ledger entry that does not exist.
    UnknownEvidence {
        /// The identifier the candidate cited.
        id: String,
    },
    /// A candidate cites no ledger entry.
    NoEvidence,
    /// A candidate proposes no change.
    NoProposals,
    /// A candidate has no rationale.
    NoRationale,
    /// A candidate summary is empty, too long or not a lowercase phrase.
    BadSummary {
        /// The summary as supplied.
        summary: String,
        /// Why it was refused.
        reason: String,
    },
    /// A skill identifier is not a directory name.
    BadSkillId {
        /// The identifier as supplied.
        id: String,
    },
    /// A skill module is not a filename under the skill directory.
    BadModule {
        /// The module as supplied.
        name: String,
    },
    /// A text edit changes nothing.
    Unchanged {
        /// The target's path.
        path: String,
    },
    /// A text edit supplies an empty `after`.
    EmptyAfter {
        /// The target's path.
        path: String,
    },
    /// A configuration value a candidate may not write.
    BadValue {
        /// The value as supplied.
        value: String,
        /// Why it was refused.
        reason: String,
    },
    /// A candidate's `before` does not match the file it would change.
    Drift {
        /// The target's path.
        path: String,
    },
    /// An agent declaration names an existing role.
    RoleExists {
        /// The role id as supplied.
        id: String,
    },
    /// An agent declaration names an invalid role id.
    BadRole {
        /// The role id as supplied.
        id: String,
    },
    /// The verifier did not say `better`, so the candidate cannot land.
    NotBetter {
        /// The verdict, as a wire name.
        verdict: String,
    },
    /// An agent declaration was proposed to land, but this build has no applier
    /// for a role-table change.
    AgentDeclaration,
    /// A board record did not follow the stage its round was in.
    Stage {
        /// The stage that was expected.
        expected: String,
        /// The stage that was supplied.
        found: String,
    },
    /// The board has stopped and will not accept another round.
    Stopped {
        /// The stopping rule, as a wire name.
        reason: String,
    },
    /// A new round would exceed the ceiling.
    Ceiling {
        /// The ceiling's value.
        max_rounds: u32,
    },
    /// A board record names a round the board cannot accept.
    Round {
        /// Why the round was refused.
        reason: String,
    },
    /// A ledger or candidate document is not the schema this build reads.
    Schema {
        /// The document's path.
        path: String,
        /// What was wrong.
        reason: String,
    },
}

impl Refusal {
    /// The stable code a caller matches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::FrozenSet { .. } => "improve.frozen",
            Self::VerifierReport { .. } => "improve.verifier-report",
            Self::OutsideGrant { .. } => "improve.outside-grant",
            Self::PermissionChange { .. } => "improve.permission-change",
            Self::BadBriefSection { .. } => "improve.bad-brief-section",
            Self::BadPath { .. } => "improve.bad-path",
            Self::EmptyLedger => "improve.empty-ledger",
            Self::UnknownEvidence { .. } => "improve.unknown-evidence",
            Self::NoEvidence => "improve.no-evidence",
            Self::NoProposals => "improve.no-proposals",
            Self::NoRationale => "improve.no-rationale",
            Self::BadSummary { .. } => "improve.bad-summary",
            Self::BadSkillId { .. } => "improve.bad-skill",
            Self::BadModule { .. } => "improve.bad-module",
            Self::Unchanged { .. } => "improve.unchanged",
            Self::EmptyAfter { .. } => "improve.empty-after",
            Self::BadValue { .. } => "improve.bad-value",
            Self::Drift { .. } => "improve.drift",
            Self::RoleExists { .. } => "improve.role-exists",
            Self::BadRole { .. } => "improve.bad-role",
            Self::NotBetter { .. } => "improve.not-better",
            Self::AgentDeclaration => "improve.agent-declaration",
            Self::Stage { .. } => "improve.stage",
            Self::Stopped { .. } => "improve.stopped",
            Self::Ceiling { .. } => "improve.ceiling",
            Self::Round { .. } => "improve.round",
            Self::Schema { .. } => "improve.schema",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrozenSet { path } => {
                write!(formatter, "`{path}` is inside the frozen evaluation set")
            }
            Self::VerifierReport { path } => {
                write!(formatter, "`{path}` is a verifier report; it names frozen task ids")
            }
            Self::OutsideGrant { path } => {
                write!(formatter, "`{path}` is outside the improver's grant")
            }
            Self::PermissionChange { path } => write!(
                formatter,
                "the edit to `{path}` changes the skill's `[permissions]` table"
            ),
            Self::BadBriefSection { kind } => write!(
                formatter,
                "the brief edit does not name the `{kind}` section"
            ),
            Self::BadPath { path, reason } => write!(formatter, "`{path}` is not usable: {reason}"),
            Self::EmptyLedger => {
                formatter.write_str("the ledger is empty; there is nothing to improve from")
            }
            Self::UnknownEvidence { id } => {
                write!(formatter, "the candidate cites `{id}`, which is not a ledger entry")
            }
            Self::NoEvidence => {
                formatter.write_str("the candidate cites no ledger entry; an unsourced proposal is a guess")
            }
            Self::NoProposals => formatter.write_str("the candidate proposes no change"),
            Self::NoRationale => {
                formatter.write_str("the candidate has no rationale; a change without a why is a guess")
            }
            Self::BadSummary { summary, reason } => {
                write!(formatter, "the summary `{summary}` is not a commit subject: {reason}")
            }
            Self::BadSkillId { id } => {
                write!(formatter, "`{id}` is not a skill directory name")
            }
            Self::BadModule { name } => {
                write!(formatter, "`{name}` is not a module file under a skill directory")
            }
            Self::Unchanged { path } => {
                write!(formatter, "the edit to `{path}` changes nothing")
            }
            Self::EmptyAfter { path } => {
                write!(formatter, "the edit to `{path}` has no new text")
            }
            Self::BadValue { value, reason } => {
                write!(formatter, "`{value}` is not a configuration value: {reason}")
            }
            Self::Drift { path } => {
                write!(formatter, "`{path}` has changed since the candidate was written")
            }
            Self::RoleExists { id } => {
                write!(formatter, "`{id}` already names a role; a declaration adds a role")
            }
            Self::BadRole { id } => write!(formatter, "`{id}` is not a role id"),
            Self::NotBetter { verdict } => {
                write!(formatter, "the verdict was `{verdict}`, not `better`; nothing lands")
            }
            Self::AgentDeclaration => formatter.write_str(
                "an agent declaration needs the role crate's applier, which this build does not have",
            ),
            Self::Stage { expected, found } => {
                write!(formatter, "the round is at `{expected}`; the record says `{found}`")
            }
            Self::Stopped { reason } => write!(formatter, "the board stopped on `{reason}`"),
            Self::Ceiling { max_rounds } => {
                write!(formatter, "the round ceiling of {max_rounds} is reached")
            }
            Self::Round { reason } => write!(formatter, "the round record is not usable: {reason}"),
            Self::Schema { path, reason } => {
                write!(formatter, "`{path}` is not a document this build reads: {reason}")
            }
        }
    }
}

impl Error for Refusal {}

/// What a loop operation could not do.
#[derive(Debug)]
pub enum ImproveError {
    /// A path could not be read or written.
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// A committed corpus, lock or board was not the expected document.
    Set {
        /// The document's path.
        path: PathBuf,
        /// What was wrong.
        reason: String,
    },
    /// The tester's measurement callback failed for one side of one task.
    Measurement {
        /// The task's id.
        task: String,
        /// The side that failed.
        side: Side,
        /// What the callback said.
        reason: String,
    },
    /// The role refused the operation.
    Refused(Refusal),
    /// A git command the landing runs failed.
    Git {
        /// The command, rendered for the message.
        command: String,
        /// The command's stderr.
        stderr: String,
    },
}

impl fmt::Display for ImproveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Set { path, reason } => write!(formatter, "{}: {reason}", path.display()),
            Self::Measurement { task, side, reason } => {
                write!(
                    formatter,
                    "measuring task `{task}` on the {} side: {reason}",
                    side.as_str()
                )
            }
            Self::Refused(refusal) => write!(formatter, "{refusal}"),
            Self::Git { command, stderr } => {
                write!(formatter, "`{command}` failed: {}", stderr.trim())
            }
        }
    }
}

impl Error for ImproveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Refused(refusal) => Some(refusal),
            Self::Set { .. } | Self::Measurement { .. } | Self::Git { .. } => None,
        }
    }
}

impl From<Refusal> for ImproveError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// A stable, length-prefixed digest of the parts a frozen or candidate document
/// is made of.
///
/// FNV-1a 64, rendered as `fnv1a64:...`. It is a drift marker, not a
/// cryptographic seal: the lock exists so an *accidental* edit to the frozen set
/// is caught, and the boundary that stops a deliberate one is the permission
/// broker and the sandbox (see the module documentation). A length prefix keeps
/// `("ab", "c")` and `("a", "bc")` different without a delimiter that a file's
/// contents could contain.
pub(crate) fn seal<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        let length = u64::try_from(part.len()).unwrap_or(u64::MAX);
        for byte in length.to_le_bytes().iter().copied().chain(part.bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("fnv1a64:{hash:016x}")
}
