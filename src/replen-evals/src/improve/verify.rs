//! The tester and the verifier: measure old and new in one run, then judge.
//!
//! The trap this module exists to close is a comparison across runs. A candidate
//! measured today against a baseline recorded last week "improves" by whatever
//! the machine, the provider or the cache did in between. So the API makes the
//! stored baseline unexpressible:
//!
//! - [`Tester::measure`] is the only place a measurement is made. It calls the
//!   caller's callback for the old side and the new side of every frozen task,
//!   alternating which side goes first, and stamps both with one run id, one
//!   host and one frozen digest.
//! - [`Pair`] has private fields and no public constructor. A `Pair` cannot be
//!   assembled from two reports, and a report has no way to enter one.
//! - [`Verifier::compare`] takes a `Pair` and nothing else. There is no method
//!   that takes a number, a stored report or a baseline path.
//!
//! Measuring is not judging: [`Tester`] never returns a verdict, and [`Verifier`]
//! never sees a candidate's content. The verifier's answer is three-valued
//! ([`Verdict`]) because `equal` is the most common real answer; a loop that must
//! declare an improvement will invent one.
//!
//! # A `Pair` cannot be assembled from stored reports
//!
//! The fields are private and there is no public constructor, so a stored
//! baseline cannot be turned into the value the verifier reads:
//!
//! ```compile_fail,E0451
//! use replen_base::replen_evals::improve::Pair;
//!
//! // Every field is private; a stored report cannot become a pair.
//! let pair = Pair {
//!     run: 1,
//!     host: String::new(),
//!     frozen: String::new(),
//!     baseline: String::new(),
//!     candidate: String::new(),
//!     tasks: Vec::new(),
//! };
//! # let _ = pair;
//! ```
//!
//! # What the numbers are
//!
//! Per task and per side: whether the deterministic acceptance check accepted
//! the workspace, the budget's settled cost in micro-credits, the wall clock in
//! milliseconds, the input and output tokens separately, and the four measures
//! H9.2 names - model calls, failed steps, context bytes delivered and the
//! prompt tokens served from a cache.
//!
//! The verdict is not a composite of them. It is the rule
//! [`crate::replen_evals::improve::Vector::decide`] states: a proposal is promoted only if no task's
//! outcome worsened and at least one measure improved. Cost, wall clock and
//! tokens are reported beside the measures and are never the reason a candidate
//! is kept, because under the fixture clock the wall clock is the transcript's
//! own `wait` calls and a number that cannot move must not decide a promotion.

use std::cell::Cell;
use std::path::Path;

use crate::replen_evals::improve::{Candidate, Frozen, ImproveError, Task};

/// Which side of a comparison a measurement belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The instructions as they are.
    Baseline,
    /// The candidate instructions.
    Candidate,
}

impl Side {
    /// The name a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Candidate => "candidate",
        }
    }
}

/// One task, one side: the facts the comparison reads, and the check's verdict.
///
/// The four facts in the middle are H9.2's measures - calls, failures, context
/// bytes and the cache ratio - and they are the ones a comparison may promote
/// on. `cost_micros`, `wall_ms` and the token counts are reported beside them
/// and are not gated: under the fixture clock the wall clock is the transcript's
/// `wait` calls, and a measure that cannot move must not be the reason a
/// candidate is kept.
/// Whether one task run passed its checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// The task passed.
    Passed,
    /// The task failed.
    Failed,
}

/// One task, one side: the facts the comparison reads, and the check's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// Whether the task's deterministic acceptance check accepted the result.
    pub passed: bool,
    /// The budget ledger's settled spend, in micro-credits.
    pub cost_micros: u64,
    /// Wall clock from task start to the result, in milliseconds.
    pub wall_ms: u64,
    /// Input tokens the run used.
    pub input_tokens: u64,
    /// Output tokens the run produced.
    pub output_tokens: u64,
    /// Model calls the loop made for this task.
    pub calls: u32,
    /// Steps that failed: a refused tool call, or a run that returned an error.
    pub failures: u32,
    /// Bytes of context the loop sent the model for this task.
    ///
    /// The sum over the run's requests of its message text and its tool
    /// declarations, measured from the requests the recorder captured. It is
    /// the delivered context, not the compiled context: a section the compiler
    /// dropped was never sent and is not counted here.
    pub context_bytes: u64,
    /// Prompt tokens the provider reported as served from a cache.
    pub cache_read: u64,
}

impl Observation {
    /// A measurement with the five reported numbers and no measures yet.
    ///
    /// The measures are zero until [`Observation::with_measures`] is called.
    /// A caller that never calls it produces a row that cannot promote
    /// anything, which is the safe direction: an unmeasured comparison reports
    /// `equal`.
    #[must_use]
    pub const fn new(
        outcome: Outcome,
        cost_micros: u64,
        wall_ms: u64,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Self {
        Self {
            passed: matches!(outcome, Outcome::Passed),
            cost_micros,
            wall_ms,
            input_tokens,
            output_tokens,
            calls: 0,
            failures: 0,
            context_bytes: 0,
            cache_read: 0,
        }
    }

    /// The same measurement with the four measures H9.2 names.
    #[must_use]
    pub const fn with_measures(
        mut self,
        calls: u32,
        failures: u32,
        context_bytes: u64,
        cache_read: u64,
    ) -> Self {
        self.calls = calls;
        self.failures = failures;
        self.context_bytes = context_bytes;
        self.cache_read = cache_read;
        self
    }

    /// Input and output tokens together.
    #[must_use]
    pub const fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    /// The share of the prompt served from a cache, as a whole percentage.
    ///
    /// `None` when the provider reported no prompt tokens at all: a ratio over
    /// nothing is not zero, it is unmeasured.
    #[must_use]
    pub const fn cache_ratio(&self) -> Option<u64> {
        if self.input_tokens == 0 {
            return None;
        }
        Some(self.cache_read.saturating_mul(100) / self.input_tokens)
    }
}

/// One frozen task measured on both sides in the same run.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TaskMeasurement {
    task: String,
    baseline: Observation,
    candidate: Observation,
}

/// Old and new measured in one run on one frozen set.
///
/// The fields are private and there is no public constructor. The only way to a
/// `Pair` is [`Tester::measure`], which is the property the verifier rests on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    run: u64,
    host: String,
    frozen: String,
    baseline: String,
    candidate: String,
    tasks: Vec<TaskMeasurement>,
}

impl Pair {
    /// The run id both sides share.
    #[must_use]
    pub const fn run(&self) -> u64 {
        self.run
    }

    /// The host both sides were measured on.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The frozen set's digest both sides were measured against.
    #[must_use]
    pub fn frozen(&self) -> &str {
        &self.frozen
    }

    /// The baseline candidate's digest.
    #[must_use]
    pub fn baseline_digest(&self) -> &str {
        &self.baseline
    }

    /// The measured candidate's digest.
    #[must_use]
    pub fn candidate_digest(&self) -> &str {
        &self.candidate
    }

    /// Every task's row, in id order.
    #[must_use]
    pub fn tasks(&self) -> Vec<(&str, &Observation, &Observation)> {
        self.tasks
            .iter()
            .map(|row| (row.task.as_str(), &row.baseline, &row.candidate))
            .collect()
    }

    /// How many tasks were measured.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Whether no task was measured, which [`Tester::measure`] cannot return
    /// for a loaded frozen set.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// The aggregate numbers on one side.
    #[must_use]
    pub fn numbers(&self, side: Side) -> Numbers {
        let mut numbers = Numbers {
            tasks: u32::try_from(self.tasks.len()).unwrap_or(u32::MAX),
            ..Numbers::default()
        };
        for row in &self.tasks {
            let observation = match side {
                Side::Baseline => &row.baseline,
                Side::Candidate => &row.candidate,
            };
            if observation.passed {
                numbers.passes = numbers.passes.saturating_add(1);
            }
            numbers.cost_micros = numbers.cost_micros.saturating_add(observation.cost_micros);
            numbers.wall_ms = numbers.wall_ms.saturating_add(observation.wall_ms);
            numbers.input_tokens = numbers
                .input_tokens
                .saturating_add(observation.input_tokens);
            numbers.output_tokens = numbers
                .output_tokens
                .saturating_add(observation.output_tokens);
            numbers.calls = numbers.calls.saturating_add(observation.calls);
            numbers.failures = numbers.failures.saturating_add(observation.failures);
            numbers.context_bytes = numbers
                .context_bytes
                .saturating_add(observation.context_bytes);
            numbers.cache_read = numbers.cache_read.saturating_add(observation.cache_read);
        }
        numbers
    }

    /// The measurement of one task on one side.
    #[must_use]
    pub fn task(&self, task: &str, side: Side) -> Option<&Observation> {
        self.tasks
            .iter()
            .find(|row| row.task == task)
            .map(|row| match side {
                Side::Baseline => &row.baseline,
                Side::Candidate => &row.candidate,
            })
    }
}

/// The aggregate numbers of one side.
///
/// An aggregate is for the report; the verdict is not computed from it. Pass
/// count summed over tasks hides a task that flipped one way while another
/// flipped back, so [`Verifier::compare`] reads the per-task rows and the
/// aggregate is only what a reader sees first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Numbers {
    /// The tasks the check accepted.
    pub passes: u32,
    /// The tasks measured.
    pub tasks: u32,
    /// Settled spend, in micro-credits.
    pub cost_micros: u64,
    /// Aggregated wall clock, in milliseconds.
    pub wall_ms: u64,
    /// Input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Model calls, summed over the tasks.
    pub calls: u32,
    /// Failed steps, summed over the tasks.
    pub failures: u32,
    /// Context bytes delivered, summed over the tasks.
    pub context_bytes: u64,
    /// Prompt tokens served from a cache, summed over the tasks.
    pub cache_read: u64,
}

impl Numbers {
    /// Input and output tokens together.
    #[must_use]
    pub const fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    /// The share of the prompt served from a cache, as a whole percentage.
    ///
    /// `None` when no prompt tokens were reported.
    #[must_use]
    pub const fn cache_ratio(&self) -> Option<u64> {
        if self.input_tokens == 0 {
            return None;
        }
        Some(self.cache_read.saturating_mul(100) / self.input_tokens)
    }
}

/// The three-valued answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The candidate beats the baseline on the frozen set.
    Better,
    /// The candidate and the baseline measured the same.
    Equal,
    /// The baseline beats the candidate.
    Worse,
}

impl Verdict {
    /// The name the board and a report use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Better => "better",
            Self::Equal => "equal",
            Self::Worse => "worse",
        }
    }

    /// The verdict a wire name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "better" => Some(Self::Better),
            "equal" => Some(Self::Equal),
            "worse" => Some(Self::Worse),
            _ => None,
        }
    }
}

/// The verifier's answer: the verdict and the numbers it was reached from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Comparison {
    verdict: Verdict,
    baseline: Numbers,
    candidate: Numbers,
}

impl Comparison {
    /// The verdict.
    #[must_use]
    pub const fn verdict(&self) -> Verdict {
        self.verdict
    }

    /// The baseline's aggregate numbers.
    #[must_use]
    pub const fn baseline(&self) -> Numbers {
        self.baseline
    }

    /// The candidate's aggregate numbers.
    #[must_use]
    pub const fn candidate(&self) -> Numbers {
        self.candidate
    }

    /// The comparison as one line, for a report or a commit body.
    ///
    /// The measures come before the reported numbers, because they are what the
    /// verdict was reached from; the cache ratio is the side's own, and `-`
    /// when no prompt tokens were reported.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "{}: pass {}/{} -> {}/{}, calls {} -> {}, failures {} -> {}, context {} -> {} B, \
             cache {} -> {}, cost {} -> {}, wall {} -> {}, tokens {} -> {}",
            self.verdict.as_str(),
            self.baseline.passes,
            self.baseline.tasks,
            self.candidate.passes,
            self.candidate.tasks,
            self.baseline.calls,
            self.candidate.calls,
            self.baseline.failures,
            self.candidate.failures,
            self.baseline.context_bytes,
            self.candidate.context_bytes,
            ratio(self.baseline.cache_ratio()),
            ratio(self.candidate.cache_ratio()),
            self.baseline.cost_micros,
            self.candidate.cost_micros,
            self.baseline.wall_ms,
            self.candidate.wall_ms,
            self.baseline.tokens(),
            self.candidate.tokens()
        )
    }
}

/// A cache ratio for a report, or `-` when it was not measured.
fn ratio(percent: Option<u64>) -> String {
    percent.map_or_else(|| String::from("-"), |percent| format!("{percent}%"))
}

/// The tester: it runs the frozen set and it cannot decide what the result means.
#[derive(Debug)]
pub struct Tester {
    frozen: Frozen,
    host: String,
    runs: Cell<u64>,
}

impl Tester {
    /// Load the frozen set under `root` and bind the tester to `host`.
    ///
    /// `host` is an opaque identifier the caller supplies, such as the machine
    /// name. Both sides of a comparison are stamped with it, so a report says
    /// where it was measured without reading a clock or a hostname itself.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when the frozen corpus and its lock disagree, and
    /// [`ImproveError::Io`] when a file cannot be read.
    pub fn new(root: &Path, host: impl Into<String>) -> Result<Self, ImproveError> {
        Ok(Self {
            frozen: Frozen::load(root)?,
            host: host.into(),
            runs: Cell::new(0),
        })
    }

    /// The set this tester measures against.
    #[must_use]
    pub const fn frozen(&self) -> &Frozen {
        &self.frozen
    }

    /// Measure the baseline and the candidate on every frozen task.
    ///
    /// `baseline` is the caller's digest of the instructions the current tree
    /// carries; `candidate` is the proposal. Both are opaque to this module: the
    /// tester does not read a candidate's content and cannot decide what the
    /// result means. `run` is the executor seam: the caller maps a side and a
    /// task to one [`Observation`]. The two calls for one task happen before the
    /// next task starts, and the first side alternates by task index, so a slow
    /// period on the host lands on both sides rather than on whichever ran
    /// later.
    ///
    /// The returned [`Pair`] carries one run id for both sides. That is what
    /// "same run" means here, and it is why a stored baseline cannot be handed
    /// to [`Verifier::compare`]: there is no number to hand it.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Measurement`] when the callback fails, naming the task and
    /// the side.
    pub fn measure<F>(
        &self,
        baseline: &str,
        candidate: &Candidate,
        mut run: F,
    ) -> Result<Pair, ImproveError>
    where
        F: FnMut(Side, &Task) -> Result<Observation, String>,
    {
        let run_id = self.runs.get().saturating_add(1);
        self.runs.set(run_id);
        let mut rows = Vec::with_capacity(self.frozen.len());
        for (index, task) in self.frozen.tasks().iter().enumerate() {
            let (first, second) = if index.is_multiple_of(2) {
                (Side::Baseline, Side::Candidate)
            } else {
                (Side::Candidate, Side::Baseline)
            };
            let first_observation =
                run(first, task).map_err(|reason| ImproveError::Measurement {
                    task: task.id().to_owned(),
                    side: first,
                    reason,
                })?;
            let second_observation =
                run(second, task).map_err(|reason| ImproveError::Measurement {
                    task: task.id().to_owned(),
                    side: second,
                    reason,
                })?;
            let (baseline_observation, candidate_observation) = match first {
                Side::Baseline => (first_observation, second_observation),
                Side::Candidate => (second_observation, first_observation),
            };
            rows.push(TaskMeasurement {
                task: task.id().to_owned(),
                baseline: baseline_observation,
                candidate: candidate_observation,
            });
        }
        Ok(Pair {
            run: run_id,
            host: self.host.clone(),
            frozen: self.frozen.digest(),
            baseline: baseline.to_owned(),
            candidate: candidate.digest(),
            tasks: rows,
        })
    }
}

/// The verifier: it turns a measured pair into a verdict and edits nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Verifier;

impl Verifier {
    /// A verifier.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Compare the two sides of `pair`.
    ///
    /// The rule is [`crate::replen_evals::improve::Vector::decide`]'s, and it is the
    /// same function the held-out comparison applies: a proposal is promoted
    /// only when no task's outcome worsened and at least one measure improved.
    /// The verdict is that decision, three-valued; the aggregate [`Numbers`] are
    /// returned for the report and are not what the verdict was computed from.
    #[must_use]
    pub fn compare(&self, pair: &Pair) -> Comparison {
        let baseline = pair.numbers(Side::Baseline);
        let candidate = pair.numbers(Side::Candidate);
        let verdict = crate::replen_evals::improve::holdout::vector_of(pair)
            .decide()
            .verdict();
        Comparison {
            verdict,
            baseline,
            candidate,
        }
    }
}
