//! The implementer's loop: one task, one worktree, one report.
//!
//! # What this is
//!
//! One implementer run. [`Task`] is what the item file gives the run - its text,
//! its scope, its acceptance commands, its skills - and [`Implementer::step`] is
//! one thing the run does: run a repl cell, read the tree, write it, run a gate,
//! commit. Each step is admitted through the implementer role
//! ([`Role::admit`](crate::Role::admit)) before the [`Worker`] sees it, so the
//! grant is what decides reach and this module is what decides order.
//!
//! The model's own surface is one tool, the repl (`SPEC.md` section 2). This
//! module is not that surface and does not replace it: `automata-agent` owns the turn
//! loop, `automata-kernel` owns the kernel and the Python namespaces, and `automata-tools`
//! owns dispatch. What is here is the implementer's *policy* around a turn: the
//! ceilings, the evidence, the commit rule and the report.
//!
//! # The implementer as a delegate
//!
//! `A6.5`'s runtime is what starts a child: the parent's `agent.spawn` proof,
//! the child's `Subagent` proof, a `Brief` and a `ChildSpec`. This type is what
//! the child runs. The seam between the two is [`Task`], because this crate
//! cannot name the delegate runtime's types without depending on them: the
//! parent builds its brief from `Task::text` (the task), `Task::scope` and
//! `Task::acceptance` (the two lists), and `Task::skills` (a third list), so
//! the delegates crate's `Brief::from_task` copies the skills as a list as well
//! as inside the item text the brief already carries. The `Subagent` proof is
//! the same value [`Implementer::delegate`] takes, so the admission the parent
//! performed and the loop the child runs read one role table.
//!
//! # The two ceilings
//!
//! A run stops at a step ceiling or a time ceiling ([`Ceiling`]). The ceiling
//! counts *attempts*, not effects: a model that keeps proposing a refused step
//! still spends its budget, so a refusal cannot become a spin. The ceiling is
//! checked before the step and never by [`Implementer::finish`], because a run
//! that stopped must still be able to report - that is what stopping is for.
//!
//! # Commit as soon as the tree is coherent
//!
//! After a gate passes over edits that are not committed, the next write is
//! refused with [`Declined::CommitFirst`]. "The first green build is a commit,
//! not the start of a paragraph" is therefore a rule a function enforces, not a
//! sentence in a prompt that a run can ignore on its way to a second edit.
//!
//! # The report is derived, then checked
//!
//! The report schema (`SPEC.md` section 11 and the implementer's prompt) has
//! eight fields, and only three of them are the model's words: `summary`,
//! `suggestions` and `questions`, which arrive as a [`Closing`]. The other five
//! are computed from the record:
//!
//! | field | where it comes from |
//! |---|---|
//! | `outcome` | `in-review` only when a commit exists, every acceptance command ran, every exit was zero, no ceiling was reached and no green gate is left uncommitted |
//! | `commit` | the last commit the worker reported |
//! | `files` | every file the commits touched, plus what the tree still holds |
//! | `evidence` | every acceptance command and the last exit code it printed |
//! | `deviations` | every changed path neither a scope pattern nor an exclusive key covers |
//!
//! This is `SPEC.md` section 4 applied to the report itself: bookkeeping that a
//! function can compute is never asked of a model. A model cannot omit a
//! deviation it made, and a report cannot claim `in-review` without the commit
//! and the exit codes to back it. `ADR-0013` records the split - five fields
//! derived, three written - and the implementer's prompt (v3) describes the
//! closing rather than the whole object.
//!
//! # The outcome vocabulary, and the transition that is not here
//!
//! The report's outcome is `in-review` or `blocked`, the two values the role's
//! schema has carried since `A6.1`. The item's Work says "`open` with a blocking
//! reason", which is the *board state* that report produces: a worker proposes,
//! and the coordinator applies (`SPEC.md` section 10). So the mapping is
//! `blocked` -> `open`, performed by the board, not by this type. Nothing here
//! takes an item state, writes a board file or asks a person: [`Step`] has no
//! such variant, and a write under the board's `todo/` is refused with
//! [`Declined::Board`]. The implementer reports; it does not move the item.
//!
//! # Dirty tree, and what the report owes the reader
//!
//! [`Implementer::finish`] asks the worker which paths are still uncommitted,
//! because only the tree's owner can answer that and a repl cell can write a
//! file the loop never saw as a step. When the list is not empty the summary
//! says so with the paths: "Clean tree at the end, or the report says why" is a
//! property of the output, not a hope about the run.
//!
//! # What this is not
//!
//! No I/O, no process, no model call: the [`Worker`] owns all of that. No
//! clock but `Instant::now` for the time ceiling. And no containment claim: the
//! relative-path check on every step, and the board-directory refusal on a
//! write, are
//! guardrails against a mistyped path, while landlock and the permission broker
//! are the boundary (`SPEC.md` section 13). This module says what an implementer
//! may be handed; `automata-sandbox` and `automata-permissions` are what make reaching
//! outside it fail.

use std::fmt;
use std::fmt::Write as _;
use std::time::Instant;

use automata_core::WORKSPACE_MARKER;
use serde_json::{Value, json};

use crate::capability::{Capability, ReadCapability, RunCapability, WriteCapability};
use crate::grant::{Admitted, Refusal};
use crate::role::{Role, RoleId, RoleRecord, Subagent};
use crate::schema::{SchemaError, Validated};
use crate::session::Session;

/// The item an implementer works, and everything its file gives the run.
///
/// The item file is the whole brief: [`Task::text`] is the file, so the loop
/// never has to look one up, and [`Task::scope`], [`Task::exclusive`],
/// [`Task::acceptance`] and [`Task::skills`] are the fields the brief and the
/// evidence are built from. The skills travel as a list as well as in the text:
/// the delegates crate's `Brief::from_task` copies [`Task::skills`] into the
/// brief's own skills section, so dropping one here drops one there.
///
/// This is *data*, not a gate. Empty fields are refused by
/// [`Implementer::delegate`] and [`Implementer::session`], the two places that
/// need the claims, rather than by the setters: the coordinator can read an item
/// before it is complete, and a type that refused half a file would push the
/// refusal one step away from the reader.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Task {
    item: String,
    text: String,
    scope: Vec<String>,
    exclusive: Vec<String>,
    acceptance: Vec<String>,
    skills: Vec<String>,
}

impl Task {
    /// A task with an item and its file, and nothing else yet.
    #[must_use]
    pub fn new(item: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            item: item.into(),
            text: text.into(),
            scope: Vec::new(),
            exclusive: Vec::new(),
            acceptance: Vec::new(),
            skills: Vec::new(),
        }
    }

    /// Add the paths or globs the item says the run may touch.
    #[must_use]
    pub fn with_scope<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.scope.extend(entries.into_iter().map(Into::into));
        self
    }

    /// Add the census-owned keys the item claims, such as `Cargo.toml`.
    ///
    /// The board's second path claim: an item whose scope is its source files
    /// and whose exclusive list is `[Cargo.lock]` may change both, and the
    /// merge gate reads both. The loop reads both for the same reason - a
    /// deviation is a path *neither* claim covers.
    #[must_use]
    pub fn with_exclusive<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.exclusive.extend(entries.into_iter().map(Into::into));
        self
    }

    /// Add the commands the item's evidence list names.
    #[must_use]
    pub fn with_acceptance<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.acceptance.extend(entries.into_iter().map(Into::into));
        self
    }

    /// Add the skills the item names, which are the only ones a step may call.
    #[must_use]
    pub fn with_skills<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.skills.extend(entries.into_iter().map(Into::into));
        self
    }

    /// The item's id, as the board and the report name it.
    #[must_use]
    pub fn item(&self) -> &str {
        &self.item
    }

    /// The item's file, in full.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The declared scope, as patterns in the board's language.
    #[must_use]
    pub fn scope(&self) -> &[String] {
        &self.scope
    }

    /// The census-owned keys the item claims.
    #[must_use]
    pub fn exclusive(&self) -> &[String] {
        &self.exclusive
    }

    /// The acceptance commands, in the order the item lists them.
    #[must_use]
    pub fn acceptance(&self) -> &[String] {
        &self.acceptance
    }

    /// The skills the item names.
    #[must_use]
    pub fn skills(&self) -> &[String] {
        &self.skills
    }

    /// Whether a path is one the item declared: its scope or an exclusive key.
    ///
    /// The language is `scripts/coord/dispatch.py`'s, because two matchers of
    /// one scope language drift and the board's is the one that gates a merge:
    /// a directory prefix (`crates/x/**`), a suffix glob (`src/fs*.rs`) or an
    /// exact path, with a bare name matching at any depth. `*` crosses `/`, as
    /// `fnmatchcase` does; `[...]` is not part of the language and matches
    /// literally. Both claims are read, which is what makes the deviation set
    /// the board's `scope_problems` set rather than a narrower one.
    #[must_use]
    pub fn in_scope(&self, path: &str) -> bool {
        self.scope
            .iter()
            .chain(self.exclusive.iter())
            .any(|pattern| glob_matches(pattern, path))
    }
}

/// How many steps, and until when, a run may go.
///
/// Both ceilings are absolute: a run does not extend its own budget, and there
/// is no reset. A zero step ceiling is refused when the loop is built, because
/// a run that may do nothing is a configuration mistake rather than a policy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ceiling {
    steps: u32,
    deadline: Option<Instant>,
}

impl Ceiling {
    /// A ceiling of `steps` steps and no clock.
    #[must_use]
    pub const fn steps(steps: u32) -> Self {
        Self {
            steps,
            deadline: None,
        }
    }

    /// A ceiling of `steps` steps or `deadline`, whichever comes first.
    #[must_use]
    pub const fn until(steps: u32, deadline: Instant) -> Self {
        Self {
            steps,
            deadline: Some(deadline),
        }
    }

    /// How many steps the run may attempt.
    #[must_use]
    pub const fn limit(&self) -> u32 {
        self.steps
    }

    /// The wall-clock deadline, when the caller set one.
    #[must_use]
    pub const fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Which ceiling, if either, `used` attempts have reached.
    fn halt(&self, used: u32) -> Option<Halt> {
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Some(Halt::Time);
        }
        if used >= self.steps {
            return Some(Halt::Steps { limit: self.steps });
        }
        None
    }
}

/// The ceiling that stopped a run, once one has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Halt {
    /// The step ceiling.
    Steps { limit: u32 },
    /// The time ceiling.
    Time,
}

impl Halt {
    /// Why the run stopped, in the report's words.
    fn reason(self) -> String {
        match self {
            Self::Steps { limit } => format!("the step ceiling of {limit} was reached"),
            Self::Time => String::from("the time ceiling was reached"),
        }
    }
}

/// One thing an implementer run does.
///
/// Ten variants, one per capability the implementer's grant holds for work on
/// the tree, and no eleventh: there is no variant that asks a person a question
/// and none that moves a work item. That absence is the structural half of "the
/// implementer cannot ask the user and cannot transition the item"; the other
/// half is [`Declined::Board`], which refuses the file a transition would edit.
///
/// The model's surface is the repl; a step is what the harness does with the
/// answer, not a tool schema offered to the model.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Step {
    /// Run one repl cell.
    Repl {
        /// The Python the model wrote.
        code: String,
    },
    /// Read one file.
    Read {
        /// The path, relative to the worktree.
        path: String,
    },
    /// List one directory.
    List {
        /// The path, relative to the worktree.
        path: String,
    },
    /// Create or replace one file.
    Write {
        /// The path, relative to the worktree.
        path: String,
        /// The bytes to write.
        contents: String,
    },
    /// Replace one occurrence of a string in one file.
    ///
    /// The shape of `fs.edit`: a `find` that must occur, and its replacement.
    /// The kernel also takes an occurrence index; a step names none, so an edit
    /// for which `find` occurs twice is refused by the worker rather than
    /// guessed at here.
    Edit {
        /// The path, relative to the worktree.
        path: String,
        /// The text to find.
        find: String,
        /// The text that replaces it.
        replace: String,
    },
    /// Move or rename one path.
    Move {
        /// The path that exists.
        from: String,
        /// The path it becomes.
        to: String,
    },
    /// Delete one path.
    Delete {
        /// The path, relative to the worktree.
        path: String,
    },
    /// Run one of the item's acceptance commands.
    Gate {
        /// The command, verbatim from the item's evidence list.
        command: String,
    },
    /// Call one of the item's skills.
    Skill {
        /// The skill's name, verbatim from the item's `skills` field.
        name: String,
    },
    /// Commit what the tree holds.
    Commit {
        /// The message the commit is made with.
        message: String,
    },
}

impl Step {
    /// The capability this step is admitted through.
    ///
    /// A total mapping, one variant to one capability, which is what lets the
    /// loop say that a step cannot happen without the grant having answered.
    const fn capability(&self) -> Capability {
        match self {
            Self::Repl { .. } => Capability::Run(RunCapability::ProcExec),
            Self::Read { .. } => Capability::Read(ReadCapability::FsRead),
            Self::List { .. } => Capability::Read(ReadCapability::FsList),
            Self::Write { .. } => Capability::Write(WriteCapability::FsWrite),
            Self::Edit { .. } => Capability::Write(WriteCapability::FsEdit),
            Self::Move { .. } => Capability::Write(WriteCapability::FsMove),
            Self::Delete { .. } => Capability::Write(WriteCapability::FsDelete),
            Self::Gate { .. } => Capability::Run(RunCapability::GateRun),
            Self::Skill { .. } => Capability::Run(RunCapability::SkillCall),
            Self::Commit { .. } => Capability::Write(WriteCapability::GitWrite),
        }
    }

    /// Whether this step changes the tree.
    ///
    /// A commit does not: it records what is already there, which is why the
    /// commit-first rule lets a commit through and refuses the write after it.
    const fn writes(&self) -> bool {
        matches!(
            self,
            Self::Write { .. } | Self::Edit { .. } | Self::Move { .. } | Self::Delete { .. }
        )
    }
}

/// The run's executor: the repl, the tree, the gates and git.
///
/// Every method takes the [`Admitted`] proof the loop minted for it. A worker
/// that performed the effect without the proof would be outside what this crate
/// can claim - the same sentence its module doc says about the broker - and the
/// signature is what makes forgetting it a compile error rather than a review
/// finding.
///
/// `read` and `list` return what the model should see next and the loop drops
/// it: the conversation is `automata-agent`'s, and this type does not keep a context.
pub trait Worker {
    /// Run one repl cell to completion.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the kernel could not run it or the cell raised.
    fn repl(&mut self, granted: &Admitted, code: &str) -> Result<(), WorkerError>;

    /// Read one file, as the model should see it.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the file cannot be read.
    fn read(&mut self, granted: &Admitted, path: &str) -> Result<String, WorkerError>;

    /// List one directory.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the directory cannot be listed.
    fn list(&mut self, granted: &Admitted, path: &str) -> Result<Vec<String>, WorkerError>;

    /// Create or replace one file.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the write fails.
    fn write(&mut self, granted: &Admitted, path: &str, contents: &str) -> Result<(), WorkerError>;

    /// Replace one occurrence of `find` with `replace` in one file.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the edit fails.
    fn edit(
        &mut self,
        granted: &Admitted,
        path: &str,
        find: &str,
        replace: &str,
    ) -> Result<(), WorkerError>;

    /// Move or rename one path.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the move fails.
    fn move_path(&mut self, granted: &Admitted, from: &str, to: &str) -> Result<(), WorkerError>;

    /// Delete one path.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the delete fails.
    fn delete(&mut self, granted: &Admitted, path: &str) -> Result<(), WorkerError>;

    /// Run one command and return its exit code.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the command could not be run at all, which is a
    /// finding rather than an exit code.
    fn gate(&mut self, granted: &Admitted, command: &str) -> Result<i32, WorkerError>;

    /// Call one skill.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when the skill cannot be activated or failed.
    fn skill(&mut self, granted: &Admitted, name: &str) -> Result<(), WorkerError>;

    /// Commit the tree and report what the commit contains.
    ///
    /// The files are the worker's answer because the worker is the one that
    /// knows what was staged, and a repl cell can have written a path the loop
    /// never saw. A commit with no files is refused by the loop.
    ///
    /// The answer is a [`RunCommit`], not a `Commit`:
    /// the implementer reports a sha and the paths it contains, while a review
    /// is dispatched against a frozen id.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when git refuses the commit.
    fn commit(&mut self, granted: &Admitted, message: &str) -> Result<RunCommit, WorkerError>;

    /// The paths the tree still holds uncommitted.
    ///
    /// # Errors
    ///
    /// [`WorkerError`] when git cannot answer.
    fn dirty(&mut self, granted: &Admitted) -> Result<Vec<String>, WorkerError>;
}

/// One commit the implementer's run made: its sha, and the files it contains.
///
/// This is the implementer's commit, and it is deliberately not named `Commit`.
/// The crate root's `Commit` is
/// `reviewer::Commit`, the full 40- or 64-character
/// id a review is frozen at; this type is the worker's answer to
/// [`Worker::commit`], a sha plus the paths the commit touched. The two have
/// different constructors and different jobs, so they have different names:
/// a caller that reads the root `Commit` as this type has misread it.
///
/// ```compile_fail,E0432
/// // The implementer's commit has exactly one name, and it is not `Commit`.
/// use automata_roles::implementer::Commit;
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RunCommit {
    sha: String,
    files: Vec<String>,
}

impl RunCommit {
    /// A commit as the worker reports it.
    #[must_use]
    pub fn new<S: Into<String>>(
        sha: impl Into<String>,
        files: impl IntoIterator<Item = S>,
    ) -> Self {
        Self {
            sha: sha.into(),
            files: files.into_iter().map(Into::into).collect(),
        }
    }

    /// The commit's sha.
    #[must_use]
    pub fn sha(&self) -> &str {
        &self.sha
    }

    /// The paths the commit contains.
    #[must_use]
    pub fn files(&self) -> &[String] {
        &self.files
    }
}

/// One acceptance command and the exit code it last printed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Evidence {
    cmd: String,
    exit: i32,
}

impl Evidence {
    /// The command, verbatim from the item's evidence list.
    #[must_use]
    pub fn cmd(&self) -> &str {
        &self.cmd
    }

    /// The exit code of its last run.
    #[must_use]
    pub const fn exit(&self) -> i32 {
        self.exit
    }
}

/// What the report says about the run.
///
/// Two values, which are the two the implementer's schema has carried since
/// `A6.1`. [`Outcome::Blocked`] is what the coordinator turns into the item
/// state `open`; the transition itself is the board's (`SPEC.md` section 10).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// There is a commit, every acceptance command ran, and every exit was zero.
    InReview,
    /// Something is missing, and the reasons are [`Report::blocking`].
    Blocked,
}

impl Outcome {
    /// The word the schema and the report use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InReview => "in-review",
            Self::Blocked => "blocked",
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The model's half of the report: the three fields that are words.
///
/// `summary` is refused when it is blank, because an empty answer is the one
/// failure the report exists to prevent. `suggestions` and `questions` are
/// non-blocking by contract: a question is what a human would have to answer,
/// and asking one is a line in a report, never a wait.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Closing {
    summary: String,
    suggestions: Vec<String>,
    questions: Vec<String>,
}

impl Closing {
    /// A closing whose summary is `summary`.
    ///
    /// # Errors
    ///
    /// [`LoopError::EmptySummary`] when it is empty or whitespace only.
    pub fn of(summary: impl Into<String>) -> Result<Self, LoopError> {
        let summary = summary.into();
        if summary.trim().is_empty() {
            return Err(LoopError::EmptySummary);
        }
        Ok(Self {
            summary: summary.trim().to_owned(),
            suggestions: Vec::new(),
            questions: Vec::new(),
        })
    }

    /// Add the work that belongs to another item.
    #[must_use]
    pub fn with_suggestions<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.suggestions.extend(trimmed(entries));
        self
    }

    /// Add the questions a coordinator would have to take to a person.
    #[must_use]
    pub fn with_questions<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.questions.extend(trimmed(entries));
        self
    }

    /// What the run has to say, in its own words.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// The suggestions the run filed, with `"none"` normalised to empty.
    #[must_use]
    pub fn suggestions(&self) -> &[String] {
        &self.suggestions
    }

    /// The questions the run filed, with `"none"` normalised to empty.
    #[must_use]
    pub fn questions(&self) -> &[String] {
        &self.questions
    }
}

/// What went wrong when a model's closing did not match the contract.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ClosingError {
    /// The answer is not one JSON object.
    NotJson,
    /// The object carries a field the closing does not own.
    UnknownField {
        /// The field name.
        field: String,
    },
    /// The `summary` is missing or blank.
    EmptySummary,
    /// A list field is missing or not a list of strings.
    WrongField {
        /// The field name.
        field: String,
    },
}

impl core::fmt::Display for ClosingError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotJson => formatter.write_str("the closing is not one JSON object"),
            Self::UnknownField { field } => {
                write!(formatter, "the closing carries unknown field `{field}`")
            }
            Self::EmptySummary => formatter.write_str("the closing summary is empty"),
            Self::WrongField { field } => {
                write!(
                    formatter,
                    "the closing field `{field}` is not a list of strings"
                )
            }
        }
    }
}

impl std::error::Error for ClosingError {}

/// A final answer with a closing at its end, and the prose before it.
///
/// The implementer prompt asks for the closing alone, but a session model
/// sometimes answers the user in prose and then appends a fenced closing block.
/// The report path keeps [`Closing::parse`] strict; this split exists for the
/// transcript renderer, which must not lose the prose to show the closing.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClosingAnswer {
    prose: String,
    closing: Closing,
}

impl ClosingAnswer {
    /// The answer before the closing block, trimmed; empty when the answer was
    /// only the closing.
    #[must_use]
    pub fn prose(&self) -> &str {
        &self.prose
    }

    /// The closing parsed from the tail of the answer.
    #[must_use]
    pub const fn closing(&self) -> &Closing {
        &self.closing
    }

    /// Split into the prose and the closing.
    #[must_use]
    pub fn into_parts(self) -> (String, Closing) {
        (self.prose, self.closing)
    }
}

impl Closing {
    /// Parse the implementer's closing from the model's final text.
    ///
    /// The prompt asks for one JSON object with `summary`, `suggestions` and
    /// `questions`; a fenced code block around it is accepted because models
    /// wrap JSON that way. Any other field is refused rather than ignored, and a
    /// list entry of `"none"` (the prompt's spelling for "checked and empty")
    /// is dropped so the report and the rendered closing agree.
    ///
    /// # Errors
    ///
    /// [`ClosingError`] naming the first mismatch: not a JSON object, an unknown
    /// field, an empty summary, or a list field that is not a list of strings.
    pub fn parse(text: &str) -> Result<Self, ClosingError> {
        let trimmed = strip_fence(text.trim());
        let value: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|_| ClosingError::NotJson)?;
        let object = value.as_object().ok_or(ClosingError::NotJson)?;
        for field in object.keys() {
            if !matches!(field.as_str(), "summary" | "suggestions" | "questions") {
                return Err(ClosingError::UnknownField {
                    field: field.clone(),
                });
            }
        }
        let summary = object
            .get("summary")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if summary.trim().is_empty() {
            return Err(ClosingError::EmptySummary);
        }
        let list = |field: &str| -> Result<Vec<String>, ClosingError> {
            let Some(raw) = object.get(field) else {
                return Err(ClosingError::WrongField {
                    field: field.to_owned(),
                });
            };
            let items = raw.as_array().ok_or_else(|| ClosingError::WrongField {
                field: field.to_owned(),
            })?;
            let mut out = Vec::new();
            for item in items {
                let entry = item.as_str().ok_or_else(|| ClosingError::WrongField {
                    field: field.to_owned(),
                })?;
                let entry = entry.trim();
                if !entry.is_empty() && !entry.eq_ignore_ascii_case("none") {
                    out.push(entry.to_owned());
                }
            }
            Ok(out)
        };
        Ok(Self {
            summary: summary.trim().to_owned(),
            suggestions: list("suggestions")?,
            questions: list("questions")?,
        })
    }

    /// Parse the closing from an answer that may carry prose before a trailing
    /// fenced closing block.
    ///
    /// A whole answer that is a closing keeps the strict [`Closing::parse`]
    /// rules. Otherwise only a final fenced `json`/`jsonc` block at the very
    /// end of the answer is considered, and the text before it is returned as
    /// the prose. An arbitrary `{...}` inside prose or an earlier code example
    /// is never treated as a closing.
    ///
    /// # Errors
    ///
    /// [`ClosingError`] from the closing parse, or [`ClosingError::NotJson`]
    /// when the answer has no trailing closing block.
    pub fn parse_answer(text: &str) -> Result<ClosingAnswer, ClosingError> {
        match Self::parse(text) {
            Ok(closing) => Ok(ClosingAnswer {
                prose: String::new(),
                closing,
            }),
            Err(first) => {
                let Some((prose, body)) = trailing_fence(text) else {
                    return Err(first);
                };
                let closing = Self::parse(body)?;
                Ok(ClosingAnswer {
                    prose: prose.trim().to_owned(),
                    closing,
                })
            }
        }
    }
}

/// Strip one surrounding Markdown code fence, when the answer has one.
///
/// Only an untagged fence or a `json`/`jsonc` fence is stripped: a closing
/// pasted inside a Python example is still Python, not the JSON contract.
fn strip_fence(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let Some(newline) = rest.find('\n') else {
        return text;
    };
    let tag = rest[..newline].trim();
    if !matches!(tag, "" | "json" | "jsonc") {
        return text;
    }
    let body = &rest[newline + 1..];
    body.strip_suffix("```").map_or(text, str::trim)
}

/// Find a fenced `json`/`jsonc` block that ends the answer.
///
/// Returns the prose before the opening fence and the block's body. The
/// closing fence must be the last non-whitespace line, so an example fence in
/// earlier prose cannot be mistaken for the closing.
fn trailing_fence(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_end();
    if !trimmed.ends_with("```") {
        return None;
    }
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut offset = 0;
    for part in trimmed.split_inclusive('\n') {
        let line = part.strip_suffix('\n').unwrap_or(part);
        lines.push((offset, line));
        offset += part.len();
    }
    let (close_offset, close_line) = *lines.last()?;
    if close_line.trim() != "```" {
        return None;
    }
    for &(start, line) in lines[..lines.len().saturating_sub(1)].iter().rev() {
        let Some(rest) = line.trim_start().strip_prefix("```") else {
            continue;
        };
        let tag = rest.trim();
        if !matches!(tag, "" | "json" | "jsonc") {
            return None;
        }
        let opening_end = start + line.len() + 1;
        if opening_end > close_offset {
            return None;
        }
        return Some((&text[..start], &trimmed[opening_end..close_offset]));
    }
    None
}

/// Why the loop refused a step.
///
/// A refusal is what the model is told and can act on, the way
/// [`Refusal`] is for a capability. It costs a step: the ceiling
/// counts attempts, so a refusal is not a free retry.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Declined {
    /// The step ceiling is reached.
    StepsReached {
        /// The ceiling that was set.
        limit: u32,
    },
    /// The time ceiling is reached.
    TimeReached,
    /// The command is not one of the item's acceptance commands.
    NotAcceptance {
        /// What the run asked to run.
        command: String,
        /// The commands the item's evidence list names.
        acceptance: Vec<String>,
    },
    /// A gate passed over uncommitted edits, and the next write waits.
    CommitFirst,
    /// A commit needs a message.
    EmptyMessage,
    /// A path the run may not read, list or write: not relative to the
    /// worktree, or a directory a write may not replace.
    Path {
        /// The path as it was offered.
        path: String,
        /// Why it was refused, as a clause.
        reason: String,
    },
    /// A write to a work item file, which is a transition by another name.
    Board {
        /// The path as it was offered.
        path: String,
    },
    /// The skill is not one the item names.
    UndeclaredSkill {
        /// What the run asked to call.
        name: String,
        /// The skills the item's `skills` field names.
        skills: Vec<String>,
    },
    /// The worker reported a commit sha that is not a sha.
    BadCommit {
        /// What the worker returned.
        sha: String,
    },
    /// The worker reported a commit containing nothing.
    EmptyCommit,
    /// The role refused a capability its own step table says it holds.
    ///
    /// This is a defect in the role definition, not something the model did;
    /// `tests` in this module assert it cannot happen for any step.
    Refused(Refusal),
    /// The worker could not perform the step.
    Worker(WorkerError),
}

impl Declined {
    /// The dotted name a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::StepsReached { .. } => "implementer.steps",
            Self::TimeReached => "implementer.time",
            Self::NotAcceptance { .. } => "implementer.not_acceptance",
            Self::CommitFirst => "implementer.commit_first",
            Self::EmptyMessage => "implementer.empty_message",
            Self::Path { .. } => "implementer.path",
            Self::Board { .. } => "implementer.board",
            Self::UndeclaredSkill { .. } => "implementer.undeclared_skill",
            Self::BadCommit { .. } => "implementer.bad_commit",
            Self::EmptyCommit => "implementer.empty_commit",
            Self::Refused(_) => "implementer.refused",
            Self::Worker(_) => "implementer.worker",
        }
    }

    /// What the model is told, and what to do instead.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::StepsReached { limit } => {
                format!("the step ceiling of {limit} is reached; stop and report what you have")
            }
            Self::TimeReached => String::from("the time ceiling is reached; stop and report"),
            Self::NotAcceptance {
                command,
                acceptance,
            } => format!(
                "`{command}` is not one of the item's acceptance commands ({}); the evidence is \
                 exactly the item's list",
                acceptance.join(", ")
            ),
            Self::CommitFirst => String::from(
                "a gate passed and the tree is not committed; commit before changing anything else",
            ),
            Self::EmptyMessage => String::from("a commit needs a message"),
            Self::Path { path, reason } => {
                format!("`{path}` is not a path this run writes: {reason}")
            }
            Self::Board { path } => format!(
                "`{path}` is a work item file; an implementer reports, and the coordinator moves \
                 the item"
            ),
            Self::UndeclaredSkill { name, skills } => format!(
                "`{name}` is not one of the item's skills ({}); a skill the item did not name is \
                 not loaded for this run",
                skills.join(", ")
            ),
            Self::BadCommit { sha } => {
                format!("`{sha}` is not a commit sha; a sha is 7 to 40 hexadecimal digits")
            }
            Self::EmptyCommit => {
                String::from("the commit contains no files, so nothing was committed")
            }
            Self::Refused(refusal) => format!(
                "the implementer's own grant refused this step: {}",
                refusal.message()
            ),
            Self::Worker(error) => error.to_string(),
        }
    }
}

impl fmt::Display for Declined {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for Declined {}

/// Why a worker could not perform a step.
///
/// A string with a named site rather than a variant per failure: the worker is
/// another crate's, its failures are the operating system's or git's, and the
/// loop only needs to carry them into a refusal the model can read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkerError {
    what: &'static str,
    detail: String,
}

impl WorkerError {
    /// A failure of `what`, described by `detail`.
    #[must_use]
    pub fn new(what: &'static str, detail: impl Into<String>) -> Self {
        Self {
            what,
            detail: detail.into(),
        }
    }

    /// The site that failed, such as `gate`.
    #[must_use]
    pub const fn what(&self) -> &'static str {
        self.what
    }

    /// What went wrong.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for WorkerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}` failed: {}", self.what, self.detail)
    }
}

impl std::error::Error for WorkerError {}

/// Why an implementer run could not be built, or could not be finished.
///
/// The load failures, not the refusals: a task with no scope, a role that is not
/// the implementer, a report that does not match the schema. A step the model
/// may try again is [`Declined`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LoopError {
    /// The role offered is not the implementer's.
    WrongRole {
        /// The role that was offered.
        found: RoleId,
    },
    /// A field the run cannot work without is empty.
    Empty {
        /// Which field, such as `item`.
        field: &'static str,
    },
    /// The item declares no scope, so every write would be a deviation.
    NoScope,
    /// The item's evidence list is empty, so there is nothing to prove.
    NoAcceptance,
    /// The step ceiling is zero, so the run may do nothing.
    ZeroSteps,
    /// The closing summary is empty.
    EmptySummary,
    /// The role refused a capability the loop needed to run or to report.
    Refused(Refusal),
    /// The report does not match the implementer's schema.
    ///
    /// A defect in this module's mapping: the schema is fixed by `A6.1` and the
    /// report is built from the same fields. The variant exists so a mapping
    /// error is a typed failure rather than a panic.
    Schema(SchemaError),
    /// The worker could not answer when the report needed it.
    Worker(WorkerError),
}

impl LoopError {
    /// The dotted name a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::WrongRole { .. } => "implementer.wrong_role",
            Self::Empty { .. } => "implementer.empty",
            Self::NoScope => "implementer.no_scope",
            Self::NoAcceptance => "implementer.no_acceptance",
            Self::ZeroSteps => "implementer.zero_steps",
            Self::EmptySummary => "implementer.empty_summary",
            Self::Refused(_) => "implementer.refused",
            Self::Schema(_) => "implementer.schema",
            Self::Worker(_) => "implementer.worker",
        }
    }
}

impl fmt::Display for LoopError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongRole { found } => write!(
                formatter,
                "the implementer's loop was given the {found} role; only an implementer runs it"
            ),
            Self::Empty { field } => write!(formatter, "the task's `{field}` is empty"),
            Self::NoScope => formatter.write_str(
                "the item declares neither a scope nor an exclusive key; every write would be \
                 a deviation and no reviewer could tell the work from a stray edit",
            ),
            Self::NoAcceptance => formatter.write_str(
                "the item's evidence list is empty; a run with nothing to prove cannot be \
                 in-review",
            ),
            Self::ZeroSteps => formatter.write_str("the step ceiling is zero"),
            Self::EmptySummary => formatter.write_str("the report's summary is empty"),
            Self::Refused(refusal) => write!(formatter, "the role refused the loop: {refusal}"),
            Self::Schema(error) => {
                write!(formatter, "the report does not match its schema: {error}")
            }
            Self::Worker(error) => write!(formatter, "the report could not be finished: {error}"),
        }
    }
}

impl std::error::Error for LoopError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Refused(refusal) => Some(refusal),
            Self::Schema(error) => Some(error),
            Self::Worker(error) => Some(error),
            _ => None,
        }
    }
}

/// The implementer's run: the task, the ceilings and the record the report is
/// derived from.
///
/// Built by [`Implementer::delegate`] or [`Implementer::session`], from the
/// proof that the role may be invoked at that site: a delegate's
/// [`Subagent`] or a session's [`Session`]. There is no
/// constructor that takes a bare [`Role`], so a plan agent or a reviewer cannot
/// be handed a loop by a caller that did not go through the invocation table.
///
/// The loop keeps counts, not content: the evidence exit codes, the commits and
/// their files, and the repl's own output is the worker's (and the model's)
/// business.
#[derive(Clone, Debug)]
pub struct Implementer {
    task: Task,
    role: Role,
    ceiling: Ceiling,
    steps: u32,
    edited: bool,
    coherent: bool,
    halt: Option<Halt>,
    evidence: Vec<Evidence>,
    commits: Vec<RunCommit>,
}

impl Implementer {
    /// The loop a delegate dispatch runs.
    ///
    /// # Errors
    ///
    /// [`LoopError::WrongRole`] when the subagent is not the implementer, and
    /// the task and ceiling checks [`Implementer::session`] lists.
    pub fn delegate(task: Task, ceiling: Ceiling, role: &Subagent) -> Result<Self, LoopError> {
        Self::build(task, ceiling, role.role().clone())
    }

    /// The loop a person's session runs, when the implementer is the main agent.
    ///
    /// # Errors
    ///
    /// [`LoopError::WrongRole`] for a session whose main agent is not the
    /// implementer, [`LoopError::Empty`] for an empty item or file,
    /// [`LoopError::NoScope`] and [`LoopError::NoAcceptance`] for the two claims
    /// the report is derived from, and [`LoopError::ZeroSteps`].
    pub fn session(task: Task, ceiling: Ceiling, session: &Session) -> Result<Self, LoopError> {
        Self::build(task, ceiling, session.main().clone())
    }

    /// The one constructor, after the proof has been read.
    fn build(task: Task, ceiling: Ceiling, role: Role) -> Result<Self, LoopError> {
        if role.id() != RoleId::Implementer {
            return Err(LoopError::WrongRole { found: role.id() });
        }
        if task.item.trim().is_empty() {
            return Err(LoopError::Empty { field: "item" });
        }
        if task.text.trim().is_empty() {
            return Err(LoopError::Empty { field: "text" });
        }
        if task.scope.is_empty() && task.exclusive.is_empty() {
            return Err(LoopError::NoScope);
        }
        if task.acceptance.is_empty() {
            return Err(LoopError::NoAcceptance);
        }
        if ceiling.steps == 0 {
            return Err(LoopError::ZeroSteps);
        }
        Ok(Self {
            task,
            role,
            ceiling,
            steps: 0,
            edited: false,
            coherent: false,
            halt: None,
            evidence: Vec::new(),
            commits: Vec::new(),
        })
    }

    /// The item and its claims.
    #[must_use]
    pub const fn task(&self) -> &Task {
        &self.task
    }

    /// What a run records about the role it ran under.
    #[must_use]
    pub fn record(&self) -> RoleRecord {
        self.role.record()
    }

    /// How many steps have been attempted, refused ones included.
    #[must_use]
    pub const fn steps(&self) -> u32 {
        self.steps
    }

    /// The acceptance commands that have run, in the order they first ran.
    #[must_use]
    pub fn evidence(&self) -> &[Evidence] {
        &self.evidence
    }

    /// The commits the run made, oldest first.
    #[must_use]
    pub fn commits(&self) -> &[RunCommit] {
        &self.commits
    }

    /// Run one step under the implementer's authority.
    ///
    /// The ceiling is checked first and counts this attempt. Then the step's
    /// own preconditions: a gate is one of the item's commands, a skill is one
    /// of the item's skills, a write is a relative path that is neither the
    /// repository's `.git` nor the board's `todo/` directory. Only then is the
    /// capability admitted and the worker called.
    ///
    /// # Errors
    ///
    /// [`Declined`] for the ceiling, a precondition, a refused capability or a
    /// failed worker call.
    pub fn step<W: Worker>(&mut self, step: Step, worker: &mut W) -> Result<(), Declined> {
        if let Some(halt) = self.ceiling.halt(self.steps) {
            self.halt = Some(halt);
            return Err(match halt {
                Halt::Steps { limit } => Declined::StepsReached { limit },
                Halt::Time => Declined::TimeReached,
            });
        }
        self.steps += 1;

        match &step {
            Step::Gate { command } => {
                if !self.task.acceptance.iter().any(|entry| entry == command) {
                    return Err(Declined::NotAcceptance {
                        command: command.clone(),
                        acceptance: self.task.acceptance.clone(),
                    });
                }
            }
            Step::Skill { name } => {
                if !self.task.skills.iter().any(|entry| entry == name) {
                    return Err(Declined::UndeclaredSkill {
                        name: name.clone(),
                        skills: self.task.skills.clone(),
                    });
                }
            }
            Step::Write { path, .. } | Step::Edit { path, .. } | Step::Delete { path } => {
                check_write_path(path)?;
            }
            Step::Move { from, to } => {
                check_write_path(from)?;
                check_write_path(to)?;
            }
            Step::Read { path } | Step::List { path } => {
                check_relative_path(path)?;
            }
            Step::Commit { message } => {
                if message.trim().is_empty() {
                    return Err(Declined::EmptyMessage);
                }
            }
            Step::Repl { .. } => {}
        }

        if self.coherent && step.writes() {
            return Err(Declined::CommitFirst);
        }

        let granted = self
            .role
            .admit(step.capability().name())
            .map_err(Declined::Refused)?;

        match step {
            Step::Repl { code } => worker.repl(&granted, &code).map_err(Declined::Worker)?,
            Step::Read { path } => {
                worker.read(&granted, &path).map_err(Declined::Worker)?;
            }
            Step::List { path } => {
                worker.list(&granted, &path).map_err(Declined::Worker)?;
            }
            Step::Write { path, contents } => {
                worker
                    .write(&granted, &path, &contents)
                    .map_err(Declined::Worker)?;
                self.edited = true;
            }
            Step::Edit {
                path,
                find,
                replace,
            } => {
                worker
                    .edit(&granted, &path, &find, &replace)
                    .map_err(Declined::Worker)?;
                self.edited = true;
            }
            Step::Move { from, to } => {
                worker
                    .move_path(&granted, &from, &to)
                    .map_err(Declined::Worker)?;
                self.edited = true;
            }
            Step::Delete { path } => {
                worker.delete(&granted, &path).map_err(Declined::Worker)?;
                self.edited = true;
            }
            Step::Gate { command } => {
                let exit = worker.gate(&granted, &command).map_err(Declined::Worker)?;
                self.record_evidence(command, exit);
            }
            Step::Skill { name } => worker.skill(&granted, &name).map_err(Declined::Worker)?,
            Step::Commit { message } => {
                let commit = worker
                    .commit(&granted, message.trim())
                    .map_err(Declined::Worker)?;
                self.record_commit(commit)?;
            }
        }
        Ok(())
    }

    /// The evidence the item asked for, and what makes the report blocked.
    ///
    /// A command the item did not list is not evidence, and one it listed but
    /// nobody ran is a blocking gap. The halt, the missing commit and the
    /// uncommitted gate each add their own line, in the order a reader expects.
    fn evidence_and_blocking(
        acceptance: &[String],
        evidence: &[Evidence],
        commits: &[RunCommit],
        halt: Option<Halt>,
        coherent: bool,
    ) -> (Vec<Evidence>, Vec<String>) {
        let evidence: Vec<Evidence> = acceptance
            .iter()
            .filter_map(|command| evidence.iter().find(|entry| entry.cmd == *command).cloned())
            .collect();

        let mut blocking: Vec<String> = Vec::new();
        if let Some(halt) = halt {
            blocking.push(halt.reason());
        }
        if commits.is_empty() {
            blocking.push(String::from("no commit"));
        }
        if coherent {
            blocking.push(String::from(
                "a gate passed and the changes were not committed",
            ));
        }
        let missing: Vec<&str> = acceptance
            .iter()
            .filter(|command| !evidence.iter().any(|entry| entry.cmd == **command))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            blocking.push(format!("acceptance not run: {}", missing.join(", ")));
        }
        let failed: Vec<String> = evidence
            .iter()
            .filter(|entry| entry.exit != 0)
            .map(|entry| format!("{} (exit {})", entry.cmd, entry.exit))
            .collect();
        if !failed.is_empty() {
            blocking.push(format!("acceptance failed: {}", failed.join(", ")));
        }
        (evidence, blocking)
    }

    /// Finish the run and produce the report the coordinator reads.
    ///
    /// The worker is asked for the paths the tree still holds, because the tree
    /// is the worker's: a repl cell can write a file no step named. The report
    /// is then derived, and validated against the implementer's schema before it
    /// is returned - the only way to obtain a [`Report`].
    ///
    /// # Errors
    ///
    /// [`LoopError::Worker`] when the tree cannot be read, [`LoopError::Refused`]
    /// when the role cannot read it, and [`LoopError::Schema`] when this module's
    /// report does not match the role's schema.
    pub fn finish<W: Worker>(self, closing: Closing, worker: &mut W) -> Result<Report, LoopError> {
        let granted = self
            .role
            .admit(Capability::Read(ReadCapability::GitRead).name())
            .map_err(LoopError::Refused)?;
        let dirty = worker.dirty(&granted).map_err(LoopError::Worker)?;

        let mut files: Vec<String> = Vec::new();
        for commit in &self.commits {
            push_unique(&mut files, commit.files());
        }
        push_unique(&mut files, &dirty);

        let (evidence, blocking) = Self::evidence_and_blocking(
            &self.task.acceptance,
            &self.evidence,
            &self.commits,
            self.halt,
            self.coherent,
        );

        let mut summary = closing.summary;
        if !blocking.is_empty() {
            summary = format!("blocked: {}. {summary}", blocking.join("; "));
        }
        if !dirty.is_empty() {
            let _ = write!(
                summary,
                " The tree was not clean at the end: {}.",
                dirty.join(", ")
            );
        }

        let claims: Vec<&str> = self
            .task
            .scope
            .iter()
            .chain(self.task.exclusive.iter())
            .map(String::as_str)
            .collect();
        let deviations: Vec<String> = files
            .iter()
            .filter(|path| !self.task.in_scope(path))
            .map(|path| {
                format!(
                    "{path} is outside the paths the item declared ({})",
                    claims.join(", ")
                )
            })
            .collect();
        let outcome = if blocking.is_empty() {
            Outcome::InReview
        } else {
            Outcome::Blocked
        };
        let commit = self.commits.last().map(|entry| entry.sha.clone());
        let value = json!({
            "outcome": outcome.as_str(),
            "commit": commit.as_deref().unwrap_or_default(),
            "summary": &summary,
            "files": &files,
            "evidence": evidence
                .iter()
                .map(|entry| json!({ "cmd": entry.cmd(), "exit": entry.exit() }))
                .collect::<Vec<Value>>(),
            "deviations": or_none(&deviations),
            "suggestions": or_none(&closing.suggestions),
            "questions": or_none(&closing.questions),
        });
        let proof = self
            .role
            .validate_output(&value)
            .map_err(LoopError::Schema)?;
        Ok(Report {
            proof,
            outcome,
            commit,
            summary,
            files,
            evidence,
            deviations,
            suggestions: closing.suggestions,
            questions: closing.questions,
            blocking,
        })
    }

    /// Record one gate's exit code, replacing an earlier run of the same command.
    ///
    /// The last run wins because the report's evidence is the item's list, not a
    /// log: a command run twice is one line with the exit code the item ends on.
    fn record_evidence(&mut self, command: String, exit: i32) {
        if let Some(entry) = self.evidence.iter_mut().find(|entry| entry.cmd == command) {
            entry.exit = exit;
        } else {
            self.evidence.push(Evidence { cmd: command, exit });
        }
        self.coherent = self.edited && self.all_green();
    }

    /// Record one commit, after checking the worker's answer.
    fn record_commit(&mut self, commit: RunCommit) -> Result<(), Declined> {
        let sha = commit.sha.trim();
        if sha.len() < 7 || sha.len() > 40 || !sha.chars().all(|digit| digit.is_ascii_hexdigit()) {
            return Err(Declined::BadCommit { sha: commit.sha });
        }
        if commit.files.is_empty() {
            return Err(Declined::EmptyCommit);
        }
        self.commits.push(RunCommit {
            sha: sha.to_owned(),
            files: commit.files,
        });
        self.edited = false;
        self.coherent = false;
        Ok(())
    }

    /// Whether every command that has run so far exited zero.
    fn all_green(&self) -> bool {
        !self.evidence.is_empty() && self.evidence.iter().all(|entry| entry.exit == 0)
    }
}

/// What the coordinator reads: one implementer run, checked against its schema.
///
/// Built by [`Implementer::finish`] and nowhere else, so a report that reaches a
/// coordinator has passed the implementer's schema and carries the fields the
/// run actually produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Report {
    proof: Validated,
    outcome: Outcome,
    commit: Option<String>,
    summary: String,
    files: Vec<String>,
    evidence: Vec<Evidence>,
    deviations: Vec<String>,
    suggestions: Vec<String>,
    questions: Vec<String>,
    blocking: Vec<String>,
}

impl Report {
    /// The report as the JSON value the schema checked.
    #[must_use]
    pub const fn value(&self) -> &Value {
        self.proof.value()
    }

    /// What the run is: `in-review` with a commit and complete evidence, or
    /// `blocked` with the reasons in [`Report::blocking`].
    #[must_use]
    pub const fn outcome(&self) -> Outcome {
        self.outcome
    }

    /// The commit the run ends on, when it made one - even when it is blocked
    /// for another reason, so the coordinator can read what exists.
    #[must_use]
    pub fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
    }

    /// The closing summary, with the blocking reasons and any dirty paths the
    /// loop had to add.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// Every path the run changed: the commits' files, then what the tree still
    /// holds.
    #[must_use]
    pub fn files(&self) -> &[String] {
        &self.files
    }

    /// Every acceptance command that ran, in the item's order.
    #[must_use]
    pub fn evidence(&self) -> &[Evidence] {
        &self.evidence
    }

    /// Every changed path neither a scope pattern nor an exclusive key
    /// covers, as a sentence per path.
    #[must_use]
    pub fn deviations(&self) -> &[String] {
        &self.deviations
    }

    /// The work the run says belongs to another item.
    #[must_use]
    pub fn suggestions(&self) -> &[String] {
        &self.suggestions
    }

    /// What a human would have to answer. Non-blocking by contract.
    #[must_use]
    pub fn questions(&self) -> &[String] {
        &self.questions
    }

    /// Why the report is blocked, one sentence per reason. Empty when it is not.
    #[must_use]
    pub fn blocking(&self) -> &[String] {
        &self.blocking
    }
}

/// Refuse a path that is not relative to the worktree.
///
/// The shape every read, listing and write shares: non-empty, relative, no NUL,
/// no component that climbs with `..`, and not the root itself. A guardrail, not
/// containment: the sandbox and the broker are the boundary (`SPEC.md` section
/// 13). What this catches is the mistake that is cheap to catch before the
/// effect, not a caller that wants out.
fn check_relative_path(path: &str) -> Result<(), Declined> {
    let refuse = |reason: &str| {
        Err(Declined::Path {
            path: path.to_owned(),
            reason: reason.to_owned(),
        })
    };
    if path.is_empty() {
        return refuse("the path is empty");
    }
    if path.starts_with('/') {
        return refuse("an absolute path is outside the worktree");
    }
    if path.contains('\0') {
        return refuse("the path contains a NUL byte");
    }
    if path.split('/').any(|part| part == "..") {
        return refuse("the path climbs out of the worktree");
    }
    if components(path).is_empty() {
        return refuse("the path names the worktree root");
    }
    Ok(())
}

/// Refuse a path this loop does not write to.
///
/// The relative-path shape, then the two places that are never a file to edit:
/// the repository's own `.git`, and the board's `todo` directory under the
/// marker, which is a transition by another name. The comparison is made on the
/// path's components after `.` and empty ones are dropped, so a leading `./`, a
/// doubled separator and a `.` component all name the same item file - the
/// board's merge gate reads the cleaned path, and a guardrail that a leading
/// `./` walks past is not the guardrail the doc says.
fn check_write_path(path: &str) -> Result<(), Declined> {
    check_relative_path(path)?;
    let parts = components(path);
    if parts.first() == Some(&".git") {
        return Err(Declined::Path {
            path: path.to_owned(),
            reason: String::from("the repository's own directory is not a file to edit"),
        });
    }
    if parts.first() == Some(&WORKSPACE_MARKER) && parts.get(1) == Some(&"todo") {
        return Err(Declined::Board {
            path: path.to_owned(),
        });
    }
    if path.ends_with('/') {
        return Err(Declined::Path {
            path: path.to_owned(),
            reason: String::from("the path names a directory"),
        });
    }
    Ok(())
}

/// The path's components, with `.` and empty ones dropped.
fn components(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect()
}

/// Whether a path is inside one scope pattern, in the board's language.
///
/// The rule itself lives in `crate::scope_language`, shared with the
/// reviewer's `Scope` so the two halves of the loop cannot read one scope two
/// ways.
fn glob_matches(pattern: &str, path: &str) -> bool {
    crate::scope_language::matches(pattern, path)
}

/// Append `entries` in order, skipping the paths already present.
fn push_unique(files: &mut Vec<String>, entries: &[String]) {
    for entry in entries {
        if !files.contains(entry) {
            files.push(entry.clone());
        }
    }
}

/// The three list fields, where an empty list means "checked and none".
///
/// The implementer's prompt asks for `["none"]` rather than `[]`, because an
/// empty list reads as a check that did not happen. For `deviations` the loop
/// did the check, so `none` is a true statement rather than a claim.
fn or_none(entries: &[String]) -> Vec<String> {
    if entries.is_empty() {
        vec![String::from("none")]
    } else {
        entries.to_vec()
    }
}

/// Trim entries and drop the empty ones a model leaves behind.
fn trimmed<I, S>(entries: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    entries
        .into_iter()
        .map(Into::into)
        .map(|entry| entry.trim().to_owned())
        .filter(|entry| !entry.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use automata_core::WORKSPACE_MARKER;

    use super::{
        Ceiling, Closing, Declined, Implementer, LoopError, Outcome, RunCommit, Step, Task, Worker,
        WorkerError, glob_matches,
    };
    use crate::grant::Admitted;
    use crate::role::{Role, RoleId};
    use crate::session::Session;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// A task shaped like this item: one scope glob, two acceptance commands and
    /// one skill.
    fn task() -> Task {
        Task::new("A6.6", "# A6.6 - Implementer loop\n\nthe item in full")
            .with_scope(["crates/automata-roles/src/implementer*.rs"])
            .with_acceptance([
                "cargo test -p automata-roles --locked -- implementer_",
                "cargo fmt --all --check",
            ])
            .with_skills(["agent-loop"])
    }

    /// The loop a delegate dispatch builds.
    fn loop_of(ceiling: Ceiling) -> Result<Implementer, Box<dyn std::error::Error>> {
        let role = Role::of(RoleId::Implementer)?;
        let subagent = role.as_subagent()?;
        Ok(Implementer::delegate(task(), ceiling, &subagent)?)
    }

    /// The worker double: it records every proof it was handed and answers from
    /// what the test configured.
    #[derive(Default)]
    struct Fake {
        grants: Vec<String>,
        gate_exits: Vec<(String, i32)>,
        commit: Option<RunCommit>,
        dirty: Vec<String>,
    }

    impl Fake {
        fn committing(sha: &str, files: &[&str]) -> Self {
            Self {
                commit: Some(RunCommit::new(sha, files.iter().copied())),
                ..Self::default()
            }
        }

        fn dirty_with(mut self, files: &[&str]) -> Self {
            self.dirty = files.iter().map(|file| (*file).to_owned()).collect();
            self
        }

        fn on_gate(mut self, command: &str, exit: i32) -> Self {
            self.gate_exits.push((command.to_owned(), exit));
            self
        }

        fn grant(&mut self, granted: &Admitted) {
            self.grants.push(granted.name().to_owned());
        }

        fn exit_of(&self, command: &str) -> i32 {
            self.gate_exits
                .iter()
                .find(|(name, _)| name == command)
                .map_or(0, |(_, exit)| *exit)
        }
    }

    impl Worker for Fake {
        fn repl(&mut self, granted: &Admitted, code: &str) -> Result<(), WorkerError> {
            let _ = code;
            self.grant(granted);
            Ok(())
        }

        fn read(&mut self, granted: &Admitted, path: &str) -> Result<String, WorkerError> {
            let _ = path;
            self.grant(granted);
            Ok(String::new())
        }

        fn list(&mut self, granted: &Admitted, path: &str) -> Result<Vec<String>, WorkerError> {
            let _ = path;
            self.grant(granted);
            Ok(Vec::new())
        }

        fn write(
            &mut self,
            granted: &Admitted,
            path: &str,
            _contents: &str,
        ) -> Result<(), WorkerError> {
            let _ = path;
            self.grant(granted);
            Ok(())
        }

        fn edit(
            &mut self,
            granted: &Admitted,
            path: &str,
            find: &str,
            replace: &str,
        ) -> Result<(), WorkerError> {
            let _ = (path, find, replace);
            self.grant(granted);
            Ok(())
        }

        fn move_path(
            &mut self,
            granted: &Admitted,
            from: &str,
            to: &str,
        ) -> Result<(), WorkerError> {
            let _ = (from, to);
            self.grant(granted);
            Ok(())
        }

        fn delete(&mut self, granted: &Admitted, path: &str) -> Result<(), WorkerError> {
            let _ = path;
            self.grant(granted);
            Ok(())
        }

        fn gate(&mut self, granted: &Admitted, command: &str) -> Result<i32, WorkerError> {
            self.grant(granted);
            Ok(self.exit_of(command))
        }

        fn skill(&mut self, granted: &Admitted, name: &str) -> Result<(), WorkerError> {
            let _ = name;
            self.grant(granted);
            Ok(())
        }

        fn commit(&mut self, granted: &Admitted, message: &str) -> Result<RunCommit, WorkerError> {
            let _ = message;
            self.grant(granted);
            self.commit
                .clone()
                .ok_or_else(|| WorkerError::new("commit", "nothing is staged"))
        }

        fn dirty(&mut self, granted: &Admitted) -> Result<Vec<String>, WorkerError> {
            self.grant(granted);
            Ok(self.dirty.clone())
        }
    }

    const IMPLEMENTER_EVIDENCE: &str = "cargo test -p automata-roles --locked -- implementer_";
    const FORMAT_EVIDENCE: &str = "cargo fmt --all --check";

    #[test]
    fn implementer_task_carries_the_item_its_scope_its_acceptance_and_its_skills() {
        let task = task();
        assert_eq!(task.item(), "A6.6");
        assert!(task.text().contains("# A6.6"));
        assert_eq!(
            task.scope(),
            ["crates/automata-roles/src/implementer*.rs".to_owned()].as_slice()
        );
        assert_eq!(task.acceptance().len(), 2);
        assert_eq!(task.skills(), ["agent-loop".to_owned()]);
        assert!(task.in_scope("crates/automata-roles/src/implementer.rs"));
        assert!(!task.in_scope("crates/automata-roles/src/lib.rs"));
    }

    /// The skills are copied as a list by the brief, so a doc that sends the
    /// reader back to the item text describes a seam A6.6b removed.
    ///
    /// `include_str!` is resolved by the compiler, so the test reads no file at
    /// run time. The comment lines are joined into prose before the search,
    /// because a sentence does not stop existing when it wraps; the forbidden
    /// sentence is reassembled from halves so this test does not carry it.
    #[test]
    fn implementer_task_doc_says_the_skills_travel_as_a_list() {
        const SOURCE: &str = include_str!("implementer.rs");
        let prose = SOURCE
            .lines()
            .filter_map(|line| {
                let line = line.trim_start();
                line.strip_prefix("//!")
                    .or_else(|| line.strip_prefix("///"))
                    .or_else(|| line.strip_prefix("//"))
            })
            .flat_map(|line| line.split_whitespace())
            .collect::<Vec<_>>()
            .join(" ");
        let alone = [
            "the skills are in",
            "the item text the brief already carries",
        ]
        .join(" ");
        assert!(
            !prose.contains(&alone),
            "the doc assigns the skills to the item text alone"
        );
        let travel = ["The skills travel as a list", "as well as in the text"].join(" ");
        assert!(
            prose.contains(&travel),
            "the Task doc does not say the skills travel as a list"
        );
    }

    #[test]
    fn implementer_scope_patterns_match_the_boards_language() {
        // The three shapes dispatch.py documents.
        assert!(glob_matches("crates/x/**", "crates/x"));
        assert!(glob_matches("crates/x/**", "crates/x/src/lib.rs"));
        assert!(!glob_matches("crates/x/**", "crates/xy/src/lib.rs"));
        assert!(glob_matches("src/fs*.rs", "src/fs.rs"));
        assert!(glob_matches("src/fs*.rs", "src/fs_write.rs"));
        // `*` matches empty, as in `fnmatch`, so `fs` + nothing + `.rs` fits.
        assert!(glob_matches("src/fs*.rs", "src/fse.rs"));
        assert!(!glob_matches("src/fs*.rs", "src/fe.rs"));
        assert!(glob_matches("Cargo.toml", "crates/x/Cargo.toml"));
        // `*` crosses `/`, as `fnmatchcase` does; `?` is one byte.
        assert!(glob_matches("*.rs", "crates/x/src/lib.rs"));
        assert!(glob_matches("src/fs?.rs", "src/fs1.rs"));
        assert!(!glob_matches("src/fs?.rs", "src/fs12.rs"));
        // The two wildcard shapes the old prefix form got wrong: the head
        // before a trailing `/**` is an `fnmatch` glob matched against every
        // ancestor of the path, so `*` and `**` inside it are interpreted.
        // These are the board's answers, not this test's own.
        assert!(glob_matches(
            "crates/*/src/**",
            "crates/automata-cli/src/selection.rs"
        ));
        assert!(glob_matches("crates/*/src/**", "crates/automata-cli/src"));
        assert!(!glob_matches(
            "crates/*/src/**",
            "crates/automata-cli/tests/selection.rs"
        ));
        // `*` crosses `/`, as `fnmatchcase` does, so it can span segments.
        assert!(glob_matches("crates/*/src/**", "crates/a/b/src/x.rs"));
        assert!(glob_matches("crates/**/src/**", "crates/a/b/src/x.rs"));
        // `?` is one byte in the head too.
        assert!(glob_matches(
            "crates/automata-?li/src/**",
            "crates/automata-cli/src/x.rs"
        ));
        assert!(!glob_matches(
            "crates/automata-?li/src/**",
            "crates/automata-clii/src/x.rs"
        ));
    }

    #[test]
    fn both_scope_mirrors_answer_the_boards_wildcard_rule() -> Fallible {
        // The board's rule, transcribed: trim a trailing `/`, cut a trailing
        // `/**`, then `fnmatch` the head against every ancestor of the path
        // (the path itself last); a bare name matches the last component; every
        // other pattern is one `fnmatch` against the whole path. Each row is
        // an answer the board gives, so a mirror that agreed only with itself
        // would still fail the row the two used to share the bug on.
        let table = [
            (
                "crates/*/src/**",
                "crates/automata-cli/src/selection.rs",
                true,
            ),
            ("crates/*/src/**", "crates/automata-cli/src", true),
            (
                "crates/*/src/**",
                "crates/automata-cli/tests/selection.rs",
                false,
            ),
            ("crates/*/src/**", "crates/a/b/src/x.rs", true),
            ("crates/**/src/**", "crates/a/b/src/x.rs", true),
            (
                "crates/automata-?li/src/**",
                "crates/automata-cli/src/x.rs",
                true,
            ),
            (
                "crates/automata-?li/src/**",
                "crates/automata-clii/src/x.rs",
                false,
            ),
            ("crates/x/**", "crates/x", true),
            ("crates/x/**", "crates/xy/src/lib.rs", false),
        ];
        for (pattern, path, expected) in table {
            assert_eq!(
                glob_matches(pattern, path),
                expected,
                "the implementer mirror disagrees with the board on `{pattern}` vs `{path}`"
            );
        }
        Ok(())
    }

    #[test]
    fn implementer_runs_a_repl_and_every_gate_through_the_roles_own_grant() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(32))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"]);

        loop_.step(
            Step::Repl {
                code: String::from("print(1)"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Read {
                path: String::from("crates/automata-roles/src/lib.rs"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::List {
                path: String::from("crates/automata-roles/src"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Edit {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                find: String::from("old"),
                replace: String::from("new"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Move {
                from: String::from("crates/automata-roles/src/implementer.rs"),
                to: String::from("crates/automata-roles/src/implementer.rs"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Delete {
                path: String::from("crates/automata-roles/src/implementer.rs"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Gate {
                command: String::from(IMPLEMENTER_EVIDENCE),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Skill {
                name: String::from("agent-loop"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;

        // One capability per step, in the order the grant table names them, and
        // every one of them a capability the implementer's role admits.
        assert_eq!(
            worker.grants,
            vec![
                "proc.exec",
                "fs.read",
                "fs.list",
                "fs.write",
                "fs.edit",
                "fs.move",
                "fs.delete",
                "gate.run",
                "skill.call",
                "git.write",
            ]
        );
        Ok(())
    }

    #[test]
    fn implementer_report_is_in_review_with_a_commit_and_every_exit_code() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(16))?;
        let mut worker = Fake::committing(
            "9c1e0f2",
            &[
                "crates/automata-roles/src/implementer.rs",
                "crates/automata-roles/src/lib.rs",
            ],
        );
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        for command in [IMPLEMENTER_EVIDENCE, FORMAT_EVIDENCE] {
            loop_.step(
                Step::Gate {
                    command: String::from(command),
                },
                &mut worker,
            )?;
        }
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;

        let report = loop_.finish(Closing::of("one loop, one report")?, &mut worker)?;

        assert_eq!(report.outcome(), Outcome::InReview);
        assert_eq!(report.outcome().as_str(), "in-review");
        assert_eq!(report.commit(), Some("9c1e0f2"));
        assert_eq!(report.blocking().len(), 0);
        assert_eq!(
            report.files(),
            [
                "crates/automata-roles/src/implementer.rs".to_owned(),
                "crates/automata-roles/src/lib.rs".to_owned(),
            ]
            .as_slice()
        );
        assert_eq!(report.evidence().len(), 2);
        for entry in report.evidence() {
            assert_eq!(entry.exit(), 0);
        }
        assert_eq!(report.evidence()[1].cmd(), FORMAT_EVIDENCE);
        // The one file outside the item's scope is a deviation, in the report
        // and in the JSON, without the model having had to mention it.
        assert_eq!(report.deviations().len(), 1);
        assert!(report.deviations()[0].contains("crates/automata-roles/src/lib.rs"));
        assert_eq!(
            report
                .value()
                .get("deviations")
                .and_then(|value| value.as_array())
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            report
                .value()
                .get("commit")
                .and_then(|value| value.as_str()),
            Some("9c1e0f2")
        );
        // And it is a report the role's own schema accepts, checked again here
        // so the test fails if the mapping and the schema ever part company.
        let role = Role::of(RoleId::Implementer)?;
        role.validate_output(report.value())?;
        Ok(())
    }

    #[test]
    fn implementer_outcome_is_blocked_without_a_commit() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(4))?;
        let mut worker = Fake::default();
        loop_.step(
            Step::Repl {
                code: String::from("print(1)"),
            },
            &mut worker,
        )?;

        let report = loop_.finish(Closing::of("nothing was committed")?, &mut worker)?;

        assert_eq!(report.outcome(), Outcome::Blocked);
        assert_eq!(report.commit(), None);
        assert!(report.blocking().iter().any(|reason| reason == "no commit"));
        assert!(report.summary().starts_with("blocked:"));
        assert!(report.summary().contains("no commit"));
        // The schema requires the key, so a blocked report writes an empty
        // string rather than inventing a sha.
        assert_eq!(
            report
                .value()
                .get("commit")
                .and_then(|value| value.as_str()),
            Some("")
        );
        Ok(())
    }

    #[test]
    fn implementer_outcome_is_blocked_when_an_acceptance_command_did_not_run() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"]);
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Gate {
                command: String::from(IMPLEMENTER_EVIDENCE),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;

        let report = loop_.finish(Closing::of("one command was enough")?, &mut worker)?;

        assert_eq!(report.outcome(), Outcome::Blocked);
        assert_eq!(report.commit(), Some("9c1e0f2"));
        assert_eq!(report.evidence().len(), 1);
        assert!(
            report
                .blocking()
                .iter()
                .any(|reason| reason == &format!("acceptance not run: {FORMAT_EVIDENCE}"))
        );
        Ok(())
    }

    #[test]
    fn implementer_outcome_is_blocked_when_an_acceptance_command_failed() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"])
            .on_gate(FORMAT_EVIDENCE, 1);
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        for command in [IMPLEMENTER_EVIDENCE, FORMAT_EVIDENCE] {
            loop_.step(
                Step::Gate {
                    command: String::from(command),
                },
                &mut worker,
            )?;
        }
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;

        let report = loop_.finish(Closing::of("the format command failed")?, &mut worker)?;

        assert_eq!(report.outcome(), Outcome::Blocked);
        assert_eq!(report.evidence()[1].exit(), 1);
        assert!(
            report
                .blocking()
                .iter()
                .any(|reason| reason == &format!("acceptance failed: {FORMAT_EVIDENCE} (exit 1)"))
        );
        Ok(())
    }

    #[test]
    fn implementer_blocks_when_a_green_gate_is_left_uncommitted() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(16))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"]);
        // A first change, both gates green, committed: the report will have a
        // sha and a complete, green evidence list.
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        for command in [IMPLEMENTER_EVIDENCE, FORMAT_EVIDENCE] {
            loop_.step(
                Step::Gate {
                    command: String::from(command),
                },
                &mut worker,
            )?;
        }
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;
        // A second change, both gates green again, and no commit after it. The
        // evidence is complete and the commit exists, so the uncommitted green
        // gate is the only reason left - which is what the assertions below
        // hold the report to.
        loop_.step(
            Step::Edit {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                find: String::from("old"),
                replace: String::from("new"),
            },
            &mut worker,
        )?;
        for command in [IMPLEMENTER_EVIDENCE, FORMAT_EVIDENCE] {
            loop_.step(
                Step::Gate {
                    command: String::from(command),
                },
                &mut worker,
            )?;
        }

        let report = loop_.finish(Closing::of("the second change is still open")?, &mut worker)?;

        assert_eq!(report.commit(), Some("9c1e0f2"));
        assert_eq!(report.outcome(), Outcome::Blocked);
        // Exactly one reason, so the outcome assertion above isolates the
        // coherent rule rather than a missing acceptance command.
        assert_eq!(
            report.blocking(),
            ["a gate passed and the changes were not committed"].as_slice(),
            "{:?}",
            report.blocking()
        );
        Ok(())
    }

    #[test]
    fn implementer_refuses_a_write_after_a_green_gate_until_it_commits() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(16))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"]);
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Gate {
                command: String::from(IMPLEMENTER_EVIDENCE),
            },
            &mut worker,
        )?;
        let calls = worker.grants.len();
        let refusal = loop_.step(
            Step::Edit {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                find: String::from("old"),
                replace: String::from("new"),
            },
            &mut worker,
        );
        assert_eq!(refusal, Err(Declined::CommitFirst));
        assert_eq!(
            refusal.as_ref().map_err(Declined::code),
            Err("implementer.commit_first")
        );
        // The edit never reached the worker.
        assert_eq!(worker.grants.len(), calls);

        // The commit clears the rule, and the next edit is admitted.
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Edit {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                find: String::from("old"),
                replace: String::from("new"),
            },
            &mut worker,
        )?;
        Ok(())
    }

    #[test]
    fn implementer_refuses_a_gate_that_is_not_in_the_items_evidence() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(4))?;
        let mut worker = Fake::default();
        let refusal = loop_.step(
            Step::Gate {
                command: String::from("cargo test -p automata-roles"),
            },
            &mut worker,
        );
        assert!(matches!(refusal, Err(Declined::NotAcceptance { .. })));
        assert_eq!(worker.grants.len(), 0);
        assert_eq!(loop_.evidence().len(), 0);
        Ok(())
    }

    #[test]
    fn implementer_refuses_the_paths_that_are_not_its_own() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(16))?;
        let mut worker = Fake::default();
        for step in [
            Step::Write {
                path: String::from("/etc/passwd"),
                contents: String::new(),
            },
            Step::Write {
                path: String::from("../another-lane/src/lib.rs"),
                contents: String::new(),
            },
            Step::Write {
                path: String::from(".git/config"),
                contents: String::new(),
            },
            Step::Write {
                path: String::from("crates/automata-roles/src/"),
                contents: String::new(),
            },
        ] {
            let refusal = loop_.step(step, &mut worker);
            assert!(matches!(refusal, Err(Declined::Path { .. })), "{refusal:?}");
        }
        assert_eq!(worker.grants.len(), 0);
        Ok(())
    }

    #[test]
    fn implementer_cannot_transition_the_item_it_was_given() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::default();
        // The board's merge gate cleans the path before it compares, so the
        // loop must too: a leading `./`, a doubled separator and a `.` component
        // all name the same work item file.
        for path in [
            format!("{WORKSPACE_MARKER}/todo/A6.6.md"),
            format!("./{WORKSPACE_MARKER}/todo/A6.6.md"),
            format!("{WORKSPACE_MARKER}//todo/A6.6.md"),
            format!("{WORKSPACE_MARKER}/./todo/A6.6.md"),
        ] {
            let refusal = loop_.step(
                Step::Write {
                    path: path.clone(),
                    contents: String::from("state: closed\n"),
                },
                &mut worker,
            );
            assert_eq!(
                refusal,
                Err(Declined::Board { path: path.clone() }),
                "{path} reached the worker"
            );
            assert_eq!(
                refusal.as_ref().err().map(Declined::code),
                Some("implementer.board"),
                "{path}"
            );
        }
        // The board file never reached the worker, so no state was written.
        assert_eq!(worker.grants.len(), 0);
        Ok(())
    }

    #[test]
    fn implementer_refuses_a_read_or_list_path_outside_the_worktree() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::default();
        for step in [
            Step::Read {
                path: String::from("/etc/passwd"),
            },
            Step::Read {
                path: String::from("../another-lane/src/lib.rs"),
            },
            Step::List {
                path: String::from("/"),
            },
            Step::List {
                path: String::from("../another-lane"),
            },
        ] {
            let refusal = loop_.step(step, &mut worker);
            assert!(matches!(refusal, Err(Declined::Path { .. })), "{refusal:?}");
        }
        assert_eq!(worker.grants.len(), 0);

        // A relative read is admitted, including the item file: the board
        // refusal is a write rule, and reading the brief is what the run does.
        loop_.step(
            Step::Read {
                path: format!("{WORKSPACE_MARKER}/todo/A6.6.md"),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::List {
                path: String::from("crates/automata-roles/src"),
            },
            &mut worker,
        )?;
        assert_eq!(worker.grants, ["fs.read".to_owned(), "fs.list".to_owned()]);
        Ok(())
    }

    #[test]
    fn implementer_reports_an_out_of_scope_path_as_a_deviation_but_not_an_in_scope_one() -> Fallible
    {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::committing(
            "9c1e0f2",
            &[
                "crates/automata-roles/src/implementer.rs",
                "crates/automata-roles/src/lib.rs",
            ],
        );
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/lib.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;
        let report = loop_.finish(Closing::of("the module is wired in")?, &mut worker)?;

        assert_eq!(report.deviations().len(), 1);
        assert!(report.deviations()[0].starts_with("crates/automata-roles/src/lib.rs is outside"));
        assert!(
            !report
                .deviations()
                .iter()
                .any(|entry| entry.starts_with("crates/automata-roles/src/implementer.rs "))
        );
        Ok(())
    }

    #[test]
    fn implementer_honours_an_exclusive_key_as_a_path_claim() -> Fallible {
        // The board's second claim: scope is the source, exclusive is the
        // census-owned key. A path either covers is not a deviation, which is
        // what makes this loop's set the same set dispatch.py's merge gate uses.
        let role = Role::of(RoleId::Implementer)?;
        let subagent = role.as_subagent()?;
        let task = Task::new("A6.6", "the item")
            .with_scope(["crates/automata-roles/src/implementer*.rs"])
            .with_exclusive(["Cargo.lock"])
            .with_acceptance(["cargo test -p automata-roles --locked"]);
        let mut loop_ = Implementer::delegate(task, Ceiling::steps(8), &subagent)?;
        assert_eq!(
            loop_.task().exclusive(),
            ["Cargo.lock".to_owned()].as_slice()
        );
        assert!(loop_.task().in_scope("Cargo.lock"));
        assert!(loop_.task().in_scope("crates/automata-tools/Cargo.lock"));

        let mut worker = Fake::committing(
            "9c1e0f2",
            &[
                "crates/automata-roles/src/implementer.rs",
                "Cargo.lock",
                "crates/automata-roles/src/lib.rs",
            ],
        );
        loop_.step(
            Step::Write {
                path: String::from("Cargo.lock"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;
        let report = loop_.finish(Closing::of("the lock moved with the crate")?, &mut worker)?;

        assert_eq!(report.deviations().len(), 1);
        assert!(report.deviations()[0].contains("crates/automata-roles/src/lib.rs"));
        assert!(
            !report
                .deviations()
                .iter()
                .any(|entry| entry.starts_with("Cargo.lock "))
        );
        Ok(())
    }

    #[test]
    fn implementer_evidence_is_one_line_per_command_with_its_last_exit() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"]);
        worker
            .gate_exits
            .push((String::from(IMPLEMENTER_EVIDENCE), 1));
        loop_.step(
            Step::Gate {
                command: String::from(IMPLEMENTER_EVIDENCE),
            },
            &mut worker,
        )?;
        assert_eq!(loop_.evidence().len(), 1);
        assert_eq!(loop_.evidence()[0].exit(), 1);

        // The second run replaces the first rather than appending a second
        // line: the report's evidence is the item's list, not a log.
        worker.gate_exits.clear();
        loop_.step(
            Step::Gate {
                command: String::from(IMPLEMENTER_EVIDENCE),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Gate {
                command: String::from(FORMAT_EVIDENCE),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;
        let report = loop_.finish(Closing::of("the fix is in the second run")?, &mut worker)?;
        assert_eq!(report.outcome(), Outcome::InReview);
        assert_eq!(report.evidence().len(), 2);
        assert_eq!(report.evidence()[0].exit(), 0);
        Ok(())
    }

    #[test]
    fn implementer_stops_at_the_step_ceiling_and_says_so_in_the_report() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(2))?;
        let mut worker = Fake::default();
        for _ in 0..2 {
            loop_.step(
                Step::Read {
                    path: String::from("crates/automata-roles/src/lib.rs"),
                },
                &mut worker,
            )?;
        }
        let refusal = loop_.step(
            Step::Read {
                path: String::from("crates/automata-roles/src/lib.rs"),
            },
            &mut worker,
        );
        assert_eq!(refusal, Err(Declined::StepsReached { limit: 2 }));
        assert_eq!(loop_.steps(), 2);
        assert_eq!(worker.grants.len(), 2);

        // The ceiling does not prevent the report: that is what stopping means.
        let report = loop_.finish(Closing::of("the ceiling stopped the run")?, &mut worker)?;
        assert_eq!(report.outcome(), Outcome::Blocked);
        assert!(
            report
                .blocking()
                .iter()
                .any(|reason| reason == "the step ceiling of 2 was reached")
        );
        Ok(())
    }

    #[test]
    fn implementer_stops_at_the_time_ceiling() -> Fallible {
        let deadline = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let mut loop_ = loop_of(Ceiling::until(64, deadline))?;
        let mut worker = Fake::default();
        let refusal = loop_.step(
            Step::Repl {
                code: String::from("print(1)"),
            },
            &mut worker,
        );
        assert_eq!(refusal, Err(Declined::TimeReached));
        assert_eq!(loop_.steps(), 0);
        assert_eq!(worker.grants.len(), 0);
        let report = loop_.finish(
            Closing::of("the time ceiling stopped the run")?,
            &mut worker,
        )?;
        assert_eq!(report.outcome(), Outcome::Blocked);
        assert!(
            report
                .blocking()
                .iter()
                .any(|reason| reason == "the time ceiling was reached")
        );
        Ok(())
    }

    #[test]
    fn implementer_says_which_paths_the_tree_still_holds() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"])
            .dirty_with(&["crates/automata-roles/src/lib.rs"]);
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Gate {
                command: String::from(IMPLEMENTER_EVIDENCE),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Gate {
                command: String::from(FORMAT_EVIDENCE),
            },
            &mut worker,
        )?;
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;

        let report = loop_.finish(Closing::of("the wiring is uncommitted")?, &mut worker)?;

        // A dirty tree does not block; it is reported, with the paths.
        assert_eq!(report.outcome(), Outcome::InReview);
        assert!(
            report
                .summary()
                .contains("The tree was not clean at the end: crates/automata-roles/src/lib.rs.")
        );
        assert_eq!(report.files().len(), 2);
        Ok(())
    }

    #[test]
    fn implementer_says_nothing_about_cleanliness_when_the_tree_is_clean() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::committing("9c1e0f2", &["crates/automata-roles/src/implementer.rs"]);
        loop_.step(
            Step::Write {
                path: String::from("crates/automata-roles/src/implementer.rs"),
                contents: String::new(),
            },
            &mut worker,
        )?;
        for command in [IMPLEMENTER_EVIDENCE, FORMAT_EVIDENCE] {
            loop_.step(
                Step::Gate {
                    command: String::from(command),
                },
                &mut worker,
            )?;
        }
        loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        )?;
        let report = loop_.finish(Closing::of("nothing is left behind")?, &mut worker)?;
        assert!(!report.summary().contains("not clean"));
        Ok(())
    }

    #[test]
    fn a_closing_parses_from_a_json_object_or_a_fenced_one() -> Fallible {
        let closing = Closing::parse(
            r#"{"summary":"fixed the parser","suggestions":["none"],"questions":["should the inbox live in the TUI?"]}"#,
        )?;
        assert_eq!(closing.summary(), "fixed the parser");
        assert!(
            closing.suggestions().is_empty(),
            "\"none\" is normalised to empty"
        );
        assert_eq!(closing.questions().len(), 1);
        let fenced = Closing::parse(
            "```json\n{\"summary\": \"done\", \"suggestions\": [], \"questions\": [\"none\"]}\n```",
        )?;
        assert_eq!(fenced.summary(), "done");
        assert_eq!(fenced.questions().len(), 0);
        Ok(())
    }

    #[test]
    fn a_closing_answer_splits_prose_from_a_trailing_fence() -> Fallible {
        let text = "Yes — finished. Verified before answering.\n\n```json\n{\"summary\": \"Wrote the report\", \"suggestions\": [\"none\"], \"questions\": [\"which board?\"]}\n```";
        let answer = Closing::parse_answer(text)?;
        assert_eq!(answer.prose(), "Yes — finished. Verified before answering.");
        assert_eq!(answer.closing().summary(), "Wrote the report");
        assert_eq!(answer.closing().questions().len(), 1);

        let earlier_example = "Example:\n\n```json\n{\"summary\": \"example\", \"suggestions\": [], \"questions\": []}\n```\n\nDone.\n\n```json\n{\"summary\": \"real\", \"suggestions\": [], \"questions\": []}\n```";
        let answer = Closing::parse_answer(earlier_example)?;
        assert_eq!(answer.closing().summary(), "real");
        assert!(answer.prose().contains("Example:"));
        Ok(())
    }

    #[test]
    fn a_closing_answer_refuses_a_non_json_fence_and_missing_closing() {
        let python = "```python\n{\"summary\": \"not a closing\", \"suggestions\": [], \"questions\": []}\n```";
        assert!(matches!(
            Closing::parse_answer(python),
            Err(super::ClosingError::NotJson)
        ));
        assert!(matches!(
            Closing::parse_answer("just prose"),
            Err(super::ClosingError::NotJson)
        ));
        let broken = "prose\n\n```json\n{\"summary\": \"x\", \"suggestions\": \"none\", \"questions\": []}\n```";
        assert!(matches!(
            Closing::parse_answer(broken),
            Err(super::ClosingError::WrongField { ref field }) if field == "suggestions"
        ));
    }

    #[test]
    fn a_closing_refuses_an_unknown_field_and_an_empty_summary() {
        let unknown =
            Closing::parse(r#"{"summary":"x","suggestions":[],"questions":[],"extra":1}"#);
        assert!(matches!(
            unknown,
            Err(super::ClosingError::UnknownField { ref field }) if field == "extra"
        ));
        let empty = Closing::parse(r#"{"summary":"  ","suggestions":[],"questions":[]}"#);
        assert!(matches!(empty, Err(super::ClosingError::EmptySummary)));
        let wrong = Closing::parse(r#"{"summary":"x","suggestions":"none","questions":[]}"#);
        assert!(matches!(
            wrong,
            Err(super::ClosingError::WrongField { ref field }) if field == "suggestions"
        ));
        assert!(matches!(
            Closing::parse("not json"),
            Err(super::ClosingError::NotJson)
        ));
    }

    #[test]
    fn implementer_refuses_a_session_that_is_not_the_implementer() -> Fallible {
        let session = Session::of(RoleId::Plan)?;
        assert!(matches!(
            Implementer::session(task(), Ceiling::steps(4), &session),
            Err(LoopError::WrongRole {
                found: RoleId::Plan
            })
        ));
        let session = Session::of(RoleId::Implementer)?;
        let loop_ = Implementer::session(task(), Ceiling::steps(4), &session)?;
        assert_eq!(loop_.record().role, RoleId::Implementer);
        assert_eq!(loop_.record().prompt_file, "prompts/implementer.md");
        Ok(())
    }

    #[test]
    fn implementer_refuses_a_skill_the_item_did_not_name() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(4))?;
        let mut worker = Fake::default();
        let refusal = loop_.step(
            Step::Skill {
                name: String::from("git-worktrees"),
            },
            &mut worker,
        );
        assert!(matches!(refusal, Err(Declined::UndeclaredSkill { .. })));
        assert_eq!(worker.grants.len(), 0);
        loop_.step(
            Step::Skill {
                name: String::from("agent-loop"),
            },
            &mut worker,
        )?;
        assert_eq!(worker.grants, ["skill.call".to_owned()]);
        Ok(())
    }

    #[test]
    fn implementer_refuses_a_commit_without_a_message_or_a_sha_or_files() -> Fallible {
        let mut loop_ = loop_of(Ceiling::steps(8))?;
        let mut worker = Fake::default();
        let refusal = loop_.step(
            Step::Commit {
                message: String::from("  "),
            },
            &mut worker,
        );
        assert_eq!(refusal, Err(Declined::EmptyMessage));
        assert_eq!(worker.grants.len(), 0);

        let mut worker =
            Fake::committing("not-a-sha", &["crates/automata-roles/src/implementer.rs"]);
        let refusal = loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        );
        assert!(matches!(refusal, Err(Declined::BadCommit { .. })));

        let mut worker = Fake::committing("9c1e0f2", &[]);
        let refusal = loop_.step(
            Step::Commit {
                message: String::from("feat(roles): add the implementer loop"),
            },
            &mut worker,
        );
        assert_eq!(refusal, Err(Declined::EmptyCommit));
        assert_eq!(loop_.commits().len(), 0);
        Ok(())
    }

    #[test]
    fn implementer_refuses_a_task_it_cannot_report_on() -> Fallible {
        let role = Role::of(RoleId::Implementer)?;
        let subagent = role.as_subagent()?;
        let cases: [(Task, &str); 4] = [
            (
                Task::new("", "text")
                    .with_scope(["**"])
                    .with_acceptance(["x"]),
                "implementer.empty",
            ),
            (
                Task::new("A6.6", "")
                    .with_scope(["**"])
                    .with_acceptance(["x"]),
                "implementer.empty",
            ),
            (
                Task::new("A6.6", "text").with_acceptance(["x"]),
                "implementer.no_scope",
            ),
            (
                Task::new("A6.6", "text").with_scope(["**"]),
                "implementer.no_acceptance",
            ),
        ];
        for (task, code) in cases {
            let refusal = Implementer::delegate(task, Ceiling::steps(4), &subagent);
            assert_eq!(refusal.as_ref().err().map(LoopError::code), Some(code));
        }
        let refusal = Implementer::delegate(task(), Ceiling::steps(0), &subagent);
        assert_eq!(
            refusal.as_ref().err().map(LoopError::code),
            Some("implementer.zero_steps")
        );
        assert!(Closing::of(" ").is_err());
        Ok(())
    }

    #[test]
    fn implementer_step_vocabulary_has_no_ask_and_no_transition() {
        // The match below names every variant and has no wildcard, so adding a
        // variant is a compile error here before it is a review finding. The
        // absence of an `Ask` and of a `Transition` is the structural half of
        // "the implementer cannot ask the user and cannot transition the item".
        fn name(step: &Step) -> &'static str {
            match step {
                Step::Repl { .. } => "repl",
                Step::Read { .. } => "read",
                Step::List { .. } => "list",
                Step::Write { .. } => "write",
                Step::Edit { .. } => "edit",
                Step::Move { .. } => "move",
                Step::Delete { .. } => "delete",
                Step::Gate { .. } => "gate",
                Step::Skill { .. } => "skill",
                Step::Commit { .. } => "commit",
            }
        }
        let steps = [
            Step::Repl {
                code: String::new(),
            },
            Step::Read {
                path: String::new(),
            },
            Step::List {
                path: String::new(),
            },
            Step::Write {
                path: String::new(),
                contents: String::new(),
            },
            Step::Edit {
                path: String::new(),
                find: String::new(),
                replace: String::new(),
            },
            Step::Move {
                from: String::new(),
                to: String::new(),
            },
            Step::Delete {
                path: String::new(),
            },
            Step::Gate {
                command: String::new(),
            },
            Step::Skill {
                name: String::new(),
            },
            Step::Commit {
                message: String::new(),
            },
        ];
        let names: Vec<&str> = steps.iter().map(name).collect();
        assert_eq!(
            names,
            vec![
                "repl", "read", "list", "write", "edit", "move", "delete", "gate", "skill",
                "commit",
            ]
        );
        for name in names {
            assert!(!name.contains("ask"), "a step can ask: {name}");
            assert!(
                !name.contains("transition"),
                "a step can transition: {name}"
            );
            assert!(
                !name.contains("state"),
                "a step names an item state: {name}"
            );
        }
    }
}
