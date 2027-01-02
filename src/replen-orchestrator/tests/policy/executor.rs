//! The executor: the four node kinds, the typed artifacts, the declared bounds
//! and the documents it runs.
//!
//! The type's tests live in `replen-plan`; this module proves the runner. The
//! shipped board and audit are judged by golden equivalence with
//! `scripts/coord/dispatch.py`, not by a reader: the same board runs through both
//! paths and any divergence in state, refusal or front matter fails.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use replen_base::replen_plan::workflow::{
    Action, ActionKind, Answer, EdgeName, GateResult, NodeId, Workflow, WorkflowVocabulary,
};

use replen_base::replen_orchestrator::workflow::{
    AgentOutcome, AgentReply, AgentRequest, CONDITIONAL_DONE_VERBS, CommandOutcome,
    DONE_WRITING_VERBS, DoneRoute, EdgeRecord, Effects, EvidenceClass, Executor, ExecutorError,
    GateOutcome, Outcome, Refusal, RunIdentity, RunReport, RunTrace, SAFE_UNSEALED_VERBS, Step,
    StepStamp, classify_dispatch,
};

/// A shipped workflow document, read from the `replen-config` crate's
/// `config/` directory, where the embedded copies live.
fn shipped(name: &str) -> String {
    let path = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/replen-orchestrator"
    ))
    .join("..")
    .join("replen-config/config")
    .join(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => panic!(
            "the shipped workflow must read at {}: {error}",
            path.display()
        ),
    }
}

/// The shipped lane board.
pub fn board_document() -> String {
    shipped("board.toml")
}

/// The shipped audit workflow.
pub fn audit_document() -> String {
    shipped("audit.toml")
}

pub fn vocabulary() -> WorkflowVocabulary {
    let mut vocabulary = WorkflowVocabulary::new();
    vocabulary.insert_command("dispatch.py");
    vocabulary.insert_command("brief.py");
    vocabulary.insert_gate("scripts/gates/offline.sh");
    vocabulary.insert_role("implementer");
    vocabulary.insert_role("reviewer");
    vocabulary.insert_role("planner");
    vocabulary.insert_role("orchestrator");
    vocabulary
}

pub fn load(text: &str) -> Workflow {
    match Workflow::load(text, &vocabulary()) {
        Ok(workflow) => workflow,
        Err(error) => panic!("the document must validate: {error}"),
    }
}

fn node(text: &str) -> NodeId {
    match NodeId::parse(text) {
        Ok(node) => node,
        Err(error) => panic!("`{text}` must be a node: {error}"),
    }
}

fn inputs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// One scripted effect: every call is queued, and a missing queue entry is a
/// test failure rather than a silent empty answer.
struct Memory {
    commands: VecDeque<CommandOutcome>,
    gates: VecDeque<GateOutcome>,
    agents: VecDeque<AgentOutcome>,
    answers: VecDeque<String>,
    /// Whether `human` refuses, as a person's decline does.
    decline: bool,
    facts: BTreeMap<String, String>,
    calls: Vec<String>,
    agent_calls: usize,
}

impl Memory {
    const fn new() -> Self {
        Self {
            commands: VecDeque::new(),
            gates: VecDeque::new(),
            agents: VecDeque::new(),
            answers: VecDeque::new(),
            decline: false,
            facts: BTreeMap::new(),
            calls: Vec::new(),
            agent_calls: 0,
        }
    }

    /// A host whose human action is declined.
    const fn declines(mut self) -> Self {
        self.decline = true;
        self
    }

    fn command(mut self, exit_code: i32, stdout: &str) -> Self {
        self.commands.push_back(CommandOutcome {
            exit_code,
            stdout: stdout.to_owned(),
            stderr: String::new(),
            timed_out: false,
        });
        self
    }

    fn command_stderr(mut self, exit_code: i32, stdout: &str, stderr: &str) -> Self {
        self.commands.push_back(CommandOutcome {
            exit_code,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            timed_out: false,
        });
        self
    }

    fn agent(mut self, value: &str, verdict: Option<&str>) -> Self {
        self.agents.push_back(AgentOutcome::Produced(AgentReply {
            value: value.to_owned(),
            verdict: verdict.map(ToOwned::to_owned),
            values: BTreeMap::new(),
        }));
        self
    }
}

impl Effects for Memory {
    fn command(&mut self, argv: &[String]) -> Result<CommandOutcome, Refusal> {
        self.calls.push(argv.join(" "));
        self.commands
            .pop_front()
            .ok_or_else(|| Refusal::new("TEST_NO_COMMAND", "no command was scripted"))
    }

    fn gate(&mut self, argv: &[String]) -> Result<GateOutcome, Refusal> {
        self.calls.push(argv.join(" "));
        self.gates.pop_front().ok_or_else(|| {
            Refusal::new("TEST_NO_GATE", format!("no gate was scripted for {argv:?}"))
        })
    }

    fn agent(&mut self, request: &AgentRequest) -> Result<AgentOutcome, Refusal> {
        self.agent_calls += 1;
        self.calls.push(format!("agent:{}", request.role));
        self.agents
            .pop_front()
            .ok_or_else(|| Refusal::new("TEST_NO_AGENT", "no agent was scripted"))
    }

    fn human(&mut self, _prompt: &str, answers: &[Answer]) -> Result<String, Refusal> {
        let _ = answers;
        if self.decline {
            return Err(Refusal::new(
                "workflow-question-declined",
                "the person declined the question; a decline is not an option",
            ));
        }
        self.answers
            .pop_front()
            .ok_or_else(|| Refusal::new("TEST_NO_ANSWER", "no human answer was scripted"))
    }

    fn facts(&mut self) -> BTreeMap<String, String> {
        self.facts.clone()
    }
}

#[test]
fn the_shipped_board_and_audit_validate() {
    let board = load(&board_document());
    assert_eq!(board.name.as_str(), "board");
    assert!(board.sealed, "the shipped board declares its seal");
    let audit = load(&audit_document());
    assert_eq!(audit.name.as_str(), "audit");
    assert!(audit.sealed, "the shipped audit declares its seal");
}

#[test]
fn the_shipped_board_keeps_its_own_seal() {
    let board = load(&board_document());
    assert!(board.seal_against(&board).is_sealed());
    let audit = load(&audit_document());
    assert!(audit.seal_against(&audit).is_sealed());
}

#[test]
fn a_bounded_retry_is_refused_when_the_bound_is_reached() {
    // The plan fixture's bounded retry, without the verdict edge that would
    // shadow it: the review action fails and the retry edge is the only one.
    let document = r#"
version = 1
name = "retry"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "in-progress"
command = "dispatch.py start {id}"
on_enter = [{ command = "dispatch.py start {id}", output = "lane" }]

[[edges]]
from = "run"
to = "run"
name = "retry"
max_retries = 2
"#;
    let workflow = load(document);
    let mut effects = Memory::new().command(1, "").command(1, "").command(1, "");
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "retry",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        inputs(&[("id", "A6.1")]),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-bound-reached", "{error}"),
        Ok(report) => panic!("the retry must stop at its bound, got {report:?}"),
    }
}

#[test]
fn a_commands_only_workflow_completes_twice_identically() {
    let document = r#"
version = 1
name = "commands-only"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "open"
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]

[nodes.done]
label = "done: no work runs"
state = "closed"

[[edges]]
from = "run"
to = "done"
name = "on_success"
"#;
    let workflow = load(document);
    let mut first_effects = Memory::new().command(0, "ok");
    let first = Executor::new(
        &workflow,
        RunIdentity::new(
            "commands-only",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut first_effects,
    )
    .run();
    let first = match first {
        Ok(report) => report,
        Err(error) => panic!("the commands-only run must complete: {error}"),
    };
    let mut second_effects = Memory::new().command(0, "ok");
    let second = Executor::new(
        &workflow,
        RunIdentity::new(
            "commands-only",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut second_effects,
    )
    .run();
    let second = match second {
        Ok(report) => report,
        Err(error) => panic!("the second run must complete: {error}"),
    };
    assert_eq!(first, second, "two runs must record identically");
    assert_eq!(first.steps.len(), 2, "run, then the record");
    assert_eq!(
        first_effects.agent_calls, 0,
        "a command action makes no model call"
    );
    assert_eq!(second_effects.agent_calls, 0);
    assert_eq!(first_effects.calls, vec!["dispatch.py status".to_owned()]);
    assert_eq!(second_effects.calls, vec!["dispatch.py status".to_owned()]);
}

#[test]
fn an_unsealed_graph_records_its_name_and_cannot_close_done() {
    let graph = r#"
version = 1
name = "weak"
sealed = false
entry = "merge"

[nodes.merge]
kind = "script"
state = "in-review"
command = "dispatch.py merge {id}"
on_enter = [{ command = "dispatch.py merge {id}", output = "landing" }]

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "merge"
to = "closed"
name = "on_success"
"#;
    let workflow = load(graph);
    assert!(!workflow.sealed);
    let identity = RunIdentity::new(
        "weak",
        "0123456789abcdef",
        replen_base::replen_orchestrator::workflow::SealStatus::Unsealed,
    );
    assert_eq!(
        identity.workflow_line(),
        "workflow: weak@0123456789abcdef (unsealed)"
    );
    let mut effects = Memory::new();
    let run = Executor::new(&workflow, identity, inputs(&[("id", "A6.1")]), &mut effects).run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-unsealed-done", "{error}"),
        Ok(report) => panic!("an unsealed graph must not land, got {report:?}"),
    }
    assert!(effects.calls.is_empty(), "the merge never ran");
}

#[test]
fn a_weakened_exit_and_a_removed_gate_edge_load_unsealed() {
    let board = load(&board_document());
    let without_gate = board_document().replace(
        "on_transition = [{ command = \"dispatch.py merge {id}\", output = \"landing\" }]",
        "",
    );
    let without_gate = load(&without_gate);
    assert!(!without_gate.seal_against(&board).is_sealed());
    let weakened = board_document().replace(
        "exit = { any = [{ verdict = \"pass\" }, { verdict = \"fail\" }] }",
        "exit = { any = [{ verdict = \"pass\" }] }",
    );
    let weakened = load(&weakened);
    let report = weakened.seal_against(&board);
    assert!(!report.is_sealed(), "{report}");
    assert!(
        report
            .weakened
            .iter()
            .any(|problem| problem.contains("review")),
        "{report}"
    );
}

#[test]
fn the_include_patch_applies_one_node_and_keeps_the_rest() {
    let base = r#"
version = 1
name = "base"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]

[nodes.done]
label = "done"
state = "closed"

[[edges]]
from = "run"
to = "done"
name = "on_success"
"#;
    let patch = r#"
version = 1
name = "base"
sealed = true
include = "base"
entry = "run"

[nodes.run]
kind = "script"
command = "dispatch.py status --json"
on_enter = [{ command = "dispatch.py status --json", output = "status" }]
"#;
    let workflow = Workflow::load_patch(base, patch, &vocabulary());
    let workflow = match workflow {
        Ok(workflow) => workflow,
        Err(error) => panic!("the patch must apply: {error}"),
    };
    assert_eq!(workflow.name.as_str(), "base");
    assert_eq!(workflow.nodes.len(), 2, "the base's record node survives");
    let run = workflow.node(&node("run"));
    match run.and_then(|node| node.actions.first()) {
        Some(Action {
            kind: ActionKind::Command { command },
            ..
        }) => assert_eq!(command, "dispatch.py status --json"),
        other => panic!("the patch must replace the node whole, got {other:?}"),
    }
    assert_eq!(
        workflow
            .edge(&node("run"), EdgeName::OnSuccess)
            .map(|edge| edge.to.clone()),
        Some(node("done")),
        "the base's edge survives"
    );
}

#[test]
fn the_gate_classification_turns_a_vacuous_pass_red() {
    let document = r#"
version = 1
name = "gated"
sealed = true
entry = "gate"

[nodes.gate]
kind = "gate"
state = "in-review"
gate = "scripts/gates/offline.sh"
on_enter = [{ gate = "scripts/gates/offline.sh", output = "gate" }]
exit = { gate = "green" }

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "gate"
to = "closed"
name = "on_success"
"#;
    let workflow = load(document);
    let mut effects = Memory::new();
    effects.gates.push_back(GateOutcome {
        class: EvidenceClass::Vacuous,
        output: "running 0 tests".to_owned(),
        timed_out: false,
    });
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "gated",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-gate-red", "{error}"),
        Ok(report) => panic!("a vacuous pass is not green, got {report:?}"),
    }
}

#[test]
fn a_human_answer_is_a_closed_set() {
    let document = r#"
version = 1
name = "answer"
sealed = true
entry = "ask"

[nodes.ask]
kind = "human"
state = "open"
prompt = "Start?"
on_enter = [
  { human = { prompt = "Start?", answers = ["start", "hold"] }, output = "answer" },
]
exit = { any = [{ answer = "start" }, { answer = "hold" }] }

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "ask"
to = "closed"
name = "on_success"
when = { answer = "start" }
"#;
    let workflow = load(document);
    let mut effects = Memory::new();
    effects.answers.push_back("maybe".to_owned());
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "answer",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-invalid-answer", "{error}"),
        Ok(report) => panic!("`maybe` is not in the closed set, got {report:?}"),
    }
}

#[test]
fn a_declined_human_takes_the_on_refusal_edge() {
    let document = r#"
version = 1
name = "decline"
sealed = true
entry = "ask"

[nodes.ask]
kind = "human"
state = "open"
prompt = "Start?"
on_enter = [
  { human = { prompt = "Start?", answers = ["start"] }, output = "answer" },
]

[nodes.abandoned]
label = "abandoned: the person declined"
state = "closed"

[[edges]]
from = "ask"
to = "abandoned"
name = "on_refusal"
"#;
    let workflow = load(document);
    let mut effects = Memory::new().declines();
    let report = Executor::new(
        &workflow,
        RunIdentity::new(
            "decline",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run()
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(report.steps[0].outcome, Outcome::Refused);
    assert_eq!(
        report.steps[0].edge.as_ref().map(|edge| edge.name.as_str()),
        Some("on_refusal"),
        "a decline is a refusal, and the declared edge explains it"
    );
    assert_eq!(report.steps[0].next.as_deref(), Some("abandoned"));
    assert_eq!(report.steps[1].outcome, Outcome::Completed);
}

/// A human action whose answer is the only source of the command's placeholder.
///
/// The close node names no input and reads no board field called `outcome`, so
/// the only value `{outcome}` can be is the answer the person gave: the wiring
/// the executor binds, not a substitution a test performs beside it.
const BOUND_ANSWER: &str = r#"
version = 1
name = "bound-answer"
sealed = true
entry = "close"

[nodes.close]
kind = "script"
command = "dispatch.py close {id} --outcome {outcome}"
on_enter = [
  { human = { prompt = "Close as cancelled or superseded?", answers = ["cancelled", "superseded"] }, output = "outcome" },
  { command = "dispatch.py close {id} --outcome {outcome}", output = "close", from = 1 },
]
exit = { any = [{ outcome = "cancelled" }, { outcome = "superseded" }] }

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "close"
to = "closed"
name = "on_success"
"#;

#[test]
fn human_answer_is_the_only_source_of_the_command_it_binds() {
    let workflow = load(BOUND_ANSWER);
    let mut effects = Memory::new().command(0, "");
    // The second answer of the set, so a command that carried the first one -
    // or a value from anywhere else - could not pass for the person's answer.
    effects.answers.push_back("superseded".to_owned());
    let report = Executor::new(
        &workflow,
        RunIdentity::new(
            "bound-answer",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        inputs(&[("id", "A6.30c")]),
        &mut effects,
    )
    .run()
    .unwrap_or_else(|error| panic!("the bound answer must reach the command: {error}"));
    assert_eq!(
        effects.calls,
        vec!["dispatch.py close A6.30c --outcome superseded".to_owned()],
        "the executor must bind the answer into the command it runs"
    );
    assert_eq!(report.steps[0].actions[0].kind, "human");
    assert_eq!(report.steps[0].actions[0].value, "superseded");
}

#[test]
fn human_answer_outside_the_set_never_reaches_the_command() {
    let workflow = load(BOUND_ANSWER);
    let mut effects = Memory::new();
    effects.answers.push_back("maybe".to_owned());
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "bound-answer",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        inputs(&[("id", "A6.30c")]),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-invalid-answer", "{error}"),
        Ok(report) => panic!("`maybe` is outside the set, got {report:?}"),
    }
    assert!(
        effects.calls.is_empty(),
        "the command must not run on an answer the set refuses: {:?}",
        effects.calls
    );
}

/// The gate result word a document condition uses.
#[test]
fn a_gate_artifact_is_green_on_a_pass() {
    assert_eq!(GateResult::Green.as_str(), "green");
    assert_eq!(GateResult::Red.as_str(), "red");
}

/// Keep the unused constructors honest: a reply and a refusal are values.
#[test]
fn a_refusal_displays_its_code_and_message() {
    let refusal = Refusal::new("BOARD_WRONG_STATE", "A6.1 is open");
    assert_eq!(refusal.to_string(), "BOARD_WRONG_STATE: A6.1 is open");
}

/// The executor's errors are typed, not prose.
#[test]
fn executor_errors_carry_stable_codes() {
    let error = ExecutorError::BoundReached {
        node: "run".to_owned(),
        edge: EdgeName::Retry,
        max_retries: 2,
    };
    assert_eq!(error.code(), "workflow-bound-reached");
}

#[test]
fn a_refused_review_command_stops_the_node_and_never_merges() {
    let document = r#"
version = 1
name = "refused-review"
sealed = true
entry = "review"

[nodes.review]
kind = "agent"
state = "in-review"
role = "reviewer"
brief = "the frozen commit"
output = "review_report"
evidence = "required"
yields_verdict = true
on_enter = [
  { agent = { role = "reviewer", brief = "the frozen commit", evidence = "required", yields_verdict = true }, output = "review_report" },
  { command = "dispatch.py review {id} --verdict {verdict} --reviewer {reviewer}", output = "verdict", from = 1 },
]
exit = { any = [{ verdict = "pass" }, { verdict = "fail" }] }

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "review"
to = "closed"
name = "verdict pass"
when = { verdict = "pass" }
on_transition = [{ command = "dispatch.py merge {id}", output = "landing" }]
"#;
    let workflow = load(document);
    let mut effects = Memory::new()
        .agent("pass", Some("pass"))
        .command_stderr(
            1,
            "",
            "BOARD_ALREADY_REVIEWED: A6.1 already has verdict pass\nhint: a second verdict needs a new commit\n",
        );
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "refused-review",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        inputs(&[("id", "A6.1"), ("reviewer", "ses_r")]),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "BOARD_ALREADY_REVIEWED", "{error}"),
        Ok(report) => panic!("the refused review must stop the run, got {report:?}"),
    }
    assert!(
        !effects
            .calls
            .iter()
            .any(|call| call.starts_with("dispatch.py merge")),
        "the verdict binding from before the refusal must not select the pass edge: {:?}",
        effects.calls
    );
}

#[test]
fn an_unsealed_graph_refuses_every_route_to_done() {
    let cases = [
        ("close", "--outcome=done"),
        ("close", "--outcome done"),
        ("bootstrap", "--commit {commit}"),
        ("reconcile", ""),
        ("attest", ""),
    ];
    for (verb, flags) in cases {
        let command = format!("dispatch.py {verb} {{id}} {flags}");
        let document = format!(
            r#"
version = 1
name = "weak"
sealed = false
entry = "run"

[nodes.run]
kind = "script"
state = "in-review"
command = "{command}"
on_enter = [{{ command = "{command}", output = "landing" }}]
"#
        );
        let workflow = load(&document);
        let mut effects = Memory::new();
        let run = Executor::new(
            &workflow,
            RunIdentity::new(
                "weak",
                "0123456789abcdef",
                replen_base::replen_orchestrator::workflow::SealStatus::Unsealed,
            ),
            inputs(&[("id", "A6.1"), ("commit", "abc")]),
            &mut effects,
        )
        .run();
        match run {
            Err(error) => assert_eq!(error.code(), "workflow-unsealed-done", "{verb}: {error}"),
            Ok(report) => panic!("`{verb}` lands done and the graph is unsealed: {report:?}"),
        }
        assert!(effects.calls.is_empty(), "`{verb}` never ran");
    }
}

#[test]
fn a_loop_is_taken_on_success_and_stops_at_its_bound() {
    let document = r#"
version = 1
name = "loop"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "in-progress"
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]

[nodes.done]
label = "done"
state = "closed"

[[edges]]
from = "run"
to = "run"
name = "loop"
max_retries = 1

[[edges]]
from = "run"
to = "done"
name = "always"
"#;
    let workflow = load(document);
    let mut effects = Memory::new().command(0, "ok").command(0, "ok");
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "loop",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-bound-reached", "{error}"),
        Ok(report) => panic!("the loop must stop at its bound, got {report:?}"),
    }
    assert_eq!(effects.calls.len(), 2, "one entry and one return");
}

#[test]
fn a_refusal_trigger_is_consumed_once() {
    let document = r#"
version = 1
name = "trigger"
sealed = true
entry = "closed"

[nodes.closed]
label = "closed: a done item can be reopened"
state = "closed"

[nodes.reopen]
kind = "script"
state = "closed"
command = "dispatch.py reopen {id} --findings {findings} --reviewer {reviewer}"
on_enter = [{ command = "dispatch.py reopen {id} --findings {findings} --reviewer {reviewer}", output = "reopened" }]

[[edges]]
from = "closed"
to = "reopen"
name = "on_refusal"
when = { field = "outcome", equals = "done" }

[[edges]]
from = "reopen"
to = "closed"
name = "on_success"
"#;
    let workflow = load(document);
    let mut effects = Memory::new().command(0, "reopened");
    effects
        .facts
        .insert("outcome".to_owned(), "done".to_owned());
    let mut executor = Executor::new(
        &workflow,
        RunIdentity::new(
            "trigger",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        inputs(&[
            ("id", "A6.1"),
            ("findings", "the guard"),
            ("reviewer", "ses_r"),
        ]),
        &mut effects,
    );
    executor.trigger(EdgeName::OnRefusal);
    let report = match executor.run() {
        Ok(report) => report,
        Err(error) => panic!("the trigger run must complete: {error}"),
    };
    assert_eq!(
        report.steps.len(),
        3,
        "closed, reopen, then the terminal record"
    );
    assert_eq!(effects.calls.len(), 1, "the reopen ran once");
}

#[test]
fn a_timed_out_command_takes_the_timeout_edge() {
    let document = r#"
version = 1
name = "timeout"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "in-progress"
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "run"
to = "closed"
name = "on_timeout"
"#;
    let workflow = load(document);
    let mut effects = Memory::new();
    effects.commands.push_back(CommandOutcome {
        exit_code: 0,
        stdout: "late".to_owned(),
        stderr: String::new(),
        timed_out: true,
    });
    let report = Executor::new(
        &workflow,
        RunIdentity::new(
            "timeout",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    let report = match report {
        Ok(report) => report,
        Err(error) => panic!("the timeout edge must be taken: {error}"),
    };
    assert_eq!(report.steps[0].outcome, Outcome::TimedOut);
    assert_eq!(
        report.steps[0].edge.as_ref().map(|edge| edge.name.as_str()),
        Some("on_timeout")
    );
    assert_eq!(report.steps[0].next.as_deref(), Some("closed"));
}

#[test]
fn a_timed_out_command_can_retry() {
    let document = r#"
version = 1
name = "timeout-retry"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "in-progress"
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]

[[edges]]
from = "run"
to = "run"
name = "retry"
max_retries = 1
"#;
    let workflow = load(document);
    let mut effects = Memory::new();
    for _ in 0..2 {
        effects.commands.push_back(CommandOutcome {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        });
    }
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "timeout-retry",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-bound-reached", "{error}"),
        Ok(report) => panic!("the retry must stop at its bound, got {report:?}"),
    }
    assert_eq!(effects.calls.len(), 2, "the timeout was retried once");
}

/// The dispatch script the executor's done guard is written against.
const DISPATCH: &str = include_str!("../fixtures/coord/dispatch.py");

/// What one `cmd_*` body does with `outcome`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourceVerdict {
    /// It writes `done`, in either spelling.
    Done,
    /// It assigns the outcome from a value, so a reader must classify it.
    Suspect,
    /// It writes no done outcome.
    Clean,
}

/// Classify every `cmd_*` in a dispatch source by its body.
///
/// Every assignment counts, not only the first: `item.outcome = None` followed
/// by `item.outcome = "done"` is a done writer, and a later clearing does not
/// hide an earlier one. The rewrite dict is read with optional whitespace, so
/// `{"outcome":"done"}` is the same fact as `{ "outcome": "done" }`. A body that
/// assigns or persists the outcome from a value is `Suspect` and must be
/// classified by a person.
fn classify_source(source: &str) -> BTreeMap<String, SourceVerdict> {
    let mut blocks: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut body = String::new();
    for line in source.lines() {
        if let Some(rest) = line.strip_prefix("def cmd_") {
            if let Some(name) = current.take() {
                blocks.insert(name, std::mem::take(&mut body));
            }
            let name = rest.split('(').next().unwrap_or_default().to_owned();
            current = Some(name);
        }
        if current.is_some() {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some(name) = current {
        blocks.insert(name, body);
    }
    blocks
        .into_iter()
        .map(|(name, body)| {
            let mut done = false;
            let mut suspect = false;
            for line in body.lines() {
                if let Some((_, rhs)) = line.split_once("item.outcome =") {
                    // `item.outcome == "done"` is a comparison, and the split
                    // above matches the first half of it. An `=` still at the
                    // head of the right-hand side is what is left of `==`, so
                    // the line is not an assignment and writes nothing. Reading
                    // it as one called every equality test `Suspect`; the five
                    // comparisons in `dispatch.py`'s helpers went unseen only
                    // because the classifier scans `cmd_*` bodies alone, and
                    // the first one inside a verb (`cmd_doctor`) redded the
                    // board on a body that only reads the field.
                    if rhs.trim_start().starts_with('=') {
                        continue;
                    }
                    let rhs = rhs.trim();
                    if rhs.starts_with("\"done\"") {
                        done = true;
                    } else if rhs != "None" && rhs != "null" {
                        suspect = true;
                    }
                }
            }
            let writes = body.contains("rewrite_front_matter");
            let key = "\"outcome\"";
            let mut rest = body.as_str();
            while let Some(index) = rest.find(key) {
                let after_key = rest[index + key.len()..].trim_start();
                if let Some(after_colon) = after_key.strip_prefix(':') {
                    let value = after_colon.trim_start();
                    if value.starts_with("\"done\"") {
                        done = true;
                    } else if writes && !value.starts_with("REMOVE") && !value.starts_with("None") {
                        suspect = true;
                    }
                }
                rest = &rest[index + key.len()..];
            }
            let verdict = if done {
                SourceVerdict::Done
            } else if suspect {
                SourceVerdict::Suspect
            } else {
                SourceVerdict::Clean
            };
            (name, verdict)
        })
        .collect()
}

/// Run the source rule over one dispatch source.
///
/// Every `cmd_*` must be in exactly one of the three lists, a done body must be
/// in the done or conditional list, a clean body in the safe list, and a
/// `Suspect` body is an error. The lists must be pairwise disjoint and every
/// listed verb must exist.
fn check_source(source: &str) -> Result<(), String> {
    let classified = classify_source(source);
    if classified.len() != 20 {
        return Err(format!(
            "expected 20 `def cmd_` bodies, found {}",
            classified.len()
        ));
    }
    let all: Vec<&str> = DONE_WRITING_VERBS
        .iter()
        .chain(CONDITIONAL_DONE_VERBS.iter())
        .chain(SAFE_UNSEALED_VERBS.iter())
        .copied()
        .collect();
    let unique: BTreeSet<&str> = all.iter().copied().collect();
    if unique.len() != all.len() {
        return Err("the three verb lists are not pairwise disjoint".to_owned());
    }
    for (verb, verdict) in &classified {
        match verdict {
            SourceVerdict::Done => {
                if !(DONE_WRITING_VERBS.contains(&verb.as_str())
                    || CONDITIONAL_DONE_VERBS.contains(&verb.as_str()))
                {
                    return Err(format!(
                        "`{verb}` writes done (both spellings are read) and is in no list"
                    ));
                }
            }
            SourceVerdict::Suspect => {
                return Err(format!(
                    "`{verb}` assigns its outcome from a value; classify it explicitly"
                ));
            }
            SourceVerdict::Clean => {
                if !SAFE_UNSEALED_VERBS.contains(&verb.as_str()) {
                    return Err(format!(
                        "`{verb}` writes no done and is not in the safe list"
                    ));
                }
            }
        }
        let listed = all.iter().filter(|name| *name == verb).count();
        if listed != 1 {
            return Err(format!(
                "`{verb}` is classified {listed} times across the three lists"
            ));
        }
    }
    for verb in &all {
        if !classified.contains_key(*verb) {
            return Err(format!(
                "`{verb}` is classified but `dispatch.py` has no `cmd_{verb}`"
            ));
        }
    }
    Ok(())
}

#[test]
fn the_source_classifier_reads_every_assignment_and_both_dict_spellings() {
    let source = r#"
def cmd_dict(items, args):
    rewrite_front_matter(item, {"outcome": "done"})

def cmd_nospace(items, args):
    rewrite_front_matter(item, {"outcome":"done"})

def cmd_assigned(items, args):
    item.outcome = "done"

def cmd_second(items, args):
    item.outcome = None
    item.outcome = "done"

def cmd_deferred(items, args):
    item.outcome = value

def cmd_deferred_dict(items, args):
    rewrite_front_matter(item, {"outcome": item.outcome})

def cmd_cleared(items, args):
    item.outcome = None

def cmd_status_like(items, args):
    payload = {"outcome": item.outcome}

def cmd_compared(items, args):
    if item.outcome == "done":
        print(item.id)

def cmd_compared_unspaced(items, args):
    return item.outcome=="done"

def cmd_compared_not(items, args):
    return item.outcome != "done"

def cmd_quiet(items, args):
    print(item.id)
"#;
    let classified = classify_source(source);
    assert_eq!(classified.get("dict"), Some(&SourceVerdict::Done));
    assert_eq!(classified.get("nospace"), Some(&SourceVerdict::Done));
    assert_eq!(classified.get("assigned"), Some(&SourceVerdict::Done));
    assert_eq!(classified.get("second"), Some(&SourceVerdict::Done));
    assert_eq!(classified.get("deferred"), Some(&SourceVerdict::Suspect));
    assert_eq!(
        classified.get("deferred_dict"),
        Some(&SourceVerdict::Suspect)
    );
    assert_eq!(classified.get("cleared"), Some(&SourceVerdict::Clean));
    assert_eq!(classified.get("status_like"), Some(&SourceVerdict::Clean));
    // A comparison reads the field and writes nothing, in either spacing and
    // for either operator. The split on `item.outcome =` matches the head of
    // `==`, so a body that only tests the outcome is Clean, not Suspect.
    assert_eq!(classified.get("compared"), Some(&SourceVerdict::Clean));
    assert_eq!(
        classified.get("compared_unspaced"),
        Some(&SourceVerdict::Clean)
    );
    assert_eq!(classified.get("compared_not"), Some(&SourceVerdict::Clean));
    assert_eq!(classified.get("quiet"), Some(&SourceVerdict::Clean));
}

#[test]
fn every_dispatch_verb_is_classified_by_the_source_and_the_guard() {
    if let Err(error) = check_source(DISPATCH) {
        panic!("{error}");
    }
}

#[test]
fn a_read_only_verb_is_safe_and_an_unknown_verb_is_unclassified() {
    // `next` reads the board and starts nothing, so it must classify as `Safe`:
    // an unclassified verb is refused on an unsealed graph, and a read-only verb
    // that is refused is as wrong as a writer that is trusted. The second half
    // pins the fail-closed rule the list must not weaken: a verb in no list
    // stays `Unclassified`, never `Safe`.
    let argv = |verb: &str| vec!["dispatch.py".to_owned(), verb.to_owned()];
    assert_eq!(classify_dispatch(&argv("next")), DoneRoute::Safe);
    assert_eq!(
        classify_dispatch(&argv("settle")),
        DoneRoute::Unclassified("settle".to_owned())
    );
}

#[test]
fn a_safe_verb_that_gains_a_done_assignment_reds_the_source_check() {
    // `cmd_reopen` is on the safe list. This is the reviewer's probe: a done
    // assignment and a deferred rewrite inserted inside it. The anchor is the
    // mid-merge refusal, which is unique to reopen; the old
    // `item.outcome = None` anchor disappeared when reopen began writing its
    // fields through one updates dict, and a probe whose anchor no longer
    // matches is a red test that proves nothing about the guard.
    let probe = DISPATCH.replace(
        "    _refuse_mid_merge(\"reopen\")\n",
        "    _refuse_mid_merge(\"reopen\")\n    item.outcome = \"done\"\n    rewrite_front_matter(item, {\"outcome\": item.outcome})\n",
    );
    assert_ne!(probe, DISPATCH, "the probe must change cmd_reopen");
    match check_source(&probe) {
        Err(error) => {
            assert!(error.contains("reopen"), "{error}");
            assert!(
                error.contains("in no list") || error.contains("classify"),
                "{error}"
            );
        }
        Ok(()) => panic!("a safe verb with a done assignment must red the source check"),
    }
}

#[test]
fn an_unclassified_dispatch_verb_is_refused_when_unsealed() {
    let document = r#"
version = 1
name = "weak"
sealed = false
entry = "run"

[nodes.run]
kind = "script"
state = "in-review"
command = "dispatch.py settle {id}"
on_enter = [{ command = "dispatch.py settle {id}", output = "landing" }]
"#;
    let workflow = load(document);
    let mut effects = Memory::new();
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "weak",
            "0123456789abcdef",
            replen_base::replen_orchestrator::workflow::SealStatus::Unsealed,
        ),
        inputs(&[("id", "A6.1")]),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => {
            assert_eq!(error.code(), "workflow-unsealed-verb", "{error}");
            let rendered = error.to_string();
            assert!(rendered.contains("settle"), "{rendered}");
            assert!(rendered.contains("SAFE_UNSEALED_VERBS"), "{rendered}");
            assert!(rendered.contains("DONE_WRITING_VERBS"), "{rendered}");
            assert!(
                !rendered.contains('\n'),
                "the refusal is one line: {rendered}"
            );
        }
        Ok(report) => panic!("an unclassified verb must be refused, got {report:?}"),
    }
    assert!(effects.calls.is_empty(), "the verb never ran");
}

#[test]
fn a_plain_failure_does_not_take_the_timeout_edge() {
    let document = r#"
version = 1
name = "no-timeout"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "in-progress"
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "run"
to = "closed"
name = "on_timeout"
"#;
    let workflow = load(document);
    let mut effects = Memory::new().command_stderr(1, "", "BOARD_COMMAND_FAILED: it broke\n");
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "no-timeout",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "BOARD_COMMAND_FAILED", "{error}"),
        Ok(report) => panic!("a plain failure is not a timeout, got {report:?}"),
    }
}

#[test]
fn a_timeout_with_both_edges_takes_only_the_timeout() {
    let document = r#"
version = 1
name = "both"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "in-progress"
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]

[nodes.ok]
label = "ok"
state = "closed"

[nodes.late]
label = "late"
state = "closed"

[[edges]]
from = "run"
to = "ok"
name = "on_success"

[[edges]]
from = "run"
to = "late"
name = "on_timeout"
"#;
    let workflow = load(document);
    let mut effects = Memory::new();
    effects.commands.push_back(CommandOutcome {
        exit_code: 0,
        stdout: String::new(),
        stderr: String::new(),
        timed_out: true,
    });
    let report = Executor::new(
        &workflow,
        RunIdentity::new(
            "both",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    let report = match report {
        Ok(report) => report,
        Err(error) => panic!("the timeout edge must be taken: {error}"),
    };
    assert_eq!(report.steps[0].next.as_deref(), Some("late"));
}

#[test]
fn a_timed_out_gate_is_a_typed_refusal() {
    let document = r#"
version = 1
name = "gate-timeout"
sealed = true
entry = "gate"

[nodes.gate]
kind = "gate"
state = "in-review"
gate = "scripts/gates/offline.sh"
on_enter = [{ gate = "scripts/gates/offline.sh", output = "gate" }]
exit = { gate = "green" }
"#;
    let workflow = load(document);
    let mut effects = Memory::new();
    effects.gates.push_back(GateOutcome {
        class: EvidenceClass::Pass,
        output: "late".to_owned(),
        timed_out: true,
    });
    let run = Executor::new(
        &workflow,
        RunIdentity::new(
            "gate-timeout",
            "0000000000000000",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        BTreeMap::new(),
        &mut effects,
    )
    .run();
    match run {
        Err(error) => assert_eq!(error.code(), "workflow-gate-timed-out", "{error}"),
        Ok(report) => panic!("a timed-out gate is not a pass, got {report:?}"),
    }
}

#[test]
fn every_dispatch_verb_that_writes_done_is_refused_when_unsealed() {
    let mut verbs: Vec<&str> = DONE_WRITING_VERBS.to_vec();
    verbs.extend(["close"]);
    for verb in verbs {
        let command = if verb == "close" {
            "dispatch.py close {id} --outcome done".to_owned()
        } else {
            format!("dispatch.py {verb} {{id}}")
        };
        let document = format!(
            r#"
version = 1
name = "weak"
sealed = false
entry = "run"

[nodes.run]
kind = "script"
state = "in-review"
command = "{command}"
on_enter = [{{ command = "{command}", output = "landing" }}]
"#
        );
        let workflow = load(&document);
        let mut effects = Memory::new();
        let run = Executor::new(
            &workflow,
            RunIdentity::new(
                "weak",
                "0123456789abcdef",
                replen_base::replen_orchestrator::workflow::SealStatus::Unsealed,
            ),
            inputs(&[("id", "A6.1")]),
            &mut effects,
        )
        .run();
        match run {
            Err(error) => assert_eq!(error.code(), "workflow-unsealed-done", "{verb}: {error}"),
            Ok(report) => panic!("`{verb}` writes done and the graph is unsealed: {report:?}"),
        }
        assert!(effects.calls.is_empty(), "`{verb}` never ran");
    }
}

#[test]
fn the_run_trace_counts_only_declared_retries_and_keeps_its_stamps() {
    // The trace is the report plus the host's stamps, not a second step type.
    // Two `retry` takes and one `verdict fail` take: only the retry is a retry,
    // because a failing verdict is the review returning work, not a bound.
    let report = RunReport {
        identity: RunIdentity::new(
            "board",
            "0123456789abcdef",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        item_record: "workflow: board@0123456789abcdef".to_owned(),
        steps: vec![
            Step {
                node: "gate".to_owned(),
                outcome: Outcome::Failed,
                actions: Vec::new(),
                edge: Some(EdgeRecord {
                    name: "retry".to_owned(),
                    to: "gate".to_owned(),
                    actions: Vec::new(),
                }),
                next: Some("gate".to_owned()),
                stop: None,
            },
            Step {
                node: "gate".to_owned(),
                outcome: Outcome::Failed,
                actions: Vec::new(),
                edge: Some(EdgeRecord {
                    name: "retry".to_owned(),
                    to: "gate".to_owned(),
                    actions: Vec::new(),
                }),
                next: Some("gate".to_owned()),
                stop: None,
            },
            Step {
                node: "review".to_owned(),
                outcome: Outcome::Succeeded,
                actions: Vec::new(),
                edge: Some(EdgeRecord {
                    name: "verdict fail".to_owned(),
                    to: "implement".to_owned(),
                    actions: Vec::new(),
                }),
                next: Some("implement".to_owned()),
                stop: None,
            },
        ],
    };
    let mut trace = RunTrace::running(report, "implement");
    trace.stamp(
        0,
        StepStamp {
            started_at_ms: Some(100),
            finished_at_ms: Some(140),
            cost: Some(7),
        },
    );
    assert_eq!(trace.stamp_of(0).elapsed_ms(), Some(40));
    assert_eq!(trace.stamp_of(1), StepStamp::default());
    assert_eq!(trace.taken("gate", EdgeName::Retry, "gate"), 2);
    assert_eq!(trace.taken("review", EdgeName::VerdictFail, "implement"), 1);
    assert_eq!(
        trace.retries().get(&("gate".to_owned(), EdgeName::Retry)),
        Some(&2)
    );
    assert_eq!(
        trace
            .retries()
            .get(&("review".to_owned(), EdgeName::VerdictFail)),
        None,
        "a verdict return is not a retry"
    );
    assert_eq!(trace.state(), "running");
}

#[test]
fn the_run_word_is_the_table_the_pairs_had() {
    // `state()` used to match `(&step.stop, step.outcome)` with `Refused` and
    // `TimedOut` written once for `Some` and once for `None`; clippy reports the
    // two pairs as identical arms and asks for `(_, Refused)`. That merge is
    // right only if the bound-reached stop still wins, which is why the table is
    // asserted pair by pair instead of trusted.
    let bound = Refusal::new("workflow-bound-reached", "a declared bound was reached");
    let exit = Refusal::new("workflow-exit", "the node exited without its exit");
    let cases: [(Option<Refusal>, Outcome, Option<&str>, &str); 14] = [
        (Some(bound.clone()), Outcome::Succeeded, None, "failed"),
        (Some(bound.clone()), Outcome::Completed, None, "failed"),
        (Some(bound), Outcome::Refused, None, "failed"),
        (
            Some(exit.clone()),
            Outcome::Refused,
            Some("gate"),
            "refused",
        ),
        (Some(exit.clone()), Outcome::TimedOut, None, "timed_out"),
        (Some(exit.clone()), Outcome::Failed, None, "failed"),
        (
            Some(exit.clone()),
            Outcome::Succeeded,
            Some("gate"),
            "failed",
        ),
        (Some(exit), Outcome::Completed, None, "failed"),
        (None, Outcome::Failed, None, "failed"),
        (None, Outcome::Refused, None, "refused"),
        (None, Outcome::TimedOut, None, "timed_out"),
        (None, Outcome::Succeeded, Some("review"), "stopped"),
        (None, Outcome::Succeeded, None, "ok"),
        (None, Outcome::Completed, Some("review"), "stopped"),
    ];
    for (stop, outcome, next, want) in cases {
        let report = RunReport {
            identity: RunIdentity::new(
                "board",
                "0123456789abcdef",
                replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
            ),
            item_record: "workflow: board@0123456789abcdef".to_owned(),
            steps: vec![Step {
                node: "gate".to_owned(),
                outcome,
                actions: Vec::new(),
                edge: None,
                next: next.map(str::to_owned),
                stop,
            }],
        };
        assert_eq!(
            RunTrace::from_report(report).state(),
            want,
            "{outcome:?} with next {next:?}"
        );
    }
    let empty = RunReport {
        identity: RunIdentity::new(
            "board",
            "0123456789abcdef",
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        item_record: "workflow: board@0123456789abcdef".to_owned(),
        steps: Vec::new(),
    };
    assert_eq!(RunTrace::from_report(empty).state(), "pending");
}
