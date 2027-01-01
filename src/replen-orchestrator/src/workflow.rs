//! The seventh layer, as the orchestrator uses it: the typed graph and the one
//! executor that runs it.
//!
//! The graph lives in [`crate::replen_plan::workflow`], beside the plan store whose states
//! its nodes tag; this module re-exports it and adds the executor, so there is
//! one node vocabulary and no second graph. The re-export is the point: the
//! moment this module grew its own node type it would become the eighth layer,
//! and a graph the executor runs could differ from the graph a client draws.

use std::collections::BTreeMap;
use std::fmt;

pub use crate::replen_plan::workflow::*;

/// The identity a run records on the item it produces.
///
/// `hash` is the loader's content hash of the document that won; the executor
/// does not hash bytes itself because it reads none. `sealed` is the loaded
/// graph's seal, computed against the shipped procedure by
/// [`Workflow::seal_against`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RunIdentity {
    /// The workflow's name.
    pub name: String,
    /// The content hash of the document that won.
    pub hash: String,
    /// Whether the loaded graph keeps the shipped procedure.
    pub sealed: bool,
}

/// Whether a loaded workflow keeps the shipped procedure.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SealStatus {
    /// The loaded graph keeps the shipped procedure.
    Sealed,
    /// The loaded graph differs from the shipped procedure.
    Unsealed,
}

impl From<bool> for SealStatus {
    fn from(value: bool) -> Self {
        if value { Self::Sealed } else { Self::Unsealed }
    }
}

impl RunIdentity {
    /// An identity for a loaded workflow.
    #[must_use]
    pub fn new(name: impl Into<String>, hash: impl Into<String>, sealed: SealStatus) -> Self {
        Self {
            name: name.into(),
            hash: hash.into(),
            sealed: matches!(sealed, SealStatus::Sealed),
        }
    }

    /// The line the item records, exactly as it is written.
    ///
    /// A sealed graph records its name and hash; an unsealed one says so, because
    /// a reader of the item has to be able to tell that the procedure was not the
    /// shipped one without reading the trust store.
    #[must_use]
    pub fn workflow_line(&self) -> String {
        if self.sealed {
            format!("workflow: {}@{}", self.name, self.hash)
        } else {
            format!("workflow: {}@{} (unsealed)", self.name, self.hash)
        }
    }
}

impl fmt::Display for RunIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.workflow_line())
    }
}

// ---------------------------------------------------------------- the effects

/// A typed refusal an effect returns. The code is the contract; the message is
/// what a person reads.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Refusal {
    /// The stable code, such as `BOARD_WRONG_STATE` or `workflow-gate-red`.
    pub code: String,
    /// The sentence that accompanies the code.
    pub message: String,
}

impl Refusal {
    /// A refusal with a code and a message.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// What a command action's host observed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommandOutcome {
    /// The process exit code.
    pub exit_code: i32,
    /// Standard output, unchanged.
    pub stdout: String,
    /// Standard error, unchanged.
    pub stderr: String,
    /// Whether the process exceeded the host's deadline.
    pub timed_out: bool,
}

/// The classification `scripts/coord/evidence.py` gives a gate run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EvidenceClass {
    /// Exit 0 and the output shows work happened.
    Pass,
    /// Exit 0 and the output proves nothing.
    Vacuous,
    /// Non-zero exit.
    Fail,
}

/// What a gate action's host observed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GateOutcome {
    /// The evidence classification.
    pub class: EvidenceClass,
    /// The output the classification read.
    pub output: String,
    /// Whether the gate exceeded the host's deadline.
    pub timed_out: bool,
}

/// One model call, as the graph describes it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AgentRequest {
    /// The role the run acts as.
    pub role: String,
    /// The brief, with placeholders already substituted.
    pub brief: String,
    /// Whether the run must record evidence.
    pub evidence: AgentEvidence,
    /// The skills the run may compose.
    pub skills: Vec<crate::replen_plan::SkillRef>,
    /// The artifact name the action's output schema names.
    pub output: String,
    /// Whether the output schema yields a verdict.
    pub yields_verdict: bool,
}

/// What an agent produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AgentReply {
    /// The artifact's scalar value, such as a commit sha or a report.
    pub value: String,
    /// The verdict, when the action yields one. It must be `pass` or `fail`.
    pub verdict: Option<String>,
    /// Named values a later action in the same list may substitute.
    pub values: BTreeMap<String, String>,
}

/// The two outcomes of one model call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AgentOutcome {
    /// The run produced its artifact.
    Produced(AgentReply),
    /// The run refused the work.
    Refused(Refusal),
}

/// Everything the executor cannot do itself, supplied by the caller.
///
/// The executor decides; it reads no clock, no file, no socket and no
/// environment. A command is a process the host runs, a gate is a command the
/// host classifies through `scripts/coord/evidence.py`, an agent is a model the
/// host asks once, a human is an answer the host collects, and `facts` is the
/// board state the host can read. An agent action cannot mutate run state
/// because this trait has no method that could: it returns an artifact.
pub trait Effects {
    /// Run one command, without a shell, and return what it did.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] when the command cannot be run or the host classifies
    /// it as a refusal; the refusal carries the code the run records.
    fn command(&mut self, argv: &[String]) -> Result<CommandOutcome, Refusal>;
    /// Run one gate and classify it as `evidence.py` does.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] when the gate cannot run at all; a gate that runs and
    /// fails is a [`GateOutcome`], not a refusal, because its result is the
    /// thing the policy is about.
    fn gate(&mut self, argv: &[String]) -> Result<GateOutcome, Refusal>;
    /// Make one model call.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] when the model is unavailable or its answer cannot be
    /// read; the executor records the refusal rather than retrying it here.
    fn agent(&mut self, request: &AgentRequest) -> Result<AgentOutcome, Refusal>;
    /// Ask a person, with the closed set of answers.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] when nobody answers, which is the fifth rung failing
    /// to resolve. Checking the answer against `answers` is not required here:
    /// the executor refuses one outside the set with
    /// [`ExecutorError::InvalidAnswer`] after this returns, so an effect that
    /// hands back what the person said is complete.
    fn human(&mut self, prompt: &str, answers: &[Answer]) -> Result<String, Refusal>;
    /// The board fields the item currently carries, by name.
    fn facts(&mut self) -> BTreeMap<String, String>;
}

// --------------------------------------------------------------- the records

/// One action's outcome, for the run record.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ActionRecord {
    /// The 1-based position in the action list.
    pub action: usize,
    /// `command`, `agent`, `gate` or `human`.
    pub kind: &'static str,
    /// The artifact it produced.
    pub output: String,
    /// The artifact's scalar value.
    pub value: String,
    /// The process exit code, when the action ran a process.
    pub exit_code: Option<i32>,
    /// The process or model output, for a reader.
    pub output_text: String,
    /// The evidence classification, on a gate.
    pub classification: Option<&'static str>,
}

/// One transition, for the run record.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EdgeRecord {
    /// The edge name, as the document spells it.
    pub name: String,
    /// Its target.
    pub to: String,
    /// The work the transition itself ran.
    pub actions: Vec<ActionRecord>,
}

/// How a node's work ended, before its transition was chosen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// The actions and the exit predicate held.
    Succeeded,
    /// An action or the exit predicate failed.
    Failed,
    /// An action refused; a refusal is not a failure.
    Refused,
    /// An action exceeded its deadline.
    TimedOut,
    /// The graph reached a node with no forward edge.
    Completed,
}

impl Outcome {
    /// The word the step record and a test use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::TimedOut => "timed_out",
            Self::Completed => "completed",
        }
    }
}

/// One node entered, its actions, and the transition it took.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Step {
    /// The node entered.
    pub node: String,
    /// How its work ended.
    pub outcome: Outcome,
    /// The actions it ran, in order.
    pub actions: Vec<ActionRecord>,
    /// The transition taken, when one was.
    pub edge: Option<EdgeRecord>,
    /// The node the run moved to, when it moved.
    pub next: Option<String>,
    /// The typed code that stopped the node, when none was taken.
    pub stop: Option<Refusal>,
}

/// What one run did, deterministically.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RunReport {
    /// The graph's recorded identity.
    pub identity: RunIdentity,
    /// The line every item the run produced records.
    pub item_record: String,
    /// Every node entered, in order.
    pub steps: Vec<Step>,
}

/// The clock and ledger stamps one host measured for one step.
///
/// The executor reads no clock and settles no cost, so neither is in
/// [`RunReport`]: the host that runs the graph measures them. One stamp belongs
/// to one entry of [`RunReport::steps`], in the same order, and a missing stamp
/// is `None` rather than a zero that would read as a measured instant.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StepStamp {
    /// When the host entered the node.
    pub started_at_ms: Option<u64>,
    /// When the node's transition was chosen.
    pub finished_at_ms: Option<u64>,
    /// The weighted tokens the node's model calls settled, when the ledger
    /// recorded any.
    pub cost: Option<u64>,
}

impl StepStamp {
    /// When the step began and ended, as a duration.
    #[must_use]
    pub const fn elapsed_ms(&self) -> Option<u64> {
        match (self.started_at_ms, self.finished_at_ms) {
            (Some(start), Some(end)) => Some(end.saturating_sub(start)),
            _ => None,
        }
    }
}

/// One run, as the graph view reads it: the executor's report and the stamps
/// the host measured.
///
/// This is not a second trace. Every node, action, edge, outcome and refusal in
/// [`RunReport`] is the executor's own record; this type adds the run's start
/// and end, the node it is at while it is live, and one stamp per step. The
/// graph view and the rail both read it, so they cannot disagree about what was
/// taken or how often.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RunTrace {
    /// The executor's report.
    pub report: RunReport,
    /// The node the run is at, when it has not finished.
    pub current: Option<String>,
    /// When the host started the run.
    pub started_at_ms: Option<u64>,
    /// When the host saw the run end.
    pub finished_at_ms: Option<u64>,
    /// One stamp per entry of [`RunReport::steps`], in the same order.
    pub stamps: Vec<StepStamp>,
}

impl RunTrace {
    /// A trace around a finished or partial report, with no stamps.
    #[must_use]
    pub fn from_report(report: RunReport) -> Self {
        Self {
            stamps: vec![StepStamp::default(); report.steps.len()],
            current: None,
            started_at_ms: None,
            finished_at_ms: None,
            report,
        }
    }

    /// A trace that is still running at `node`.
    #[must_use]
    pub fn running(report: RunReport, node: impl Into<String>) -> Self {
        Self {
            current: Some(node.into()),
            ..Self::from_report(report)
        }
    }

    /// Record a step's stamps. An index outside the report is ignored, so a
    /// host that stamps a step it did not run cannot make the two lists drift.
    pub fn stamp(&mut self, index: usize, stamp: StepStamp) {
        if let Some(slot) = self.stamps.get_mut(index) {
            *slot = stamp;
        }
    }

    /// The stamp for the step at `index`.
    #[must_use]
    pub fn stamp_of(&self, index: usize) -> StepStamp {
        self.stamps.get(index).copied().unwrap_or_default()
    }

    /// The steps that entered `node`, in order.
    pub fn steps_of<'a>(&'a self, node: &'a str) -> impl Iterator<Item = &'a Step> + 'a {
        self.report
            .steps
            .iter()
            .filter(move |step| step.node == node)
    }

    /// How many times the trace took the edge `(from, name, to)`.
    #[must_use]
    pub fn taken(&self, from: &str, name: EdgeName, to: &str) -> u32 {
        self.report
            .steps
            .iter()
            .filter(|step| step.node == from)
            .filter(|step| {
                step.edge
                    .as_ref()
                    .is_some_and(|edge| edge.name == name.as_str() && edge.to == to)
            })
            .count()
            .try_into()
            .unwrap_or(u32::MAX)
    }

    /// Every declared loop's spend: `(from, name)` to how many times it was
    /// taken. A name that is not `retry` or `loop` is not counted, because a
    /// verdict return is not a retry.
    #[must_use]
    pub fn retries(&self) -> BTreeMap<(String, EdgeName), u32> {
        let mut counts: BTreeMap<(String, EdgeName), u32> = BTreeMap::new();
        for step in &self.report.steps {
            let Some(edge) = &step.edge else {
                continue;
            };
            let Ok(name) = EdgeName::parse(&edge.name) else {
                continue;
            };
            if !name.is_loop() {
                continue;
            }
            let count = counts.entry((step.node.clone(), name)).or_insert(0);
            *count = count.saturating_add(1);
        }
        counts
    }

    /// The run's word: what the last step says, or `running` while `current`
    /// names a node.
    #[must_use]
    pub fn state(&self) -> &'static str {
        if self.current.is_some() {
            return "running";
        }
        self.report
            .steps
            .last()
            .map_or("pending", |step| match (&step.stop, step.outcome) {
                (Some(stop), _) if stop.code == "workflow-bound-reached" => "failed",
                (_, Outcome::Refused) => "refused",
                (_, Outcome::TimedOut) => "timed_out",
                (Some(_), _) | (None, Outcome::Failed) => "failed",
                (None, Outcome::Succeeded | Outcome::Completed) => {
                    if step.next.is_some() {
                        "stopped"
                    } else {
                        "ok"
                    }
                }
            })
    }
}

// --------------------------------------------------------------- the refusals

/// Why the executor stopped.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ExecutorError {
    /// An action refused or failed and no edge explained it.
    Stopped {
        /// The node.
        node: String,
        /// The refusal the action produced.
        refusal: Refusal,
    },
    /// A declared retry or loop reached its bound.
    BoundReached {
        /// The node.
        node: String,
        /// The loop name.
        edge: EdgeName,
        /// The declared bound.
        max_retries: u32,
    },
    /// An unsealed graph tried to close an item as done.
    UnsealedDone {
        /// The node whose action would have closed it.
        node: String,
    },
    /// An unsealed graph ran a `dispatch.py` verb nobody has classified.
    ///
    /// This is the fail-closed arm: a verb in neither the done list nor the
    /// safe list is refused, so a new writer cannot land `done` before someone
    /// classifies it, whatever spelling it uses.
    UnsealedVerb {
        /// The node whose action would have run it.
        node: String,
        /// The verb that is not classified.
        verb: String,
    },
    /// A placeholder named a value no input or earlier artifact provided.
    UnboundPlaceholder {
        /// The node.
        node: String,
        /// The 1-based action.
        action: usize,
        /// The name that was not bound.
        name: String,
    },
    /// An action's `from` named an action that produced nothing.
    MissingFrom {
        /// The node.
        node: String,
        /// The 1-based action.
        action: usize,
        /// The index it named.
        from: u32,
    },
    /// A condition named an output no action of the node produced.
    MissingOutput {
        /// The node.
        node: String,
        /// The output.
        output: String,
    },
    /// A human answer was outside the action's closed set.
    InvalidAnswer {
        /// The node.
        node: String,
        /// The answer.
        answer: String,
        /// The answers the action offers.
        allowed: Vec<String>,
    },
    /// An agent that yields a verdict returned none.
    AgentNoVerdict {
        /// The node.
        node: String,
        /// The action.
        action: usize,
    },
    /// The command could not be split into words.
    BadCommand {
        /// The node.
        node: String,
        /// The action.
        action: usize,
        /// Why.
        message: String,
    },
    /// A run took more steps than one board can explain.
    StepLimit {
        /// The node the run was entering.
        node: String,
    },
}

impl ExecutorError {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Stopped { refusal, .. } => &refusal.code,
            Self::BoundReached { .. } => "workflow-bound-reached",
            Self::UnsealedDone { .. } => "workflow-unsealed-done",
            Self::UnsealedVerb { .. } => "workflow-unsealed-verb",
            Self::UnboundPlaceholder { .. } => "workflow-unbound-placeholder",
            Self::MissingFrom { .. } => "workflow-missing-from",
            Self::MissingOutput { .. } => "workflow-missing-output",
            Self::InvalidAnswer { .. } => "workflow-invalid-answer",
            Self::AgentNoVerdict { .. } => "workflow-agent-no-verdict",
            Self::BadCommand { .. } => "workflow-bad-command",
            Self::StepLimit { .. } => "workflow-step-limit",
        }
    }
}

impl fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped { node, refusal } => {
                write!(f, "node `{node}` stopped: {refusal}")
            }
            Self::BoundReached {
                node,
                edge,
                max_retries,
            } => write!(
                f,
                "node `{node}` reached the `{edge}` bound of {max_retries}; the loop is not spun"
            ),
            Self::UnsealedDone { node } => write!(
                f,
                "node `{node}` would close the item as done, and this graph is unsealed"
            ),
            Self::UnsealedVerb { node, verb } => write!(
                f,
                "node `{node}` runs `dispatch.py {verb}`, which is not classified; add it to SAFE_UNSEALED_VERBS or DONE_WRITING_VERBS"
            ),
            Self::UnboundPlaceholder { node, action, name } => write!(
                f,
                "node `{node}`'s action {action} names `{{{name}}}`, which no input or earlier artifact provides"
            ),
            Self::MissingFrom { node, action, from } => write!(
                f,
                "node `{node}`'s action {action} reads action {from}, which produced nothing"
            ),
            Self::MissingOutput { node, output } => {
                write!(f, "node `{node}` has no artifact named `{output}`")
            }
            Self::InvalidAnswer {
                node,
                answer,
                allowed,
            } => write!(
                f,
                "node `{node}` received `{answer}`, which is not one of {}",
                allowed.join(", ")
            ),
            Self::AgentNoVerdict { node, action } => write!(
                f,
                "node `{node}`'s agent action {action} yields a verdict and returned none"
            ),
            Self::BadCommand {
                node,
                action,
                message,
            } => write!(
                f,
                "node `{node}`'s action {action} is not a command: {message}"
            ),
            Self::StepLimit { node } => write!(
                f,
                "the run entered `{node}` past the step limit; a cycle is not a schedule"
            ),
        }
    }
}

impl std::error::Error for ExecutorError {}

// ---------------------------------------------------------------- the values

/// What one action produced.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Artifact {
    name: String,
    value: String,
    exit_code: Option<i32>,
    output: String,
    values: BTreeMap<String, String>,
}

/// The hard ceiling on one run. It is not a loop bound - those are declared and
/// enforced per edge - but a circuit breaker for a graph that returns through
/// conditions forever. A board run is tens of nodes, not thousands.
const STEP_LIMIT: usize = 4096;

// --------------------------------------------------------------- the executor

/// What one node-step has decided so far.
///
/// The executor's step used to carry six mutable locals through three hundred
/// lines; the fields are the same six, named so the helpers that fill them can
/// take the accumulator instead of borrowing each other's locals.
struct StepState {
    /// The outcome the node reached.
    outcome: Outcome,
    /// The refusal that stops the run, when one did.
    stop: Option<Refusal>,
    /// The error the run fails with, when the stop is a typed executor error.
    stop_error: Option<ExecutorError>,
    /// The node the run advances to, when it advances.
    next: Option<NodeId>,
    /// Whether the graph completed at this node.
    completed: bool,
    /// The transition record, when one was taken.
    edge_record: Option<EdgeRecord>,
}

impl StepState {
    /// A step that has decided nothing: it succeeded until something says not.
    const fn new() -> Self {
        Self {
            outcome: Outcome::Succeeded,
            stop: None,
            stop_error: None,
            next: None,
            completed: false,
            edge_record: None,
        }
    }
}

/// The deterministic runner of one graph.
///
/// It enters a node, runs its `on_enter` actions in order, evaluates the exit,
/// chooses a transition by its `when`, runs the transition's `on_transition`
/// actions and repeats. No model chooses a transition: the graph and the typed
/// outputs do. A declared retry or loop is bounded by its `max_retries`, and a
/// bound that is reached stops the run with a typed code rather than spinning.
pub struct Executor<'a> {
    workflow: &'a Workflow,
    identity: RunIdentity,
    inputs: BTreeMap<String, String>,
    effects: &'a mut dyn Effects,
    current: Option<NodeId>,
    pending: Option<EdgeName>,
    retries: BTreeMap<(NodeId, EdgeName), u32>,
    steps: Vec<Step>,
}

impl<'a> Executor<'a> {
    /// A run that begins at the graph's entry.
    #[must_use]
    pub fn new(
        workflow: &'a Workflow,
        identity: RunIdentity,
        inputs: BTreeMap<String, String>,
        effects: &'a mut dyn Effects,
    ) -> Self {
        Self {
            workflow,
            identity,
            inputs,
            effects,
            current: Some(workflow.entry.clone()),
            pending: None,
            retries: BTreeMap::new(),
            steps: Vec::new(),
        }
    }

    /// A run that resumes at a named node.
    ///
    /// A board run does not always begin at `open`: an item already in review is
    /// at `review`, and the caller knows that from the item. The node must exist
    /// in the graph and the graph must already be validated.
    #[must_use]
    pub fn start_at(
        workflow: &'a Workflow,
        identity: RunIdentity,
        inputs: BTreeMap<String, String>,
        node: NodeId,
        effects: &'a mut dyn Effects,
    ) -> Self {
        Self {
            workflow,
            identity,
            inputs,
            effects,
            current: Some(node),
            pending: None,
            retries: BTreeMap::new(),
            steps: Vec::new(),
        }
    }

    /// Offer the node an external event, such as a reviewer's finding against
    /// closed work. It is consumed by the next step that can take it.
    pub const fn trigger(&mut self, edge: EdgeName) {
        self.pending = Some(edge);
    }

    /// The node the run is at, when it has not finished.
    #[must_use]
    pub const fn current(&self) -> Option<&NodeId> {
        self.current.as_ref()
    }

    /// Every node entered so far.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The run's record, whether it finished or not.
    #[must_use]
    pub fn report(&self) -> RunReport {
        RunReport {
            identity: self.identity.clone(),
            item_record: self.identity.workflow_line(),
            steps: self.steps.clone(),
        }
    }

    /// Run until the graph completes or an action stops it.
    ///
    /// # Errors
    ///
    /// Returns the [`ExecutorError`] of the step that stopped the run, so the
    /// caller keeps both the steps already taken (in the error's record) and the
    /// reason the run did not finish.
    pub fn run(mut self) -> Result<RunReport, ExecutorError> {
        while self.current.is_some() {
            self.step()?;
        }
        Ok(self.report())
    }

    /// Enter the current node, run its work, take its transition and advance.
    ///
    /// One call is one node, not one action: the caller compares a run with a
    /// board operation after the node's transition has been chosen.
    ///
    /// # Errors
    ///
    /// Returns [`ExecutorError`] when the node cannot be entered or its work
    /// stops the run: a step limit, an unknown node, a refused action, a bound
    /// that is reached, or a refusal the run records as its stop.
    pub fn step(&mut self) -> Result<Step, ExecutorError> {
        let node_id = self
            .current
            .clone()
            .ok_or_else(|| ExecutorError::StepLimit {
                node: "<finished>".to_owned(),
            })?;
        if self.steps.len() >= STEP_LIMIT {
            return Err(ExecutorError::StepLimit {
                node: node_id.to_string(),
            });
        }
        let node =
            self.workflow
                .node(&node_id)
                .cloned()
                .ok_or_else(|| ExecutorError::MissingOutput {
                    node: node_id.to_string(),
                    output: "<node>".to_owned(),
                })?;

        let mut state = StepState::new();
        let (actions, artifacts) = self.run_actions(&node_id, &node, &mut state);
        self.check_exit(&node_id, &node, &artifacts, &mut state);
        let verdict = verdict_of(&artifacts);
        if state.outcome == Outcome::Succeeded {
            self.take_pass_edge(&node_id, verdict.as_deref(), &artifacts, &mut state);
        } else {
            self.take_other_edge(&node_id, verdict.as_deref(), &artifacts, &mut state);
        }
        self.finish_step(&node_id, actions, state)
    }

    /// Run the node's actions in order, stopping at the first that fails.
    fn run_actions(
        &mut self,
        node_id: &NodeId,
        node: &Node,
        state: &mut StepState,
    ) -> (Vec<ActionRecord>, Vec<Artifact>) {
        let mut actions = Vec::new();
        let mut artifacts: Vec<Artifact> = Vec::new();
        for (index, action) in node.actions.iter().enumerate() {
            match self.perform(node_id, index + 1, action, &artifacts) {
                Ok(artifact) => {
                    actions.push(record(index + 1, action, &artifact));
                    artifacts.push(artifact);
                }
                Err(failure) => {
                    actions.push(failure.record);
                    artifacts.extend(failure.artifact);
                    state.outcome = failure.outcome;
                    state.stop = Some(failure.refusal);
                    break;
                }
            }
        }
        (actions, artifacts)
    }

    /// Fail the step when the node's declared exit does not hold.
    fn check_exit(
        &mut self,
        node_id: &NodeId,
        node: &Node,
        artifacts: &[Artifact],
        state: &mut StepState,
    ) {
        if state.outcome == Outcome::Succeeded
            && let Some(exit) = &node.exit
        {
            let facts = self.effects.facts();
            if !predicate_holds(exit, artifacts, &facts) {
                state.outcome = Outcome::Failed;
                state.stop = Some(Refusal::new(
                    "workflow-exit",
                    format!("node `{node_id}` did not satisfy its exit"),
                ));
            }
        }
    }

    /// Take the pass edge of a node that succeeded, or complete the run.
    ///
    /// A failed transition is explained by the node's own error edge: the pass
    /// edge's merge ran and did not apply, so the fallback edge is what names
    /// the conflicted landing.
    fn take_pass_edge(
        &mut self,
        node_id: &NodeId,
        verdict: Option<&str>,
        artifacts: &[Artifact],
        state: &mut StepState,
    ) {
        let Some(edge) = self.choose(node_id, state.outcome, verdict, None, artifacts) else {
            state.completed = true;
            state.outcome = Outcome::Completed;
            return;
        };
        if let Err(error) = self.reserve(node_id, &edge) {
            state.stop = Some(Refusal::new(error.code().to_owned(), error.to_string()));
            state.stop_error = Some(error);
            return;
        }
        let (record, failure) = self.transition(node_id, &edge, artifacts);
        state.edge_record = Some(record);
        let Some(failure) = failure else {
            state.next = Some(edge.to.clone());
            return;
        };
        let fallback = self.choose(
            node_id,
            failure.outcome,
            verdict,
            Some(edge.name),
            artifacts,
        );
        let Some(fallback) = fallback else {
            state.stop = Some(failure.refusal);
            return;
        };
        let (record, second) = self.transition(node_id, &fallback, artifacts);
        state.edge_record = Some(EdgeRecord {
            name: fallback.name.as_str().to_owned(),
            to: fallback.to.to_string(),
            actions: record.actions,
        });
        if let Some(second) = second {
            state.stop = Some(second.refusal);
        } else {
            state.next = Some(fallback.to.clone());
        }
    }

    /// Take the edge of a node that failed or refused, when one applies.
    fn take_other_edge(
        &mut self,
        node_id: &NodeId,
        verdict: Option<&str>,
        artifacts: &[Artifact],
        state: &mut StepState,
    ) {
        let Some(edge) = self.choose(node_id, state.outcome, verdict, None, artifacts) else {
            return;
        };
        if let Err(error) = self.reserve(node_id, &edge) {
            state.stop = Some(Refusal::new(error.code().to_owned(), error.to_string()));
            state.stop_error = Some(error);
            return;
        }
        let (record, failure) = self.transition(node_id, &edge, artifacts);
        state.edge_record = Some(record);
        if let Some(failure) = failure {
            state.stop = Some(failure.refusal);
        } else {
            state.next = Some(edge.to.clone());
        }
    }

    /// Record the step and advance, stop or fail the run on what it decided.
    fn finish_step(
        &mut self,
        node_id: &NodeId,
        actions: Vec<ActionRecord>,
        state: StepState,
    ) -> Result<Step, ExecutorError> {
        let step = Step {
            node: node_id.to_string(),
            outcome: state.outcome,
            actions,
            edge: state.edge_record,
            next: state.next.as_ref().map(ToString::to_string),
            stop: state.stop.clone(),
        };
        self.steps.push(step.clone());

        if state.completed {
            self.current = None;
            return Ok(step);
        }
        if let Some(next) = state.next {
            self.current = Some(next);
            return Ok(step);
        }
        if let Some(error) = state.stop_error {
            return Err(error);
        }
        if let Some(refusal) = state.stop {
            return Err(ExecutorError::Stopped {
                node: node_id.to_string(),
                refusal,
            });
        }
        // A record node with no applicable edge is terminal.
        self.current = None;
        Ok(step)
    }

    /// Reserve one step of a declared loop's bound, or refuse to spin.
    fn reserve(&mut self, node: &NodeId, edge: &Edge) -> Result<(), ExecutorError> {
        if !edge.name.is_loop() {
            return Ok(());
        }
        let max_retries = edge.max_retries.unwrap_or(0);
        let taken = self.retries.entry((node.clone(), edge.name)).or_insert(0);
        if *taken >= max_retries {
            return Err(ExecutorError::BoundReached {
                node: node.to_string(),
                edge: edge.name,
                max_retries,
            });
        }
        *taken += 1;
        Ok(())
    }

    /// Choose one outgoing edge, deterministically.
    fn choose(
        &mut self,
        node: &NodeId,
        outcome: Outcome,
        verdict: Option<&str>,
        exclude: Option<EdgeName>,
        artifacts: &[Artifact],
    ) -> Option<Edge> {
        let facts = self.effects.facts();
        let pending = self.pending;
        let candidates: Vec<Edge> = self
            .workflow
            .edges_from(node)
            .into_iter()
            .filter(|edge| Some(edge.name) != exclude)
            .cloned()
            .collect();
        for edge in candidates {
            if !name_matches(edge.name, outcome, verdict, pending) {
                continue;
            }
            if let Some(condition) = &edge.when
                && !holds(condition, artifacts, &facts)
            {
                continue;
            }
            if edge.name == EdgeName::OnRefusal && pending == Some(EdgeName::OnRefusal) {
                self.pending = None;
            }
            return Some(edge);
        }
        None
    }

    /// Run a transition's actions and return its record and any failure.
    fn transition(
        &mut self,
        node: &NodeId,
        edge: &Edge,
        _node_artifacts: &[Artifact],
    ) -> (EdgeRecord, Option<Box<FailedAction>>) {
        let mut records = Vec::new();
        let mut artifacts: Vec<Artifact> = Vec::new();
        let mut failure = None;
        for (index, action) in edge.actions.iter().enumerate() {
            match self.perform(node, index + 1, action, &artifacts) {
                Ok(artifact) => {
                    records.push(record(index + 1, action, &artifact));
                    artifacts.push(artifact);
                }
                Err(failed) => {
                    let ActionFailure {
                        record: action_record,
                        outcome: failed_outcome,
                        refusal,
                        artifact,
                    } = *failed;
                    records.push(action_record);
                    if let Some(artifact) = artifact {
                        artifacts.push(artifact);
                    }
                    failure = Some(Box::new(FailedAction {
                        outcome: failed_outcome,
                        refusal,
                    }));
                    break;
                }
            }
        }
        (
            EdgeRecord {
                name: edge.name.as_str().to_owned(),
                to: edge.to.to_string(),
                actions: records,
            },
            failure,
        )
    }

    /// Perform one action.
    fn perform(
        &mut self,
        node: &NodeId,
        index: usize,
        action: &Action,
        earlier: &[Artifact],
    ) -> Result<Artifact, Box<ActionFailure>> {
        let call = ActionCall {
            node,
            index,
            action,
        };
        let bindings = self.bindings(&call, earlier)?;
        match &action.kind {
            ActionKind::Command { command } => self.perform_command(&call, command, bindings),
            ActionKind::Gate { gate } => self.perform_gate(&call, gate, bindings),
            ActionKind::Agent {
                role,
                brief,
                evidence,
                skills,
                yields_verdict,
            } => {
                let fields = AgentFields {
                    role,
                    brief,
                    evidence: *evidence,
                    skills,
                    yields_verdict: *yields_verdict,
                };
                self.perform_agent(&call, &fields, bindings)
            }
            ActionKind::Human { prompt, answers } => {
                self.perform_human(&call, prompt, answers, bindings)
            }
        }
    }

    /// The values one action reads: its `from` artifact, the run's inputs and
    /// the board's own fields, lowest layer last.
    fn bindings(
        &mut self,
        call: &ActionCall<'_>,
        earlier: &[Artifact],
    ) -> Result<BTreeMap<String, String>, Box<ActionFailure>> {
        let selected = call
            .action
            .from
            .map(|from| {
                earlier
                    .get(usize::try_from(from.get().saturating_sub(1)).unwrap_or(usize::MAX))
                    .cloned()
                    .ok_or_else(|| ExecutorError::MissingFrom {
                        node: call.node.to_string(),
                        action: call.index,
                        from: from.get(),
                    })
            })
            .transpose();
        let selected = match selected {
            Ok(value) => value,
            Err(error) => {
                return Err(ActionFailure::refused(
                    call.index,
                    call.action,
                    Refusal::new(error.code().to_owned(), error.to_string()),
                    None,
                ));
            }
        };
        let mut bindings = selected
            .as_ref()
            .map_or_default(|artifact| artifact.values.clone());
        for (name, value) in &self.inputs {
            bindings.insert(name.clone(), value.clone());
        }
        // The board's own fields are the values a cross-node flow reads: the
        // commit a report froze is on the item, and the next node's brief names
        // it. A field is the lowest layer, so an action's `from` and an explicit
        // run input both override it.
        for (name, value) in self.effects.facts() {
            bindings.entry(name).or_insert(value);
        }
        Ok(bindings)
    }

    /// Perform a hermetic command action.
    fn perform_command(
        &mut self,
        call: &ActionCall<'_>,
        command: &str,
        bindings: BTreeMap<String, String>,
    ) -> Result<Artifact, Box<ActionFailure>> {
        let ActionCall {
            node,
            index,
            action,
        } = *call;
        let argv = match substitute_argv(node, index, command, &bindings) {
            Ok(argv) => argv,
            Err(error) => return Err(ActionFailure::refused(index, action, error, None)),
        };
        if !self.identity.sealed {
            match classify_dispatch(&argv) {
                DoneRoute::Safe => {}
                DoneRoute::Done => {
                    let error = ExecutorError::UnsealedDone {
                        node: node.to_string(),
                    };
                    return Err(ActionFailure::refused(
                        index,
                        action,
                        Refusal::new(error.code().to_owned(), error.to_string()),
                        None,
                    ));
                }
                DoneRoute::Unclassified(verb) => {
                    let error = ExecutorError::UnsealedVerb {
                        node: node.to_string(),
                        verb,
                    };
                    return Err(ActionFailure::refused(
                        index,
                        action,
                        Refusal::new(error.code().to_owned(), error.to_string()),
                        None,
                    ));
                }
            }
        }
        match self.effects.command(&argv) {
            Ok(outcome) => {
                let mut values = bindings;
                let mut artifact = Artifact {
                    name: action.output.to_string(),
                    value: String::new(),
                    exit_code: Some(outcome.exit_code),
                    output: format!("{}{}", outcome.stdout, outcome.stderr),
                    values: BTreeMap::new(),
                };
                let combined = format!("{}{}", outcome.stdout, outcome.stderr);
                if let Some(value) = values.get(action.output.as_str()) {
                    artifact.value.clone_from(value);
                } else {
                    artifact.value = first_line(&outcome.stdout);
                }
                values.insert("exit".to_owned(), outcome.exit_code.to_string());
                values.insert("output".to_owned(), combined);
                values.insert(action.output.to_string(), artifact.value.clone());
                artifact.values = values;
                if outcome.timed_out {
                    return Err(ActionFailure::with_artifact(
                        index,
                        action,
                        Refusal::new(
                            "workflow-command-timed-out",
                            format!("`{}` exceeded its deadline", argv.join(" ")),
                        ),
                        artifact,
                        Outcome::TimedOut,
                    ));
                }
                if outcome.exit_code == 0 {
                    Ok(artifact)
                } else {
                    let refusal = parse_refusal(&outcome.stderr).unwrap_or_else(|| {
                        Refusal::new(
                            "workflow-command-failed",
                            format!("`{}` exited {}", argv.join(" "), outcome.exit_code),
                        )
                    });
                    Err(ActionFailure::with_artifact(
                        index,
                        action,
                        refusal,
                        artifact,
                        Outcome::Failed,
                    ))
                }
            }
            Err(refusal) => Err(ActionFailure::refused(index, action, refusal, None)),
        }
    }

    /// Perform a gate action and classify its result.
    fn perform_gate(
        &mut self,
        call: &ActionCall<'_>,
        gate: &str,
        bindings: BTreeMap<String, String>,
    ) -> Result<Artifact, Box<ActionFailure>> {
        let ActionCall {
            node,
            index,
            action,
        } = *call;
        let argv = match substitute_argv(node, index, gate, &bindings) {
            Ok(argv) => argv,
            Err(error) => return Err(ActionFailure::refused(index, action, error, None)),
        };
        match self.effects.gate(&argv) {
            Ok(outcome) => {
                let result = match outcome.class {
                    EvidenceClass::Pass => GateResult::Green,
                    EvidenceClass::Vacuous | EvidenceClass::Fail => GateResult::Red,
                };
                let value = result.as_str().to_owned();
                let mut values = bindings;
                values.insert("gate".to_owned(), value.clone());
                values.insert(action.output.to_string(), value.clone());
                let artifact = Artifact {
                    name: action.output.to_string(),
                    value,
                    exit_code: None,
                    output: outcome.output,
                    values,
                };
                if outcome.timed_out {
                    return Err(ActionFailure::with_artifact(
                        index,
                        action,
                        Refusal::new(
                            "workflow-gate-timed-out",
                            format!("gate `{}` exceeded its deadline", argv.join(" ")),
                        ),
                        artifact,
                        Outcome::TimedOut,
                    ));
                }
                if result == GateResult::Green {
                    Ok(artifact)
                } else {
                    Err(ActionFailure::with_artifact(
                        index,
                        action,
                        Refusal::new(
                            "workflow-gate-red",
                            format!(
                                "gate `{}` is {}",
                                argv.join(" "),
                                classification_word(outcome.class)
                            ),
                        ),
                        artifact,
                        Outcome::Failed,
                    ))
                }
            }
            Err(refusal) => Err(ActionFailure::refused(index, action, refusal, None)),
        }
    }

    /// Perform one model call.
    fn perform_agent(
        &mut self,
        call: &ActionCall<'_>,
        fields: &AgentFields<'_>,
        bindings: BTreeMap<String, String>,
    ) -> Result<Artifact, Box<ActionFailure>> {
        let ActionCall {
            node,
            index,
            action,
        } = *call;
        let brief = match substitute_text(fields.brief, &bindings) {
            Ok(text) => text,
            Err(name) => {
                let error = ExecutorError::UnboundPlaceholder {
                    node: node.to_string(),
                    action: index,
                    name,
                };
                return Err(ActionFailure::refused(
                    index,
                    action,
                    Refusal::new(error.code().to_owned(), error.to_string()),
                    None,
                ));
            }
        };
        let request = AgentRequest {
            role: fields.role.to_owned(),
            brief,
            evidence: fields.evidence,
            skills: fields.skills.to_vec(),
            output: action.output.to_string(),
            yields_verdict: fields.yields_verdict,
        };
        match self.effects.agent(&request) {
            Ok(AgentOutcome::Produced(reply)) => {
                let mut values = bindings;
                for (name, value) in reply.values {
                    values.insert(name, value);
                }
                let mut value = reply.value;
                if fields.yields_verdict {
                    if let Some(verdict) = &reply.verdict {
                        value.clone_from(verdict);
                        values.insert("verdict".to_owned(), verdict.clone());
                    } else {
                        let error = ExecutorError::AgentNoVerdict {
                            node: node.to_string(),
                            action: index,
                        };
                        return Err(ActionFailure::refused(
                            index,
                            action,
                            Refusal::new(error.code().to_owned(), error.to_string()),
                            None,
                        ));
                    }
                }
                values.insert(action.output.to_string(), value.clone());
                Ok(Artifact {
                    name: action.output.to_string(),
                    value,
                    exit_code: None,
                    output: String::new(),
                    values,
                })
            }
            Ok(AgentOutcome::Refused(refusal)) => {
                Err(ActionFailure::refused(index, action, refusal, None))
            }
            Err(refusal) => Err(ActionFailure::refused(index, action, refusal, None)),
        }
    }

    /// Ask a person, and refuse an answer outside the offered set.
    fn perform_human(
        &mut self,
        call: &ActionCall<'_>,
        prompt: &str,
        answers: &[Answer],
        bindings: BTreeMap<String, String>,
    ) -> Result<Artifact, Box<ActionFailure>> {
        let ActionCall {
            node,
            index,
            action,
        } = *call;
        let prompt = match substitute_text(prompt, &bindings) {
            Ok(text) => text,
            Err(name) => {
                let error = ExecutorError::UnboundPlaceholder {
                    node: node.to_string(),
                    action: index,
                    name,
                };
                return Err(ActionFailure::refused(
                    index,
                    action,
                    Refusal::new(error.code().to_owned(), error.to_string()),
                    None,
                ));
            }
        };
        match self.effects.human(&prompt, answers) {
            Ok(answer) => {
                if !answers.iter().any(|allowed| allowed.as_str() == answer) {
                    let error = ExecutorError::InvalidAnswer {
                        node: node.to_string(),
                        answer,
                        allowed: answers.iter().map(ToString::to_string).collect(),
                    };
                    return Err(ActionFailure::refused(
                        index,
                        action,
                        Refusal::new(error.code().to_owned(), error.to_string()),
                        None,
                    ));
                }
                let mut values = bindings;
                values.insert("answer".to_owned(), answer.clone());
                values.insert(action.output.to_string(), answer.clone());
                Ok(Artifact {
                    name: action.output.to_string(),
                    value: answer,
                    exit_code: None,
                    output: String::new(),
                    values,
                })
            }
            Err(refusal) => Err(ActionFailure::refused(index, action, refusal, None)),
        }
    }
}

/// One action being performed: the node, its 1-based position and the action.
#[derive(Clone, Copy)]
struct ActionCall<'a> {
    node: &'a NodeId,
    index: usize,
    action: &'a Action,
}

/// The agent fields of one action, as the executor reads them.
struct AgentFields<'a> {
    role: &'a str,
    brief: &'a str,
    evidence: AgentEvidence,
    skills: &'a [crate::replen_plan::SkillRef],
    yields_verdict: bool,
}

/// A failure after its record has been taken.
struct FailedAction {
    outcome: Outcome,
    refusal: Refusal,
}

/// Parse `CODE: message` from a command's first stderr line.
fn parse_refusal(stderr: &str) -> Option<Refusal> {
    let line = stderr.lines().next()?;
    let (code, message) = line.split_once(": ")?;
    if code.is_empty()
        || !code
            .chars()
            .all(|character| character.is_ascii_uppercase() || character == '_')
    {
        return None;
    }
    Some(Refusal::new(code, message))
}

/// One action that failed.
struct ActionFailure {
    record: ActionRecord,
    outcome: Outcome,
    refusal: Refusal,
    artifact: Option<Artifact>,
}

impl ActionFailure {
    fn refused(
        index: usize,
        action: &Action,
        refusal: Refusal,
        artifact: Option<Artifact>,
    ) -> Box<Self> {
        Box::new(Self {
            record: ActionRecord {
                action: index,
                kind: action_kind_name(&action.kind),
                output: action.output.to_string(),
                value: String::new(),
                exit_code: artifact.as_ref().and_then(|artifact| artifact.exit_code),
                output_text: artifact
                    .as_ref()
                    .map_or_default(|artifact| artifact.output.clone()),
                classification: None,
            },
            outcome: Outcome::Refused,
            refusal,
            artifact,
        })
    }

    fn with_artifact(
        index: usize,
        action: &Action,
        refusal: Refusal,
        artifact: Artifact,
        outcome: Outcome,
    ) -> Box<Self> {
        Box::new(Self {
            record: record(index, action, &artifact),
            outcome,
            refusal,
            artifact: Some(artifact),
        })
    }
}

/// The record of one successful action.
fn record(index: usize, action: &Action, artifact: &Artifact) -> ActionRecord {
    ActionRecord {
        action: index,
        kind: action_kind_name(&action.kind),
        output: action.output.to_string(),
        value: artifact.value.clone(),
        exit_code: artifact.exit_code,
        output_text: artifact.output.clone(),
        classification: classification_of(&action.kind, &artifact.value),
    }
}

/// The kind's word.
const fn action_kind_name(kind: &ActionKind) -> &'static str {
    match kind {
        ActionKind::Command { .. } => "command",
        ActionKind::Agent { .. } => "agent",
        ActionKind::Gate { .. } => "gate",
        ActionKind::Human { .. } => "human",
    }
}

/// The classification word for a gate artifact.
fn classification_of(kind: &ActionKind, value: &str) -> Option<&'static str> {
    match kind {
        ActionKind::Gate { .. } => match GateResult::parse(value) {
            Ok(GateResult::Green) => Some("PASS"),
            Ok(GateResult::Red) => Some("FAIL"),
            Err(_) => None,
        },
        _ => None,
    }
}

/// The word `evidence.py` uses.
const fn classification_word(class: EvidenceClass) -> &'static str {
    match class {
        EvidenceClass::Pass => "PASS",
        EvidenceClass::Vacuous => "VACUOUS",
        EvidenceClass::Fail => "FAIL",
    }
}

/// Whether an edge's name matches the outcome.
///
/// The name is the rule and a `when` only narrows it. A command that refused is
/// `Failed`, so its earlier verdict binding cannot select a verdict edge: the
/// review refusal stops the node instead of merging the commit it just refused.
/// `on_refusal` is the pending refusal event, or an action that actually
/// refused; `always` is the only name that takes any outcome.
fn name_matches(
    name: EdgeName,
    outcome: Outcome,
    verdict: Option<&str>,
    pending: Option<EdgeName>,
) -> bool {
    match name {
        EdgeName::OnSuccess | EdgeName::Loop => outcome == Outcome::Succeeded,
        EdgeName::OnError => outcome == Outcome::Failed,
        EdgeName::OnRefusal => outcome == Outcome::Refused || pending == Some(EdgeName::OnRefusal),
        EdgeName::VerdictPass => outcome == Outcome::Succeeded && verdict == Some("pass"),
        EdgeName::VerdictFail => outcome == Outcome::Succeeded && verdict == Some("fail"),
        EdgeName::Retry => matches!(outcome, Outcome::Failed | Outcome::TimedOut),
        EdgeName::OnTimeout => outcome == Outcome::TimedOut,
        EdgeName::Always => true,
    }
}

/// Evaluate a condition over the node's artifacts and the board's fields.
fn holds(condition: &Condition, artifacts: &[Artifact], facts: &BTreeMap<String, String>) -> bool {
    match condition {
        Condition::OutputEquals { output, value } => artifacts
            .iter()
            .find(|artifact| artifact.name == output.as_str())
            .is_some_and(|artifact| &artifact.value == value),
        Condition::FieldEquals { field, value } => facts
            .get(field.as_str())
            .is_some_and(|found| found == value),
        Condition::FieldPresent { field } => facts.contains_key(field.as_str()),
    }
}

/// Evaluate a predicate.
fn predicate_holds(
    predicate: &Predicate,
    artifacts: &[Artifact],
    facts: &BTreeMap<String, String>,
) -> bool {
    match predicate {
        Predicate::Condition(condition) => holds(condition, artifacts, facts),
        Predicate::All(children) => children
            .iter()
            .all(|child| predicate_holds(child, artifacts, facts)),
        Predicate::Any(children) => children
            .iter()
            .any(|child| predicate_holds(child, artifacts, facts)),
    }
}

/// The verdict an action list produced, if any.
fn verdict_of(artifacts: &[Artifact]) -> Option<String> {
    artifacts
        .iter()
        .find_map(|artifact| artifact.values.get("verdict").cloned())
        .or_else(|| {
            artifacts
                .iter()
                .find(|artifact| artifact.name == "verdict")
                .map(|artifact| artifact.value.clone())
        })
}

/// The first non-empty line of a command's output.
fn first_line(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .map_or_default(|line| line.trim().to_owned())
}

/// The `dispatch.py` subcommands that write `outcome: done` unconditionally.
///
/// The set is closed and small. `close` is the fifth but only when its
/// `--outcome` is `done`, so it sits in [`CONDITIONAL_DONE_VERBS`]. Every other
/// verb is in [`SAFE_UNSEALED_VERBS`]; a verb in none of the three is refused on
/// an unsealed graph. A test in `crates/replen-orchestrator` reads
/// `scripts/coord/dispatch.py`, classifies every `cmd_*` by both spellings of a
/// done write, and asserts each one is classified, so the next verb cannot be
/// missed quietly.
pub const DONE_WRITING_VERBS: [&str; 4] = ["attest", "bootstrap", "merge", "reconcile"];

/// The `dispatch.py` subcommands whose `--outcome` decides whether they write
/// `done`.
pub const CONDITIONAL_DONE_VERBS: [&str; 1] = ["close"];

/// The `dispatch.py` subcommands that cannot write `outcome: done`.
///
/// This is an allowlist, not a denylist: a new verb is absent from it and is
/// therefore refused on an unsealed graph until someone classifies it. A verb
/// is added here only after the source classifier finds its body clean; a body
/// that defers its outcome is `Suspect` and must not be trusted as safe, so the
/// source test panics rather than letting it onto the list.
///
/// `clean` removes a lane whose item is already closed and whose tip is in
/// `ai/dev`, and `finish` refuses while a gate, a merge or a lane is live; each
/// writes no item field that decides an outcome. `finish` does commit the rows
/// the board is already carrying, but it neither closes an item nor invents a
/// transition, so it cannot carry one to `done`. `index` reads the item files
/// and writes the schedule table derived from them: it regenerates `INDEX.md`'s
/// row blocks and touches no item file, so it cannot write an outcome either.
pub const SAFE_UNSEALED_VERBS: [&str; 15] = [
    "abandon", "clean", "doctor", "finish", "index", "kinds", "next", "plan", "report", "review",
    "reopen", "start", "status", "validate", "waves",
];

/// How a `dispatch.py` command relates to `outcome: done`.
///
/// The executor refuses a done write on an unsealed graph in [`Executor`]; the
/// production host refuses it too, through the same classifier, so a command
/// the executor's guard was bypassed on cannot land `done` at the board.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DoneRoute {
    /// The verb cannot write done.
    Safe,
    /// The command writes done.
    Done,
    /// The verb is in no list; an unsealed graph refuses it.
    Unclassified(String),
}

/// Classify a command by its verb and, for `close`, its outcome flag.
///
/// A program that is not `dispatch.py` is not this guard's question. A
/// `dispatch.py` command whose verb is unknown is `Unclassified`, not `Safe`:
/// fail closed, because a matcher that misses the next writer is the same bug
/// again.
///
/// The executor calls this before it runs a command on an unsealed graph; the
/// production host calls it as the same check at the process boundary, so the
/// two refusals cannot disagree about which verbs write `done`.
#[must_use]
pub fn classify_dispatch(argv: &[String]) -> DoneRoute {
    let Some(program) = argv.first() else {
        return DoneRoute::Safe;
    };
    if !program.ends_with("dispatch.py") {
        return DoneRoute::Safe;
    }
    let verb = argv.get(1).cloned().unwrap_or_default();
    if DONE_WRITING_VERBS.contains(&verb.as_str()) {
        return DoneRoute::Done;
    }
    if CONDITIONAL_DONE_VERBS.contains(&verb.as_str()) {
        let done = argv.iter().any(|word| word == "--outcome=done")
            || argv
                .windows(2)
                .any(|pair| pair[0] == "--outcome" && pair[1] == "done");
        return if done {
            DoneRoute::Done
        } else {
            DoneRoute::Safe
        };
    }
    if SAFE_UNSEALED_VERBS.contains(&verb.as_str()) {
        return DoneRoute::Safe;
    }
    DoneRoute::Unclassified(verb)
}

/// Split a document command into words, without a shell.
///
/// Single quotes are literal, double quotes allow a backslash escape, and a
/// backslash outside quotes escapes the next byte. Nothing is expanded: the
/// executor runs a command, not a shell, and a `$` in a word is that byte.
fn split_words(command: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in command.chars() {
        if escaped {
            word.push(character);
            escaped = false;
            continue;
        }
        match quote {
            Some('\'') => {
                if character == '\'' {
                    quote = None;
                } else {
                    word.push(character);
                }
            }
            Some('"') => {
                if character == '"' {
                    quote = None;
                } else if character == '\\' {
                    escaped = true;
                } else {
                    word.push(character);
                }
            }
            Some(_) => {}
            None => match character {
                '\'' | '"' => {
                    quote = Some(character);
                    started = true;
                }
                '\\' => {
                    escaped = true;
                    started = true;
                }
                value if value.is_whitespace() => {
                    if started {
                        words.push(std::mem::take(&mut word));
                        started = false;
                    }
                }
                value => {
                    word.push(value);
                    started = true;
                }
            },
        }
    }
    if quote.is_some() {
        return Err(format!("`{command}` has an unclosed quote"));
    }
    if escaped {
        word.push('\\');
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

/// Substitute `{name}` placeholders in every word of a command.
fn substitute_argv(
    node: &NodeId,
    action: usize,
    command: &str,
    bindings: &BTreeMap<String, String>,
) -> Result<Vec<String>, Refusal> {
    let words = split_words(command).map_err(|message| {
        let error = ExecutorError::BadCommand {
            node: node.to_string(),
            action,
            message,
        };
        Refusal::new(error.code().to_owned(), error.to_string())
    })?;
    words
        .into_iter()
        .map(|word| {
            substitute_text(&word, bindings).map_err(|name| {
                let error = ExecutorError::UnboundPlaceholder {
                    node: node.to_string(),
                    action,
                    name,
                };
                Refusal::new(error.code().to_owned(), error.to_string())
            })
        })
        .collect()
}

/// Substitute `{name}` placeholders in a text, returning the name that was not
/// bound. A brace that does not enclose a name is a literal brace, so a brief
/// that carries code is not mistaken for a template.
fn substitute_text(text: &str, bindings: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return Ok(out);
        };
        let name = &after[..close];
        if name.is_empty()
            || !name.chars().all(|character| {
                character.is_ascii_alphanumeric() || character == '_' || character == '-'
            })
        {
            out.push('{');
            out.push_str(name);
            out.push('}');
        } else if let Some(value) = bindings.get(name) {
            out.push_str(value);
        } else {
            return Err(name.to_owned());
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{EdgeName, Outcome, name_matches};

    /// Every edge name against every outcome, a verdict and the pending refusal
    /// event.
    ///
    /// `OnSuccess` and `Loop` are one arm in `name_matches` because their bodies
    /// were already identical, so the table is written out here instead of read
    /// back from the code: the two names answer on their own, and a merge that
    /// dropped one of them would still compile.
    #[test]
    fn every_edge_name_answers_the_outcome_it_is_named_for() {
        let outcomes = [
            Outcome::Succeeded,
            Outcome::Completed,
            Outcome::Failed,
            Outcome::Refused,
            Outcome::TimedOut,
        ];
        let plain: [(EdgeName, &[Outcome]); 5] = [
            (EdgeName::OnSuccess, &[Outcome::Succeeded]),
            (EdgeName::Loop, &[Outcome::Succeeded]),
            (EdgeName::OnError, &[Outcome::Failed]),
            (EdgeName::Retry, &[Outcome::Failed, Outcome::TimedOut]),
            (EdgeName::OnTimeout, &[Outcome::TimedOut]),
        ];
        for (name, takes) in plain {
            for outcome in outcomes {
                assert_eq!(
                    name_matches(name, outcome, None, None),
                    takes.contains(&outcome),
                    "{name:?} on {outcome:?}"
                );
            }
        }
        for outcome in outcomes {
            assert!(
                name_matches(EdgeName::Always, outcome, None, None),
                "always takes {outcome:?}"
            );
        }
        // The verdict edges read the word and the outcome together.
        for outcome in outcomes {
            let succeeded = outcome == Outcome::Succeeded;
            assert_eq!(
                name_matches(EdgeName::VerdictPass, outcome, Some("pass"), None),
                succeeded,
                "verdict pass on {outcome:?}"
            );
            assert!(
                !name_matches(EdgeName::VerdictPass, outcome, Some("fail"), None),
                "verdict pass took a fail word on {outcome:?}"
            );
            assert!(
                !name_matches(EdgeName::VerdictFail, outcome, Some("pass"), None),
                "verdict fail took a pass word on {outcome:?}"
            );
            assert_eq!(
                name_matches(EdgeName::VerdictFail, outcome, Some("fail"), None),
                succeeded,
                "verdict fail on {outcome:?}"
            );
        }
        // `on_refusal` is the pending refusal event as well as an actual refusal.
        for outcome in outcomes {
            assert!(
                name_matches(
                    EdgeName::OnRefusal,
                    outcome,
                    None,
                    Some(EdgeName::OnRefusal)
                ),
                "on_refusal ignored the pending refusal event on {outcome:?}"
            );
            assert_eq!(
                name_matches(EdgeName::OnRefusal, outcome, None, None),
                outcome == Outcome::Refused,
                "on_refusal on {outcome:?}"
            );
        }
    }
}
