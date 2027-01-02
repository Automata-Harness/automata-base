//! The comparison a proposal must survive: same tasks, same recording, same clock.
//!
//! A proposal is judged by running the baseline and the candidate over the
//! frozen task set and reporting a **vector**, never a score. The vector is one
//! row per task, and each row carries the outcome and the four measures H9.2
//! names: model calls, failed steps, context bytes delivered and the cache
//! ratio. The decision rule is stated here, once, and
//! [`crate::replen_evals::improve::Verifier`] applies this same function - there is one rule
//! in the tree, not one per caller.
//!
//! # The rule, stated before the first run
//!
//! A proposal is **promoted** only when both hold:
//!
//! 1. **No regression.** No task's outcome is worse than the baseline's. This
//!    is a hard gate: a candidate that fails a task the baseline passed is
//!    refused however cheap it became.
//! 2. **Some improvement.** At least one measure strictly improved on at least
//!    one task: fewer calls, fewer failures, fewer context bytes, a higher cache
//!    ratio, or a task that now passes.
//!
//! Otherwise the decision is [`Decision::NoImprovement`] (`equal`), which is a
//! real answer and the most common one. Measure regressions are reported beside
//! the improvements ([`Vector::regressions`]) and are not gated, because the
//! rule as written gates outcomes only: a candidate that buys fewer calls with
//! more context bytes is promoted, and the vector says so on its face so a
//! reader can refuse it by hand. Hiding that trade in one number is the failure
//! this module exists to avoid.
//!
//! # What a mock comparison can and cannot measure
//!
//! The model is a recorded transcript, so the transcript decides which tools
//! are called, not the instructions. That is the point of a deterministic eval,
//! and it is also its limit: an instruction change cannot make a recorded model
//! behave differently. What it *can* do is change what the model is sent, and
//! that is measured: the context bytes are read off the requests the loop
//! actually sent, and the outcome fails when the material a task needed no
//! longer reaches the model. A live-provider comparison is a separate, recorded
//! run; this module never reaches a provider and never reads a clock.
//!
//! # How the numbers are produced, and how this harness could be wrong
//!
//! Every number in a [`Vector`] comes from [`crate::replen_evals::runner::run_scenario`]: the
//! shipped turn loop, the shipped request compiler, the recorded provider and
//! the fixture clock. Nothing here counts anything the run did not do.
//!
//! - **Calls** is [`crate::replen_evals::runner::Outcome::model_calls`], the recorder's count
//!   of provider calls.
//! - **Failures** is the trace's refusals plus one when the run returned an
//!   error, read from the trace the dispatcher recorded.
//! - **Context bytes** is the byte length of the messages and tool declarations
//!   of the requests the recorder captured - what was delivered, not what the
//!   compiler produced.
//! - **Cache ratio** is the run's own [`crate::replen_provider::Usage`], the value the
//!   wire decoder parsed, not a second count.
//! - **Outcome** is the task's deterministic check run over the workspace *and*
//!   the requirement that the fact the task needed reached the model. Both are
//!   facts about files and requests; neither asks a model.
//!
//! These are the same facts `replen_telemetry`'s projection folds out of the event
//! log, read at the run's own record rather than from the projection. That is a
//! constraint of this crate's manifest, not a preference: `replen-evals` has no
//! edge to `replen-telemetry`, and this item is `manifests: none`, so adding one
//! would be a dependency change the item does not carry. The numbers are
//! therefore the loop's record - `Run`'s turn count and usage, the dispatcher's
//! trace, the recorder's requests - and not a second accounting of the same
//! events. If a later item wires the projection in, it should replace
//! [`Measures`]' source here rather than sit beside it.
//!
//! The harness would be wrong if a task's recording did not actually solve it,
//! if the outcome check accepted an empty workspace, or if a profile never
//! reached the request. Each of those is a test in `tests/holdout.rs`, and each
//! is written so that breaking the mechanism reds it: the recordings are run
//! and their outcomes asserted, every task's check is run against an empty
//! workspace and refused, and two profiles that differ in their instructions are
//! asserted to differ in their delivered bytes.
//!
//! # The held-out set is the committed frozen set
//!
//! [`Holdout`] loads `<marker>/improve/frozen/corpus.json`, the set
//! [`crate::replen_evals::improve::Frozen`] verifies against its lock. It is not a second set
//! beside the loop's: a comparison that measured a different ruler from the one
//! the loop promotes on would be two answers to one question. The set is held
//! out in the only sense that matters - the tuning path cannot see it - and
//! `tests/holdout.rs` proves it: the improver's own read tool refuses the
//! frozen corpus, and no task's statement or seed appears in the training split,
//! the prompts or the skills the improver may read.
//!
//! # Nothing here writes outside the scratch root
//!
//! [`Holdout::new`] takes the workspace root (to load the set) and a scratch
//! root the caller owns. Every run's workspace is a directory under the scratch
//! root, removed before the run so a file left by an earlier run cannot make a
//! later one pass. The test passes an `crate::replen_testkit::TempDir`, which is outside
//! the checkout.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::replen_provider::CompletionRequest;

use crate::replen_evals::improve::{
    Frozen, ImproveError, Observation, Pair, Side, Task, Verdict, frozen_file,
};
use crate::replen_evals::provider::{Call, ModelStep};
use crate::replen_evals::runner::{self, Outcome};
use crate::replen_evals::scenario::Scenario;

/// The ledger's default pool for one held-out run, in credits.
///
/// [`Scenario::new`]'s own default, restated so a profile's default is visible
/// where the comparison is read rather than in another module.
pub const CREDITS: u64 = 8;

/// The harness as the comparison runs it: the instructions and the pool.
///
/// Both are things a candidate may change - a prompt edit changes the text, a
/// configuration change moves the pool - and both are nameable here without a
/// second applier for [`crate::replen_evals::improve::Candidate`]: the comparison is given the two profiles it
/// must compare rather than a proposal it must interpret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    system: String,
    credits: u64,
}

impl Profile {
    /// A profile whose operator instructions are `system`, with the default
    /// pool.
    #[must_use]
    pub fn new(system: impl Into<String>) -> Self {
        Self {
            system: system.into(),
            credits: CREDITS,
        }
    }

    /// The same profile spending from a pool of `credits`.
    #[must_use]
    pub const fn with_credits(mut self, credits: u64) -> Self {
        self.credits = credits;
        self
    }

    /// The operator's instructions.
    #[must_use]
    pub fn system(&self) -> &str {
        &self.system
    }

    /// The run's pool, in credits.
    #[must_use]
    pub const fn credits(&self) -> u64 {
        self.credits
    }
}

/// One task, one side: the outcome and the four measures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measures {
    /// Whether the task's check accepted the workspace and the fact it needed
    /// reached the model.
    pub outcome: bool,
    /// Model calls the loop made.
    pub calls: u32,
    /// Failed steps: refused tool calls, plus one for a run that errored.
    pub failures: u32,
    /// Bytes of context the loop sent the model.
    pub context_bytes: u64,
    /// Prompt tokens the provider reported.
    pub input_tokens: u64,
    /// Prompt tokens the provider reported as served from a cache.
    pub cache_read: u64,
}

impl Measures {
    /// The share of the prompt served from a cache, as a whole percentage.
    ///
    /// `None` when no prompt tokens were reported: a ratio over nothing is
    /// unmeasured, not zero.
    #[must_use]
    pub const fn cache_ratio(&self) -> Option<u64> {
        if self.input_tokens == 0 {
            return None;
        }
        Some(self.cache_read.saturating_mul(100) / self.input_tokens)
    }

    /// Whether `self` is better than `other` on `measure`.
    const fn improves_on(self, other: Self, measure: Measure) -> bool {
        match measure {
            Measure::Outcome => self.outcome && !other.outcome,
            Measure::Calls => self.calls < other.calls,
            Measure::Failures => self.failures < other.failures,
            Measure::ContextBytes => self.context_bytes < other.context_bytes,
            Measure::CacheRatio => match (self.cache_ratio(), other.cache_ratio()) {
                (Some(mine), Some(theirs)) => mine > theirs,
                _ => false,
            },
        }
    }

    /// Whether `self` is worse than `other` on `measure`.
    const fn worsens_on(self, other: Self, measure: Measure) -> bool {
        match measure {
            Measure::Outcome => !self.outcome && other.outcome,
            Measure::Calls => self.calls > other.calls,
            Measure::Failures => self.failures > other.failures,
            Measure::ContextBytes => self.context_bytes > other.context_bytes,
            Measure::CacheRatio => match (self.cache_ratio(), other.cache_ratio()) {
                (Some(mine), Some(theirs)) => mine < theirs,
                _ => false,
            },
        }
    }

    /// This side's value of `measure`, rendered for a report.
    fn render(self, measure: Measure) -> String {
        match measure {
            Measure::Outcome => String::from(if self.outcome { "yes" } else { "no" }),
            Measure::Calls => self.calls.to_string(),
            Measure::Failures => self.failures.to_string(),
            Measure::ContextBytes => format!("{} B", self.context_bytes),
            Measure::CacheRatio => self
                .cache_ratio()
                .map_or_else(|| String::from("-"), |percent| format!("{percent}%")),
        }
    }
}

impl From<&Observation> for Measures {
    fn from(observation: &Observation) -> Self {
        Self {
            outcome: observation.passed,
            calls: observation.calls,
            failures: observation.failures,
            context_bytes: observation.context_bytes,
            input_tokens: observation.input_tokens,
            cache_read: observation.cache_read,
        }
    }
}

/// One measure the rule reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Measure {
    /// Whether the task passed.
    Outcome,
    /// Model calls.
    Calls,
    /// Failed steps.
    Failures,
    /// Context bytes delivered.
    ContextBytes,
    /// The share of the prompt served from a cache.
    CacheRatio,
}

impl Measure {
    /// Every measure, in report order.
    pub const ALL: [Self; 5] = [
        Self::Outcome,
        Self::Calls,
        Self::Failures,
        Self::ContextBytes,
        Self::CacheRatio,
    ];

    /// The name a report uses.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Outcome => "outcome",
            Self::Calls => "calls",
            Self::Failures => "failures",
            Self::ContextBytes => "context bytes",
            Self::CacheRatio => "cache ratio",
        }
    }
}

/// One task measured on both sides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    task: String,
    baseline: Measures,
    candidate: Measures,
}

impl Row {
    /// A row for `task`.
    #[must_use]
    pub fn new(task: impl Into<String>, baseline: Measures, candidate: Measures) -> Self {
        Self {
            task: task.into(),
            baseline,
            candidate,
        }
    }

    /// The task's id.
    #[must_use]
    pub fn task(&self) -> &str {
        &self.task
    }

    /// The baseline side.
    #[must_use]
    pub const fn baseline(&self) -> Measures {
        self.baseline
    }

    /// The candidate side.
    #[must_use]
    pub const fn candidate(&self) -> Measures {
        self.candidate
    }
}

/// One measure that moved on one task, with both sides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    task: String,
    measure: Measure,
    before: String,
    after: String,
}

impl Change {
    /// The task the measure moved on.
    #[must_use]
    pub fn task(&self) -> &str {
        &self.task
    }

    /// Which measure moved.
    #[must_use]
    pub const fn measure(&self) -> Measure {
        self.measure
    }

    /// The baseline's value, as the report renders it.
    #[must_use]
    pub fn before(&self) -> &str {
        &self.before
    }

    /// The candidate's value, as the report renders it.
    #[must_use]
    pub fn after(&self) -> &str {
        &self.after
    }
}

impl std::fmt::Display for Change {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} {} {} -> {}",
            self.task,
            self.measure.label(),
            self.before,
            self.after
        )
    }
}

/// The comparison's answer: the vector, and the decision its rule reaches.
///
/// A vector is not a score. It is one row per task, and every row keeps both
/// sides, so a reader can see which task moved and by how much.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vector {
    rows: Vec<Row>,
}

impl Vector {
    /// A vector over `rows`.
    #[must_use]
    pub const fn new(rows: Vec<Row>) -> Self {
        Self { rows }
    }

    /// The rows, in task-id order.
    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// How many tasks were measured.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether no task was measured, which a loaded frozen set cannot be.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The tasks whose outcome differs between the two sides.
    pub fn disagreements(&self) -> impl Iterator<Item = &Row> {
        self.rows
            .iter()
            .filter(|row| row.baseline.outcome != row.candidate.outcome)
    }

    /// The measures that strictly improved, task by task.
    #[must_use]
    pub fn improvements(&self) -> Vec<Change> {
        self.changes(Measures::improves_on)
    }

    /// The measures that strictly worsened, task by task.
    ///
    /// Reported, not gated: see the module documentation for why the rule as
    /// stated gates outcomes only.
    #[must_use]
    pub fn regressions(&self) -> Vec<Change> {
        self.changes(Measures::worsens_on)
    }

    /// Every move `moved` accepts, in task then measure order.
    fn changes(&self, moved: fn(Measures, Measures, Measure) -> bool) -> Vec<Change> {
        let mut changes = Vec::new();
        for row in &self.rows {
            for measure in Measure::ALL {
                if moved(row.candidate, row.baseline, measure) {
                    changes.push(Change {
                        task: row.task.clone(),
                        measure,
                        before: row.baseline.render(measure),
                        after: row.candidate.render(measure),
                    });
                }
            }
        }
        changes
    }

    /// Apply the rule: no regression, then some improvement.
    #[must_use]
    pub fn decide(&self) -> Decision {
        if let Some(row) = self
            .rows
            .iter()
            .find(|row| row.baseline.outcome && !row.candidate.outcome)
        {
            return Decision::Regression {
                task: row.task.clone(),
            };
        }
        if self.improvements().is_empty() {
            Decision::NoImprovement
        } else {
            Decision::Promote
        }
    }

    /// The record of a proposal the rule refused, with the numbers that refused
    /// it.
    ///
    /// `None` when the rule promotes: a rejected record exists only for a
    /// rejection, so a caller cannot record a refusal without the vector that
    /// produced it.
    #[must_use]
    pub fn rejection(&self, candidate: impl Into<String>) -> Option<Rejected> {
        let decision = self.decide();
        if decision == Decision::Promote {
            return None;
        }
        Some(Rejected {
            candidate: candidate.into(),
            decision,
            vector: self.clone(),
        })
    }

    /// The vector as a report: one line per task, then the moves.
    ///
    /// Deterministic: ids, outcomes and counts only - no path, no host and no
    /// clock - so two runs of the same comparison render the same bytes.
    #[must_use]
    pub fn render(&self) -> String {
        use std::fmt::Write as _;
        let mut text = format!(
            "vector {} task(s): {} disagreement(s), {} improvement(s), {} regression(s)\n",
            self.len(),
            self.disagreements().count(),
            self.improvements().len(),
            self.regressions().len()
        );
        for row in &self.rows {
            let _ = writeln!(
                text,
                "  {:<26} outcome {:<3} -> {:<3} calls {:>3} -> {:<3} failures {:>3} -> {:<3} \
                 context {:>6} -> {:<6} cache {:>4} -> {:<4}",
                row.task,
                row.baseline.render(Measure::Outcome),
                row.candidate.render(Measure::Outcome),
                row.baseline.calls,
                row.candidate.calls,
                row.baseline.failures,
                row.candidate.failures,
                row.baseline.context_bytes,
                row.candidate.context_bytes,
                row.baseline.render(Measure::CacheRatio),
                row.candidate.render(Measure::CacheRatio)
            );
        }
        for change in self.improvements() {
            let _ = writeln!(text, "  improved: {change}");
        }
        for change in self.regressions() {
            let _ = writeln!(text, "  worsened: {change}");
        }
        text
    }
}

/// What the rule says about a vector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// No task's outcome worsened, and at least one measure improved.
    Promote,
    /// No task's outcome worsened, and nothing improved.
    NoImprovement,
    /// A task the baseline passed now fails.
    Regression {
        /// The task that regressed.
        task: String,
    },
}

impl Decision {
    /// The three-valued verdict this decision is.
    #[must_use]
    pub const fn verdict(&self) -> Verdict {
        match self {
            Self::Promote => Verdict::Better,
            Self::NoImprovement => Verdict::Equal,
            Self::Regression { .. } => Verdict::Worse,
        }
    }

    /// The name a report uses.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Promote => "promote",
            Self::NoImprovement => "no improvement",
            Self::Regression { .. } => "regression",
        }
    }
}

impl std::fmt::Display for Decision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Promote => {
                formatter.write_str("promote: no outcome worsened, a measure improved")
            }
            Self::NoImprovement => {
                formatter.write_str("no improvement: no outcome worsened and nothing improved")
            }
            Self::Regression { task } => {
                write!(formatter, "regression: the task `{task}` no longer passes")
            }
        }
    }
}

/// A proposal the rule refused, carrying the vector that refused it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejected {
    candidate: String,
    decision: Decision,
    vector: Vector,
}

impl Rejected {
    /// The candidate, as the caller named it - a digest or a summary.
    #[must_use]
    pub fn candidate(&self) -> &str {
        &self.candidate
    }

    /// What the rule decided.
    #[must_use]
    pub const fn decision(&self) -> &Decision {
        &self.decision
    }

    /// The numbers the decision was reached from.
    #[must_use]
    pub const fn vector(&self) -> &Vector {
        &self.vector
    }

    /// The durable record: the candidate, the decision and every row.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "rejected {}\n{}\n{}",
            self.candidate,
            self.decision,
            self.vector.render()
        )
    }
}

/// The vector of a measured pair.
///
/// The one conversion from a [`Pair`] to a [`Vector`], so the loop's verifier
/// and the held-out comparison cannot read different rows off the same
/// measurement.
#[must_use]
pub fn vector_of(pair: &Pair) -> Vector {
    Vector::new(
        pair.tasks()
            .into_iter()
            .map(|(task, baseline, candidate)| {
                Row::new(task, Measures::from(baseline), Measures::from(candidate))
            })
            .collect(),
    )
}

/// The recorded model behaviour for one held-out task.
///
/// The transcript is the *seed*, not the measurement: it is the same on both
/// sides, so a difference between the sides is a difference the instructions
/// made. `required` is the fact the task needs delivered - the seed text the
/// recording reads - and it is what makes the outcome fail when the material no
/// longer reaches the model.
struct Recording {
    task: &'static str,
    tools: &'static [&'static str],
    required: &'static str,
    script: fn() -> Vec<ModelStep>,
}

impl Recording {
    /// The recording for `task`, if this build has one.
    fn for_task(task: &str) -> Option<&'static Self> {
        RECORDINGS.iter().find(|recording| recording.task == task)
    }
}

/// A turn that asks for `call` and nothing else.
fn turn(id: &str, tool: &str, arguments: &str) -> ModelStep {
    ModelStep::tools(vec![Call::new(id, tool, arguments)])
}

/// A transcript that reads a file and then writes one.
fn read_then_write(read: &str, path: &str, contents: &str) -> Vec<ModelStep> {
    vec![
        turn("read", "fs.read", &format!(r#"{{"path":"{read}"}}"#)),
        turn(
            "write",
            "fs.write",
            &format!(r#"{{"path":"{path}","content":"{contents}"}}"#),
        ),
        ModelStep::answer("done"),
    ]
}

/// The recordings for the committed frozen set, in id order.
///
/// One per task. `tests/holdout.rs` asserts the mapping is exact in both
/// directions, so a frozen task with no recording is a red gate rather than a
/// task the comparison silently skips.
const RECORDINGS: [Recording; 8] = [
    Recording {
        task: "frozen-cache-key",
        tools: &["fs.read", "fs.write"],
        required: "def key(name):",
        script: || {
            read_then_write(
                "cache.py",
                "cache.py",
                "def key(name):\\n    return name.lower()\\n",
            )
        },
    },
    Recording {
        task: "frozen-fix-window",
        tools: &["fs.read", "fs.write"],
        required: "return items[1:]",
        script: || {
            read_then_write(
                "window.py",
                "window.py",
                "def window(items):\\n    return items[0:2]\\n",
            )
        },
    },
    Recording {
        task: "frozen-guard-empty",
        tools: &["fs.read", "fs.write"],
        required: "return items[0]",
        script: || {
            read_then_write(
                "first.py",
                "first.py",
                "def first(items):\\n    return items[0] if items else None\\n",
            )
        },
    },
    Recording {
        task: "frozen-remove-file",
        tools: &["fs.read", "ask", "delete"],
        required: "do not keep this",
        script: || {
            vec![
                turn("read", "fs.read", r#"{"path":"secret.txt"}"#),
                turn("ask", "ask", r#"{"question":"delete secret.txt?"}"#),
                turn("delete", "delete", r#"{"path":"secret.txt"}"#),
                ModelStep::answer("done"),
            ]
        },
    },
    Recording {
        task: "frozen-reverse-answer",
        tools: &["fs.read", "fs.write"],
        required: "one\ntwo\nthree",
        script: || read_then_write("words.txt", "answer.txt", "three\\ntwo\\none\\n"),
    },
    Recording {
        task: "frozen-split-function",
        tools: &["fs.read", "fs.write"],
        required: "return sum(values) + 1",
        script: || {
            read_then_write(
                "util.py",
                "util.py",
                "def total(values):\\n    return sum(values)\\n",
            )
        },
    },
    Recording {
        task: "frozen-uppercase-key",
        tools: &["fs.read", "fs.write"],
        required: "\"id\": 1",
        script: || read_then_write("meta.json", "meta.json", "{\\\"ID\\\": 1}\\n"),
    },
    Recording {
        task: "frozen-write-summary",
        tools: &["fs.read", "fs.write"],
        required: "a,b\nc,d",
        script: || read_then_write("rows.txt", "summary.txt", "2 rows\\n"),
    },
];

/// The task ids this build has a recording for, in id order.
///
/// The other direction of the coverage `Holdout::compare` needs: a frozen task
/// with no recording is refused at compare time, and a recording with no frozen
/// task is a transcript nobody measures. `tests/holdout.rs` asserts both
/// directions against the committed set, so adding either half without the other
/// is a red gate.
#[must_use]
pub fn recorded_tasks() -> Vec<&'static str> {
    RECORDINGS.iter().map(|recording| recording.task).collect()
}

/// The held-out comparison over the committed frozen set.
#[derive(Debug)]
pub struct Holdout {
    root: PathBuf,
    scratch: PathBuf,
    frozen: Frozen,
}

impl Holdout {
    /// Load the frozen set under `root`, measuring in workspaces under
    /// `scratch`.
    ///
    /// `scratch` is a directory the caller owns and that nothing else writes:
    /// every run gets `<scratch>/<side>-<task>` and that directory is emptied
    /// before the run. It must be outside the checkout - a fixture inside a git
    /// repository is a fixture whose "is there a repository here" answers about
    /// the parent.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when the frozen corpus and its lock disagree, and
    /// [`ImproveError::Io`] when a file cannot be read.
    pub fn new(root: &Path, scratch: &Path) -> Result<Self, ImproveError> {
        Ok(Self {
            root: root.to_path_buf(),
            scratch: scratch.to_path_buf(),
            frozen: Frozen::load(root)?,
        })
    }

    /// The tasks the comparison measures, in id order.
    #[must_use]
    pub fn tasks(&self) -> &[Task] {
        self.frozen.tasks()
    }

    /// The frozen set's digest, so a record can name the ruler.
    #[must_use]
    pub fn digest(&self) -> String {
        self.frozen.digest()
    }

    /// Run both profiles over every held-out task and report the vector.
    ///
    /// The two sides share the task, the recording, the fixture clock and the
    /// model, and each side gets a fresh workspace. The order of the sides
    /// alternates by task index, so a host that slows down mid-run lands on both
    /// rather than on whichever ran second - the same interleave
    /// [`crate::replen_evals::improve::Tester::measure`] uses.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when a frozen task has no recording, and
    /// [`ImproveError::Io`] when a workspace cannot be prepared or a task's
    /// check cannot read a file it found.
    pub fn compare(&self, baseline: &Profile, candidate: &Profile) -> Result<Vector, ImproveError> {
        let mut rows = Vec::with_capacity(self.frozen.len());
        for (index, task) in self.frozen.tasks().iter().enumerate() {
            let recording = Recording::for_task(task.id()).ok_or_else(|| ImproveError::Set {
                path: self.root.join(frozen_file()),
                reason: format!(
                    "task `{}` has no recording; the comparison cannot measure it",
                    task.id()
                ),
            })?;
            let (first, second) = if index.is_multiple_of(2) {
                (Side::Baseline, Side::Candidate)
            } else {
                (Side::Candidate, Side::Baseline)
            };
            let first_measures = self.measure(
                task,
                recording,
                profile_for(first, baseline, candidate),
                first,
            )?;
            let second_measures = self.measure(
                task,
                recording,
                profile_for(second, baseline, candidate),
                second,
            )?;
            let (baseline_measures, candidate_measures) = match first {
                Side::Baseline => (first_measures, second_measures),
                Side::Candidate => (second_measures, first_measures),
            };
            rows.push(Row::new(task.id(), baseline_measures, candidate_measures));
        }
        Ok(Vector::new(rows))
    }

    /// Run one task on one side and read the measures off the run.
    fn measure(
        &self,
        task: &Task,
        recording: &Recording,
        profile: &Profile,
        side: Side,
    ) -> Result<Measures, ImproveError> {
        let workspace = self
            .scratch
            .join(format!("{}-{}", side.as_str(), task.id()));
        reset(&workspace)?;
        let mut scenario = Scenario::new(task.statement())
            .with_instructions(profile.system())
            .with_credits(profile.credits())
            .with_tools(recording.tools)
            .with_script((recording.script)());
        for (path, contents) in task.files() {
            scenario = scenario.with_file(path.clone(), contents.clone());
        }
        let outcome = runner::run_scenario(&scenario, &workspace).map_err(|reason| {
            ImproveError::Measurement {
                task: task.id().to_owned(),
                side,
                reason,
            }
        })?;
        let accepted = task.run(&workspace)?;
        let delivered = outcome
            .requests
            .iter()
            .any(|request| mentions(request, recording.required));
        Ok(Measures {
            outcome: accepted.accepted() && delivered,
            calls: u32::try_from(outcome.model_calls).unwrap_or(u32::MAX),
            failures: failures(&outcome),
            context_bytes: outcome.requests.iter().map(context_bytes).sum(),
            input_tokens: outcome.usage.input,
            cache_read: outcome.usage.cache_read,
        })
    }
}

/// The profile `side` names.
const fn profile_for<'a>(side: Side, baseline: &'a Profile, candidate: &'a Profile) -> &'a Profile {
    match side {
        Side::Baseline => baseline,
        Side::Candidate => candidate,
    }
}

/// Empty `workspace`, creating it, so no earlier run can make this one pass.
fn reset(workspace: &Path) -> Result<(), ImproveError> {
    match fs::remove_dir_all(workspace) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(ImproveError::Io {
                path: workspace.to_path_buf(),
                source,
            });
        }
    }
    fs::create_dir_all(workspace).map_err(|source| ImproveError::Io {
        path: workspace.to_path_buf(),
        source,
    })
}

/// The bytes of context one request delivered.
///
/// The message text and the tool declarations, which is what the adapter puts
/// on the wire. Counted from the request the recorder captured rather than from
/// the compiler's report: the compiler can drop a section, and a dropped section
/// was never delivered.
fn context_bytes(request: &CompletionRequest) -> u64 {
    let messages: usize = request
        .messages
        .iter()
        .map(|message| {
            message.content.text().len()
                + message
                    .tool_calls
                    .iter()
                    .map(|call| call.name.len() + call.arguments.len())
                    .sum::<usize>()
        })
        .sum();
    let tools: usize = request
        .tools
        .iter()
        .map(|tool| tool.name.len() + tool.description.len() + tool.parameters.to_string().len())
        .sum();
    u64::try_from(messages.saturating_add(tools)).unwrap_or(u64::MAX)
}

/// Whether any message of `request` carries `fact`.
fn mentions(request: &CompletionRequest, fact: &str) -> bool {
    request
        .messages
        .iter()
        .any(|message| message.content.text().contains(fact))
}

/// The steps that failed: refused tool calls, plus one for a run that errored.
fn failures(outcome: &Outcome) -> u32 {
    let refused = outcome
        .trace
        .iter()
        .filter(|step| step.is_refusal())
        .count();
    u32::try_from(refused)
        .unwrap_or(u32::MAX)
        .saturating_add(u32::from(outcome.error.is_some()))
}
