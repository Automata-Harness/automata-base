//! Run one eval and check what it did.
//!
//! [`run`] is the whole engine: it writes the fixture files, builds the same
//! [`crate::replen_agent::Agent`] the daemon runs, plays the recorded transcript through
//! the real adapter, and returns an [`Outcome`] - the action trace, the run's
//! record, the requests the model was sent, and the workspace afterwards.
//! [`evaluate`] turns expectations into [`crate::replen_evals::report::Check`]s.
//!
//! # One clock, two readers
//!
//! The loop reads [`EvalClock`], and so does the `wait` fixture tool: a tool
//! that moves time is the only way to reach the wall-clock bound without a
//! real second passing, and it moves the same clock the loop is judging the
//! deadline against. Nothing here reads the host's time.
//!
//! # The live seam
//!
//! [`run_with`] takes any [`crate::replen_provider::Provider`], so the same scenario and
//! the same expectations can be played against a live model. That is the
//! separate comparison `evals/README.md` describes; no test in this crate
//! reaches it, and every test here is the mock half.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use crate::replen_agent::testing::NoWait;
use crate::replen_agent::{Agent, Cancel, Clock, Context, Millis, StopReason, TurnError};
use crate::replen_budget::{Attribution, Ledger, PoolConfig};
use crate::replen_core::SessionId;
use crate::replen_provider::{
    Capability, CapabilityTable, CompatibleProvider, CompletionRequest, EventStream, Provider,
    ScriptedTransport, Usage,
};

use crate::replen_evals::expect::check;
use crate::replen_evals::provider::ModelStep;
use crate::replen_evals::report::{Check, EvalResult};
use crate::replen_evals::scenario::{Eval, Expect, Scenario};
use crate::replen_evals::tools::{self, RecordingTools, Step};

/// The model every eval registers.
pub const MODEL: &str = "eval-model";

/// The session every eval attributes its spend to.
pub const SESSION: &str = "sess_0000000000000000000000000a";

/// A clock the loop and a fixture tool share.
///
/// The loop reads it as its [`Clock`]; a `wait` tool advances it. Shared by
/// [`Rc`] because an eval is single-threaded and a second `Mutex` would only
/// add a way to get the borrow wrong.
#[derive(Clone, Debug, Default)]
pub struct EvalClock {
    now: Rc<Cell<u64>>,
}

impl EvalClock {
    /// A clock showing zero.
    #[must_use]
    pub fn zero() -> Self {
        Self::default()
    }

    /// The shared cell the fixture tools advance.
    #[must_use]
    pub fn cell(&self) -> Rc<Cell<u64>> {
        Rc::clone(&self.now)
    }
}

impl Clock for EvalClock {
    fn now(&self) -> Millis {
        Millis::from_millis(self.now.get())
    }
}

/// What one eval's run did.
///
/// Kept whole on failure: a red eval's trace is the evidence a reader needs,
/// and a report that dropped it would say only that something was wrong.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// Why the run stopped, when it returned a record.
    pub stop: Option<StopReason>,
    /// Why the run failed, when it returned an error.
    pub error: Option<String>,
    /// Model calls the loop made.
    pub turns: usize,
    /// Tool calls the loop dispatched, refusals included.
    pub tool_calls: u32,
    /// Times the provider was asked.
    pub model_calls: usize,
    /// Times the retry policy waited.
    pub waits: usize,
    /// Every dispatch, in order.
    pub trace: Vec<Step>,
    /// The final answer text.
    pub text: String,
    /// Every request the model was sent, in order.
    pub requests: Vec<CompletionRequest>,
    /// The run's elapsed time on the fixture clock.
    pub elapsed: Millis,
    /// The token counts the recorded provider reported, cache reads included.
    ///
    /// This is the ledger's own usage value, not a second count: the held-out
    /// comparison reads `cache_read` and `input` from here rather than
    /// recomputing a cache ratio from the transcript.
    pub usage: Usage,
    /// The workspace afterwards, path to contents.
    pub files: BTreeMap<String, String>,
}

impl Outcome {
    /// Whether the run returned a record rather than an error.
    #[must_use]
    pub const fn returned(&self) -> bool {
        self.error.is_none()
    }
}

/// A provider that records every request before delegating.
///
/// Wrapping rather than instrumenting the scripted transport is the point: the
/// same recorder sits in front of a live provider, so the request assertions an
/// eval makes are about the loop's request rather than about a fake's.
struct Recorder<'a> {
    inner: &'a dyn Provider,
    sent: std::cell::RefCell<Vec<CompletionRequest>>,
}

impl Provider for Recorder<'_> {
    fn capabilities(&self, model: &str) -> Result<Capability, crate::replen_provider::Error> {
        self.inner.capabilities(model)
    }

    fn stream(
        &self,
        request: &CompletionRequest,
    ) -> Result<EventStream, crate::replen_provider::Error> {
        self.sent.borrow_mut().push(request.clone());
        self.inner.stream(request)
    }
}

/// Run `eval` against its recorded transcript, with the fixture at `root`.
///
/// `root` is a directory the caller owns; the scenario's files are written
/// into it first, and the workspace is read back afterwards.
#[must_use]
pub fn run(eval: &Eval, root: &Path) -> EvalResult {
    match run_scenario(&eval.scenario, root) {
        Ok(outcome) => evaluate(eval, outcome),
        Err(error) => failed(eval, error),
    }
}

/// Write `scenario`'s files into `root` and play its recorded transcript.
///
/// The same engine [`run`] uses, without an [`Eval`] wrapper: the held-out
/// comparison ([`crate::replen_evals::improve::Holdout`]) has a task statement and a seed
/// list rather than an id in the catalogue, and it needs the run's record
/// rather than a pass/fail over expectations. One engine, so a number the
/// comparison reports is a number this runner produced.
///
/// # Errors
///
/// The reason the fixture files could not be written. A run that fails is not
/// an error here: it is an [`Outcome`] with [`Outcome::error`] set, which is
/// what a reader of the record needs.
pub fn run_scenario(scenario: &Scenario, root: &Path) -> Result<Outcome, String> {
    write_files(scenario, root)?;
    let script = scenario.script.iter().map(ModelStep::script).collect();
    let transport = ScriptedTransport::new(script);
    let table = CapabilityTable::new().with(MODEL, Capability::reference());
    let provider = CompatibleProvider::new(transport, "https://eval.invalid/v1", table);
    Ok(run_with(&provider, scenario, root))
}

/// Run `scenario` over `provider`, with the fixture at `root`.
///
/// The live seam: a caller that passes a real provider gets the same scenario
/// and the same expectations over a live model.
#[must_use]
pub fn run_with(provider: &dyn Provider, scenario: &Scenario, root: &Path) -> Outcome {
    let recorder = Recorder {
        inner: provider,
        sent: std::cell::RefCell::new(Vec::new()),
    };
    let clock = EvalClock::zero();
    let cancel = Cancel::new();
    let Ok(config) = PoolConfig::new(scenario.credits, crate::replen_agent::ONE_TURN) else {
        return Outcome {
            error: Some(String::from("the eval's pool is invalid")),
            ..Outcome::default()
        };
    };
    let ledger = Ledger::new(config);
    let Ok(session) = SessionId::parse(SESSION) else {
        return Outcome {
            error: Some(String::from("the eval's session is invalid")),
            ..Outcome::default()
        };
    };
    let Ok(attribution) = Attribution::new(session, "eval") else {
        return Outcome {
            error: Some(String::from("the eval's attribution is invalid")),
            ..Outcome::default()
        };
    };
    let definitions = tools::definitions(&scenario.tools);
    let recording = RecordingTools::new(root, definitions, clock.cell(), cancel.clone());
    let waiter = NoWait::new();
    let mut agent = Agent::new(&recorder, &ledger, &clock, attribution, MODEL)
        .with_tools(&recording)
        .with_waiter(&waiter)
        .with_limits(scenario.limits)
        .with_cancel(cancel);
    // An empty instruction set is the loop's default context, and passing one
    // anyway would put an empty system section in every suite eval's request.
    // The comparison is the only caller that sets it, so the suite's bytes are
    // the bytes they were before this seam existed.
    if !scenario.instructions.is_empty() {
        agent = agent.with_context(Context::new().with_system(scenario.instructions.clone()));
    }
    let mut conversation = crate::replen_provider::Conversation::new();
    conversation.user(scenario.task.as_str());
    let result = agent.run(&mut conversation);
    drop(agent);
    let outcome = match result {
        Ok(run) => Outcome {
            stop: Some(run.stop()),
            error: None,
            turns: run.turn_count(),
            tool_calls: run.tool_calls(),
            text: run.text().to_owned(),
            elapsed: run.elapsed(),
            usage: run.usage(),
            ..Outcome::default()
        },
        Err(error) => Outcome {
            stop: None,
            error: Some(describe(&error)),
            ..Outcome::default()
        },
    };
    let model_calls = recorder.sent.borrow().len();
    let requests = recorder.sent.into_inner();
    Outcome {
        model_calls,
        waits: waiter.waits(),
        trace: recording.trace(),
        requests,
        files: snapshot(root),
        ..outcome
    }
}

/// Write the scenario's fixture files into `root`.
fn write_files(scenario: &Scenario, root: &Path) -> Result<(), String> {
    for (path, contents) in &scenario.files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {path}: {error}"))?;
        }
        std::fs::write(&target, contents)
            .map_err(|error| format!("cannot write {path}: {error}"))?;
    }
    Ok(())
}

/// Every file under `root`, by relative path, in sorted order.
fn snapshot(root: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    collect(root, root, &mut files);
    files
}

/// Walk `directory`, adding each regular file's text to `files`.
fn collect(root: &Path, directory: &Path, files: &mut BTreeMap<String, String>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, files);
        } else if let Ok(contents) = std::fs::read_to_string(&path)
            && let Ok(relative) = path.strip_prefix(root)
        {
            files.insert(relative.to_string_lossy().into_owned(), contents);
        }
    }
}

/// A one-line description of a run failure, without its source chain.
fn describe(error: &TurnError) -> String {
    error.to_string()
}

/// Turn `outcome` into a result: one check per expectation, and the numbers.
#[must_use]
pub fn evaluate(eval: &Eval, outcome: Outcome) -> EvalResult {
    let checks: Vec<Check> = eval
        .scenario
        .expect
        .iter()
        .map(|expect| check(expect, &outcome))
        .collect();
    let passed = !checks.is_empty()
        && checks.iter().all(|check| check.passed)
        && (outcome.returned() || expects_error(eval));
    EvalResult {
        id: eval.id,
        component: eval.component,
        tier: eval.tier,
        passed,
        checks,
        outcome,
    }
}

/// Whether the scenario expects the run to fail.
fn expects_error(eval: &Eval) -> bool {
    eval.scenario
        .expect
        .iter()
        .any(|expect| matches!(expect, Expect::Errored))
}

/// A result for an eval that could not be set up, keeping the reason.
fn failed(eval: &Eval, error: String) -> EvalResult {
    EvalResult {
        id: eval.id,
        component: eval.component,
        tier: eval.tier,
        passed: false,
        checks: vec![Check {
            label: String::from("the eval could be set up"),
            passed: false,
            detail: error.clone(),
        }],
        outcome: Outcome {
            error: Some(error),
            ..Outcome::default()
        },
    }
}
