//! Workflows: the typed graph, its actions and refusals, and the fixture.
//!
//! The shipped board and audit moved to A6.20b with the executor and its golden
//! test. This item's fixture exercises every construct the executor needs: a
//! record node, a command -> agent `from`, a gate action whose exit reads its
//! output, a human answer that drives three edges and a command, a bounded
//! retry, a conflict-style error edge and the four item states. The project
//! layer is tested in `replen-config`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use replen_base::replen_plan::workflow::{
    Action, ActionIndex, ActionKind, AgentEvidence, Answer, Condition, EdgeName, EdgeVerdict,
    FieldName, GateResult, HumanAction, Node, NodeId, NodeKind, Predicate, WORKFLOW_SCHEMA,
    Workflow, WorkflowError, WorkflowName, WorkflowVocabulary,
};
use replen_base::replen_plan::{ItemState, SkillRef};

use replen_base::replen_testkit::TempDir;

use crate::support::parse;

/// The small proof graph: script -> gate -> review agent.
const THREE_NODES: &str = r#"
version = 1
name = "review"
sealed = true
entry = "brief"

[nodes.brief]
kind = "script"
command = "brief.py {id}"

[nodes.gate]
kind = "gate"
gate = "scripts/gates/offline.sh"
on_enter = [{ gate = "scripts/gates/offline.sh", output = "gate" }]
exit = { gate = "green" }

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

[[edges]]
from = "brief"
to = "gate"
name = "on_success"

[[edges]]
from = "gate"
to = "review"
name = "on_success"

[[edges]]
from = "review"
to = "brief"
name = "verdict fail"
when = { verdict = "fail" }
"#;

/// The fixture: every construct in one graph.
///
/// - `closed` is a record: no kind, no actions, a label.
/// - `triage` is a human approval whose answer drives three edges.
/// - `close` has a human answer followed by a command with `from = 1`.
/// - `review` wires a command -> agent with `from = 1`.
/// - `gate` is a gate action whose exit reads the action's `gate` output.
/// - `review -> brief` is a bounded retry, and `merge -> review` is a
///   conflict-style error edge.
const FIXTURE: &str = r#"
version = 1
name = "fixture"
sealed = true
entry = "triage"

[nodes.triage]
kind = "human"
state = "open"
prompt = "Start, close, or hold the item?"
on_enter = [
  { human = { prompt = "Start, close, or hold the item?", answers = ["start", "close", "hold"] }, output = "answer" },
]
exit = { any = [{ answer = "start" }, { answer = "close" }, { answer = "hold" }] }

[nodes.closed]
label = "closed: no work runs; a reviewer's finding reopens it"
state = "closed"

[nodes.start]
kind = "script"
state = "in-progress"
command = "dispatch.py start {id}"
on_enter = [{ command = "dispatch.py start {id}", output = "lane" }]

[nodes.brief]
kind = "script"
state = "in-progress"
command = "brief.py {id}"
on_enter = [{ command = "brief.py {id}", output = "brief" }]

[nodes.review]
kind = "agent"
state = "in-review"
role = "reviewer"
brief = "the brief"
output = "review_report"
evidence = "required"
yields_verdict = true
on_enter = [
  { command = "brief.py {id}", output = "brief" },
  { agent = { role = "reviewer", brief = "the brief", evidence = "required", yields_verdict = true, skills = ["state-machine"] }, output = "review_report", from = 1 },
  { command = "dispatch.py review {id} --verdict {verdict} --reviewer {reviewer}", output = "verdict", from = 2 },
]
exit = { any = [{ verdict = "pass" }, { verdict = "fail" }] }

[nodes.gate]
kind = "gate"
state = "in-review"
gate = "scripts/gates/offline.sh"
on_enter = [{ gate = "scripts/gates/offline.sh", output = "gate" }]
exit = { gate = "green" }

[nodes.merge]
kind = "script"
state = "in-review"
command = "dispatch.py merge {id}"
on_enter = [{ command = "dispatch.py merge {id}", output = "landing" }]

[nodes.close]
kind = "script"
command = "dispatch.py close {id} --outcome {outcome}"
on_enter = [
  { human = { prompt = "Close as what?", answers = ["cancelled", "superseded"] }, output = "outcome" },
  { command = "dispatch.py close {id} --outcome {outcome}", output = "close", from = 1 },
]
exit = { any = [{ outcome = "cancelled" }, { outcome = "superseded" }] }

[[edges]]
from = "triage"
to = "start"
name = "on_success"
when = { answer = "start" }

[[edges]]
from = "triage"
to = "close"
name = "on_refusal"
when = { answer = "close" }

[[edges]]
from = "triage"
to = "closed"
name = "on_timeout"
when = { answer = "hold" }

[[edges]]
from = "start"
to = "brief"
name = "on_success"

[[edges]]
from = "brief"
to = "review"
name = "on_success"

[[edges]]
from = "review"
to = "gate"
name = "verdict pass"
when = { verdict = "pass" }

[[edges]]
from = "review"
to = "brief"
name = "verdict fail"
when = { verdict = "fail" }

[[edges]]
from = "review"
to = "brief"
name = "retry"
max_retries = 2

[[edges]]
from = "gate"
to = "merge"
name = "on_success"

[[edges]]
from = "merge"
to = "review"
name = "on_error"
when = { field = "merge_attempt", present = true }

[[edges]]
from = "merge"
to = "closed"
name = "on_success"

[[edges]]
from = "close"
to = "closed"
name = "on_success"
"#;

/// The values the fixtures resolve against.
fn vocabulary() -> WorkflowVocabulary {
    let mut vocabulary = WorkflowVocabulary::new();
    vocabulary.insert_command("brief.py");
    vocabulary.insert_command("dispatch.py");
    vocabulary.insert_gate("scripts/gates/offline.sh");
    vocabulary.insert_skill(skill("state-machine"));
    for role in ["implementer", "orchestrator", "plan", "reviewer"] {
        vocabulary.insert_role(role);
    }
    vocabulary
}

/// A skill name that parses.
fn skill(text: &str) -> SkillRef {
    parse(SkillRef::parse(text), text)
}

/// A node id that parses.
fn node(text: &str) -> NodeId {
    parse(NodeId::parse(text), text)
}

/// An artifact name that parses.
fn artifact(text: &str) -> replen_base::replen_plan::ArtifactName {
    parse(replen_base::replen_plan::ArtifactName::parse(text), text)
}

/// A field name that parses.
fn field(text: &str) -> FieldName {
    parse(FieldName::parse(text), text)
}

/// Parse a document, failing the test with the refusal.
fn workflow(text: &str) -> Workflow {
    match Workflow::from_toml_str(text) {
        Ok(workflow) => workflow,
        Err(error) => panic!("the document should parse: {error}"),
    }
}

/// Load a document and fail the test with the first violation.
fn loaded(text: &str) -> Workflow {
    match Workflow::load(text, &vocabulary()) {
        Ok(workflow) => workflow,
        Err(error) => panic!("the document should validate: {error}"),
    }
}

/// Append one edge table to a document.
fn with_edge(
    text: &str,
    from: &str,
    to: &str,
    name: &str,
    bound: Option<u32>,
    when: Option<&str>,
) -> String {
    let mut document = text.to_owned();
    document.push_str("\n[[edges]]\n");
    let _ = writeln!(document, "from = \"{from}\"");
    let _ = writeln!(document, "to = \"{to}\"");
    let _ = writeln!(document, "name = \"{name}\"");
    if let Some(bound) = bound {
        let _ = writeln!(document, "max_retries = {bound}");
    }
    if let Some(when) = when {
        let _ = writeln!(document, "when = {when}");
    }
    document
}

#[test]
fn workflow_fixture_parses_and_validates() -> Result<(), Box<dyn std::error::Error>> {
    let workflow = loaded(FIXTURE);
    assert_eq!(workflow.name.as_str(), "fixture");
    assert_eq!(workflow.version, WORKFLOW_SCHEMA);
    assert!(workflow.sealed);
    assert_eq!(workflow.entry, node("triage"));

    // The four item states, and no fifth.
    let states: std::collections::BTreeSet<&str> = workflow
        .nodes
        .values()
        .filter_map(|node| node.state)
        .map(ItemState::as_str)
        .collect();
    assert_eq!(
        states,
        std::collections::BTreeSet::from(["closed", "in-progress", "in-review", "open"])
    );

    // The script -> gate -> agent proof graph still parses and validates.
    let three = loaded(THREE_NODES);
    assert_eq!(three.nodes.len(), 3);
    match three.node(&node("gate")).map(|node| &node.kind) {
        Some(Some(NodeKind::Gate(gate))) => assert_eq!(gate.gate, "scripts/gates/offline.sh"),
        other => panic!("the middle node is a gate, got {other:?}"),
    }
    Ok(())
}

#[test]
fn workflow_record_node_is_not_a_human_gate() -> Result<(), Box<dyn std::error::Error>> {
    let workflow = loaded(FIXTURE);
    let record = workflow
        .node(&node("closed"))
        .ok_or("closed must be a node")?;
    assert!(record.is_record());
    assert!(record.kind.is_none());
    assert_eq!(record.kind_name(), "record");
    assert_eq!(record.actions, Vec::new());
    assert!(
        record
            .label
            .as_deref()
            .is_some_and(|label| !label.is_empty())
    );

    let human = workflow
        .node(&node("triage"))
        .ok_or("triage must be a node")?;
    assert!(!human.is_record());
    assert!(matches!(human.kind, Some(NodeKind::Human(_))));
    assert_eq!(human.kind_name(), "human");

    // A record without a label, and a record with work, are both refused.
    let unlabeled = FIXTURE.replace(
        "label = \"closed: no work runs; a reviewer's finding reopens it\"\nstate = \"closed\"",
        "state = \"closed\"",
    );
    match Workflow::from_toml_str(&unlabeled) {
        Err(error) => assert_eq!(error.code(), "workflow-record-label"),
        Ok(_) => panic!("a record without a label must be refused"),
    }
    let working = FIXTURE.replace(
        "[nodes.closed]\nlabel = \"closed: no work runs; a reviewer's finding reopens it\"\nstate = \"closed\"",
        "[nodes.closed]\nlabel = \"closed\"\nstate = \"closed\"\non_enter = [{ command = \"brief.py {id}\", output = \"brief\" }]",
    );
    match Workflow::from_toml_str(&working) {
        Err(error) => assert_eq!(error.code(), "workflow-field-not-allowed"),
        Ok(_) => panic!("a record cannot carry actions"),
    }

    // The validation path for a programmatic record with actions.
    let mut nodes = BTreeMap::new();
    nodes.insert(
        node("triage"),
        Node {
            id: node("triage"),
            label: Some("start".to_owned()),
            state: Some(ItemState::Open),
            kind: None,
            actions: vec![Action {
                kind: ActionKind::Command {
                    command: "brief.py {id}".to_owned(),
                },
                output: artifact("brief"),
                from: None,
            }],
            exit: None,
        },
    );
    let broken = Workflow {
        version: WORKFLOW_SCHEMA,
        name: parse(WorkflowName::parse("broken"), "broken"),
        sealed: true,
        entry: node("triage"),
        nodes,
        edges: Vec::new(),
    };
    let report = broken.validate(&vocabulary());
    assert!(
        report
            .problems()
            .iter()
            .any(|problem| problem.code() == "workflow-record-actions"),
        "{:?}",
        report.problems()
    );
    Ok(())
}

#[test]
fn workflow_human_answer_drives_edges_and_a_command_reads_it()
-> Result<(), Box<dyn std::error::Error>> {
    let workflow = loaded(FIXTURE);
    let triage = workflow
        .node(&node("triage"))
        .ok_or("triage must be a node")?;
    match triage.actions.first().map(|action| &action.kind) {
        Some(ActionKind::Human { answers, .. }) => {
            let values: Vec<&str> = answers.iter().map(Answer::as_str).collect();
            assert_eq!(values, vec!["start", "close", "hold"]);
        }
        other => panic!("triage must carry a human action, got {other:?}"),
    }
    assert_eq!(triage.actions[0].output.as_str(), "answer");

    // The answer drives three edges, each with its own condition.
    for (name, value, target) in [
        (EdgeName::OnSuccess, "start", "start"),
        (EdgeName::OnRefusal, "close", "close"),
        (EdgeName::OnTimeout, "hold", "closed"),
    ] {
        let edge = workflow
            .edge(&node("triage"), name)
            .ok_or_else(|| format!("triage must carry a `{name}` edge"))?;
        assert_eq!(edge.to, node(target));
        assert_eq!(
            edge.when,
            Some(Condition::OutputEquals {
                output: artifact("answer"),
                value: value.to_owned(),
            })
        );
    }

    // A command reads the answer: it is the next action in the same list.
    let close = workflow
        .node(&node("close"))
        .ok_or("close must be a node")?;
    assert_eq!(close.actions.len(), 2);
    assert_eq!(close.actions[0].output.as_str(), "outcome");
    assert_eq!(close.actions[1].from.map(ActionIndex::get), Some(1));
    match &close.actions[1].kind {
        ActionKind::Command { command } => {
            assert!(command.contains("{outcome}"), "{command}");
        }
        other => panic!("close's second action is a command, got {other:?}"),
    }
    match close.exit.as_ref() {
        Some(Predicate::Any(children)) => {
            assert_eq!(
                children[0],
                Predicate::Condition(Condition::OutputEquals {
                    output: artifact("outcome"),
                    value: "cancelled".to_owned(),
                })
            );
        }
        other => panic!("close exits on its answer, got {other:?}"),
    }
    Ok(())
}

#[test]
fn workflow_an_accepted_answer_substitutes_through_from_into_a_command()
-> Result<(), Box<dyn std::error::Error>> {
    let workflow = loaded(FIXTURE);
    let close = workflow
        .node(&node("close"))
        .ok_or("close must be a node")?;

    // The accepted answer is one of the closed set's values.
    let accepted = match &close.actions[0].kind {
        ActionKind::Human { answers, .. } => answers
            .iter()
            .find(|answer| answer.as_str() == "cancelled")
            .ok_or("`cancelled` must be in the closed set")?
            .clone(),
        other => panic!("close's first action is a human answer, got {other:?}"),
    };

    // The command reads it through `from`, and the placeholder it carries is
    // the earlier action's artifact name. That wiring is what the executor
    // substitutes; the type fixes both ends of it.
    let from = close.actions[1]
        .from
        .map(ActionIndex::get)
        .ok_or("the command must read the answer")?;
    let index = usize::try_from(from.checked_sub(1).ok_or("`from` is 1-based")?)?;
    let source = close
        .actions
        .get(index)
        .ok_or("`from` must name an earlier action")?;
    assert_eq!(source.output.as_str(), "outcome");
    assert!(matches!(&source.kind, ActionKind::Human { .. }));

    let ActionKind::Command { command } = &close.actions[1].kind else {
        panic!("close's second action is a command");
    };
    let placeholder = format!("{{{}}}", source.output);
    assert!(
        command.contains(&placeholder),
        "`{command}` must carry the `{placeholder}` the answer fills"
    );
    assert_eq!(
        command.replace(&placeholder, accepted.as_str()),
        "dispatch.py close {id} --outcome cancelled"
    );
    Ok(())
}

#[test]
fn workflow_gate_exit_reads_a_named_action_output() -> Result<(), Box<dyn std::error::Error>> {
    let workflow = loaded(FIXTURE);
    let gate = workflow.node(&node("gate")).ok_or("gate must be a node")?;
    assert_eq!(
        gate.exit,
        Some(Predicate::Condition(Condition::OutputEquals {
            output: artifact("gate"),
            value: "green".to_owned(),
        }))
    );
    assert_eq!(gate.actions[0].output.as_str(), "gate");
    assert!(can_run_gate_for(gate));
    assert!(replen_base::replen_plan::can_yield_verdict(gate));

    // A node whose kind says gate but whose actions produce no `gate` is
    // refused at load: the kind is the card.
    let sourceless = r#"
version = 1
name = "sourceless"
sealed = true
entry = "check"

[nodes.check]
kind = "gate"
gate = "scripts/gates/offline.sh"
exit = { gate = "green" }
"#;
    let report = workflow_parse_and_validate(sourceless);
    assert!(
        report.problems().iter().any(|problem| {
            problem.code() == "workflow-output-source" && problem.to_string().contains("gate")
        }),
        "{:?}",
        report.problems()
    );

    // The accepted shape: the action produces the named output.
    let accepted = r#"
version = 1
name = "sourced"
sealed = true
entry = "check"

[nodes.check]
kind = "gate"
gate = "scripts/gates/offline.sh"
on_enter = [{ gate = "scripts/gates/offline.sh", output = "gate" }]
exit = { gate = "green" }
"#;
    let report = workflow_parse_and_validate(accepted);
    assert!(report.is_clean(), "{:?}", report.problems());
    Ok(())
}

/// Validate a document and return the report (or a parse panic).
fn workflow_parse_and_validate(text: &str) -> replen_base::replen_plan::Report {
    workflow(text).validate(&vocabulary())
}

/// `can_run_gate`, named locally so the test reads as the rule.
fn can_run_gate_for(node: &Node) -> bool {
    replen_base::replen_plan::can_run_gate(node)
}

#[test]
fn workflow_output_condition_must_name_a_produced_output() {
    // A verdict edge reading `verdict` from a script that produces no such
    // output is refused; the source is the script's action list, not its kind.
    let document = with_edge(
        THREE_NODES,
        "brief",
        "review",
        "verdict pass",
        None,
        Some("{ verdict = \"pass\" }"),
    );
    let report = workflow(&document).validate(&vocabulary());
    assert!(
        report
            .problems()
            .iter()
            .any(|problem| problem.code() == "workflow-output-source"),
        "{:?}",
        report.problems()
    );
    assert!(
        report
            .problems()
            .iter()
            .any(|problem| problem.code() == "workflow-verdict-source"),
        "{:?}",
        report.problems()
    );
}

#[test]
fn workflow_from_is_a_same_list_index() -> Result<(), Box<dyn std::error::Error>> {
    let workflow = loaded(FIXTURE);
    let review = workflow
        .node(&node("review"))
        .ok_or("review must be a node")?;
    assert_eq!(review.actions[0].output.as_str(), "brief");
    assert_eq!(review.actions[0].from, None);
    assert_eq!(review.actions[1].from.map(ActionIndex::get), Some(1));
    assert_eq!(review.actions[2].from.map(ActionIndex::get), Some(2));
    assert!(matches!(
        &review.actions[1].kind,
        ActionKind::Agent {
            yields_verdict: true,
            ..
        }
    ));

    // A forward reference and an out-of-range reference are both refused.
    for from in [2, 9] {
        let document = with_edge(&THREE_NODES.replace(
            "on_enter = [{ gate = \"scripts/gates/offline.sh\", output = \"gate\" }]",
            &format!("on_enter = [{{ gate = \"scripts/gates/offline.sh\", output = \"gate\", from = {from} }}]"),
        ), "gate", "merge", "on_success", None, None);
        match Workflow::from_toml_str(&document) {
            Err(error) => assert_eq!(error.code(), "workflow-action-index"),
            Ok(_) => panic!("from = {from} on the first action must be refused"),
        }
    }

    // Cross-node flow is written as one node's list: the command then the
    // agent, not a `from` that reaches across a node.
    match Workflow::from_toml_str(FIXTURE) {
        Ok(_) => {}
        Err(error) => panic!("the fixture must parse: {error}"),
    }
    Ok(())
}

#[test]
fn workflow_retry_is_bounded_and_the_conflict_edge_reads_merge_attempt()
-> Result<(), Box<dyn std::error::Error>> {
    let workflow = loaded(FIXTURE);
    let retry = workflow
        .edge(&node("review"), EdgeName::Retry)
        .ok_or("review must carry a retry edge")?;
    assert_eq!(retry.max_retries, Some(2));
    assert_eq!(retry.to, node("brief"));

    let conflict = workflow
        .edge(&node("merge"), EdgeName::OnError)
        .ok_or("merge must carry an on_error edge")?;
    assert_eq!(conflict.to, node("review"));
    assert_eq!(
        conflict.when,
        Some(Condition::FieldPresent {
            field: field("merge_attempt")
        })
    );
    Ok(())
}

#[test]
fn workflow_documents_round_trip_byte_stably() -> Result<(), Box<dyn std::error::Error>> {
    for text in [THREE_NODES, FIXTURE] {
        let workflow = Workflow::from_toml_str(text)?;
        let first = workflow.to_toml_string()?;
        let reparsed = Workflow::from_toml_str(&first)?;
        let second = reparsed.to_toml_string()?;
        assert_eq!(workflow, reparsed, "the round trip must keep the graph");
        assert_eq!(first, second, "rendering twice must produce the same bytes");
    }
    Ok(())
}

#[test]
fn workflow_validation_is_deterministic_and_idempotent() {
    // A sweep over the shapes the proof graph can take: every subset of the
    // optional transitions. Each is parsed twice and validated three times, and
    // the reports must be equal every time.
    let optional = [
        ("review", "brief", "on_success", None, None),
        ("review", "gate", "retry", Some(2), None),
        ("brief", "review", "on_timeout", None, None),
    ];
    for mask in 0u8..8 {
        let mut document = THREE_NODES.to_owned();
        for (index, (from, to, name, bound, when)) in optional.iter().enumerate() {
            if mask & (1 << index) != 0 {
                document = with_edge(&document, from, to, name, *bound, *when);
            }
        }
        let first = workflow(&document);
        let second = workflow(&document);
        assert_eq!(first, second, "the same document parses to the same graph");
        let vocabulary = vocabulary();
        let report = first.validate(&vocabulary);
        for _ in 0..3 {
            assert_eq!(
                first.validate(&vocabulary).problems(),
                report.problems(),
                "validation must be idempotent"
            );
        }
        assert_eq!(
            second.validate(&vocabulary).problems(),
            report.problems(),
            "two parses of one document must validate the same way"
        );
        let rendered = match first.to_toml_string() {
            Ok(text) => text,
            Err(error) => panic!("rendering must succeed: {error}"),
        };
        let rerendered = match workflow(&rendered).to_toml_string() {
            Ok(text) => text,
            Err(error) => panic!("rendering the round trip must succeed: {error}"),
        };
        assert_eq!(
            rerendered, rendered,
            "rendering must be stable after a round trip"
        );
    }
}

// ------------------------------------------------------------- the refusals

#[test]
fn workflow_undeclared_cycle_is_refused_with_its_path() {
    // A cycle made only of unconditional edges is the graph nobody described.
    let document = with_edge(THREE_NODES, "review", "brief", "on_success", None, None);
    let report = workflow(&document).validate(&vocabulary());
    let cycle = report
        .problems()
        .iter()
        .find(|problem| matches!(problem, WorkflowError::Cycle { .. }));
    match cycle {
        Some(WorkflowError::Cycle { path }) => {
            let names: Vec<&str> = path.iter().map(NodeId::as_str).collect();
            assert_eq!(names, vec!["brief", "gate", "review", "brief"]);
        }
        other => panic!("expected a cycle, got {other:?}"),
    }
}

#[test]
fn workflow_an_unconditional_always_cycle_is_refused() {
    let document = with_edge(THREE_NODES, "brief", "review", "always", None, None);
    let document = with_edge(&document, "review", "brief", "always", None, None);
    let report = workflow(&document).validate(&vocabulary());
    assert!(
        report
            .problems()
            .iter()
            .any(|problem| problem.code() == "workflow-cycle"),
        "{:?}",
        report.problems()
    );
}

#[test]
fn workflow_a_cycle_through_a_verdict_is_a_return_not_a_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    // THREE_NODES already has review --verdict fail--> brief; the cycle through
    // the verdict is the return the board has.
    let workflow = Workflow::load(THREE_NODES, &vocabulary())?;
    assert!(workflow.validate(&vocabulary()).is_clean());
    Ok(())
}

#[test]
fn workflow_unknown_edge_name_is_typed() {
    let document = THREE_NODES.replace("name = \"on_success\"", "name = \"on_successful\"");
    match Workflow::from_toml_str(&document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-unknown-edge-name");
            assert!(error.to_string().contains("on_successful"), "{error}");
        }
        Ok(_) => panic!("an unknown edge name must be refused"),
    }
}

#[test]
fn workflow_a_human_action_with_no_answers_is_refused_at_parse_and_in_validation() {
    // Parse: `answers = []` is not a set anybody can choose from.
    let document = r#"
version = 1
name = "no-answers"
sealed = true
entry = "triage"

[nodes.triage]
kind = "human"
prompt = "Start?"
on_enter = [{ human = { prompt = "Start?", answers = [] }, output = "answer" }]
"#;
    match Workflow::from_toml_str(document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-condition");
            assert!(error.to_string().contains("at least one answer"), "{error}");
        }
        Ok(_) => panic!("`answers = []` must be refused at parse"),
    }

    // Validation: a programmatic action can carry the same empty set.
    let mut nodes = BTreeMap::new();
    nodes.insert(
        node("triage"),
        Node {
            id: node("triage"),
            label: None,
            state: Some(ItemState::Open),
            kind: Some(NodeKind::Human(HumanAction {
                prompt: "Start?".to_owned(),
            })),
            actions: vec![Action {
                kind: ActionKind::Human {
                    prompt: "Start?".to_owned(),
                    answers: Vec::new(),
                },
                output: artifact("answer"),
                from: None,
            }],
            exit: None,
        },
    );
    let broken = Workflow {
        version: WORKFLOW_SCHEMA,
        name: parse(WorkflowName::parse("no-answers"), "no-answers"),
        sealed: true,
        entry: node("triage"),
        nodes,
        edges: Vec::new(),
    };
    let report = broken.validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-condition"]);
    assert!(
        report.problems()[0]
            .to_string()
            .contains("node `triage` has a human action with no answers"),
        "{:?}",
        report.problems()
    );
}

#[test]
fn workflow_a_free_text_answer_is_refused() {
    // An answer is a branch key, not an instruction: upper case, spaces,
    // punctuation and the empty label are all outside the lower-case label the
    // type accepts. The empty case is separate from the others because an empty
    // string is trivially `contains`ed by every message, so its expected
    // fragment is the refusal's reason, not the value.
    for (text, fragment) in [
        ("Start", "Start"),
        ("start now", "start now"),
        ("start!", "start!"),
        ("", "is empty"),
    ] {
        match Answer::parse(text) {
            Err(error) => {
                assert_eq!(error.code(), "workflow-condition");
                assert!(error.to_string().contains(fragment), "{error}");
            }
            Ok(answer) => panic!("`{text}` is free text and parses as `{answer}`"),
        }
    }

    // The document path calls the same parse, so a sentence or an empty label
    // is refused before an edge can branch on it. A regression that accepted
    // only the empty answer reds here: parse would return Ok.
    for (answer, fragment) in [
        ("cancelled by the owner", "cancelled by the owner"),
        ("", "is empty"),
    ] {
        let document = FIXTURE.replace(
            "answers = [\"cancelled\", \"superseded\"]",
            &format!("answers = [\"{answer}\"]"),
        );
        match Workflow::from_toml_str(&document) {
            Err(error) => {
                assert_eq!(error.code(), "workflow-condition");
                assert!(error.to_string().contains(fragment), "{error}");
            }
            Ok(_) => panic!("`{answer}` must be refused by the document parser"),
        }
    }
}

#[test]
fn workflow_a_duplicate_answer_is_refused() {
    let document = FIXTURE.replace(
        "answers = [\"start\", \"close\", \"hold\"]",
        "answers = [\"start\", \"close\", \"start\"]",
    );
    match Workflow::from_toml_str(&document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-condition");
            assert!(
                error.to_string().contains("`start` is listed twice"),
                "{error}"
            );
        }
        Ok(_) => panic!("a duplicate answer must be refused"),
    }
}

#[test]
fn workflow_validation_refuses_a_programmatic_duplicate_answer()
-> Result<(), Box<dyn std::error::Error>> {
    // Parse refuses a duplicate; a graph built in memory must not be a second
    // way to carry one, so validation checks the set too.
    let mut nodes = BTreeMap::new();
    nodes.insert(
        node("triage"),
        Node {
            id: node("triage"),
            label: None,
            state: Some(ItemState::Open),
            kind: Some(NodeKind::Human(HumanAction {
                prompt: "Start?".to_owned(),
            })),
            actions: vec![Action {
                kind: ActionKind::Human {
                    prompt: "Start?".to_owned(),
                    answers: vec![Answer::parse("start")?, Answer::parse("start")?],
                },
                output: artifact("answer"),
                from: None,
            }],
            exit: None,
        },
    );
    let workflow = Workflow {
        version: WORKFLOW_SCHEMA,
        name: parse(WorkflowName::parse("duplicate-answer"), "duplicate-answer"),
        sealed: true,
        entry: node("triage"),
        nodes,
        edges: Vec::new(),
    };
    let report = workflow.validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-condition"]);
    assert!(
        report.problems()[0]
            .to_string()
            .contains("node `triage` lists the answer `start` twice"),
        "{:?}",
        report.problems()
    );
    Ok(())
}

#[test]
fn workflow_an_edge_value_outside_the_answer_set_is_refused_with_the_set() {
    // `pause` is not one of triage's `start`, `close`, `hold`.
    let document = FIXTURE.replace(
        "when = { answer = \"hold\" }",
        "when = { answer = \"pause\" }",
    );
    let report = workflow(&document).validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-output-value"]);
    match &report.problems()[0] {
        WorkflowError::WrongOutputValue {
            node,
            output,
            value,
            expected,
            where_,
        } => {
            assert_eq!(node.as_str(), "triage");
            assert_eq!(output.as_str(), "answer");
            assert_eq!(value, "pause");
            assert_eq!(expected, "start, close, hold");
            assert_eq!(*where_, "when");
        }
        other => panic!("expected an output-value refusal, got {other:?}"),
    }
    let message = report.problems()[0].to_string();
    assert!(message.contains("`pause`"), "{message}");
    assert!(message.contains("expected start, close, hold"), "{message}");
}

#[test]
fn workflow_unknown_node_kind_is_typed() {
    let document = THREE_NODES.replace("kind = \"gate\"", "kind = \"tool\"");
    match Workflow::from_toml_str(&document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-unknown-node-kind");
            assert!(error.to_string().contains("tool"), "{error}");
        }
        Ok(_) => panic!("an unknown node kind must be refused"),
    }
}

#[test]
fn workflow_unreachable_node_is_named() {
    let mut document = THREE_NODES.to_owned();
    document.push_str("\n[nodes.orphan]\nkind = \"human\"\nprompt = \"nobody asks this\"\n");
    let report = workflow(&document).validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-unreachable"]);
    match &report.problems()[0] {
        WorkflowError::Unreachable { node } => assert_eq!(node.as_str(), "orphan"),
        other => panic!("expected an unreachable node, got {other:?}"),
    }
}

#[test]
fn workflow_a_node_reachable_only_by_a_retry_is_unreachable() {
    let mut document = THREE_NODES.to_owned();
    document
        .push_str("\n[nodes.rework]\nkind = \"human\"\nprompt = \"only a retry reaches this\"\n");
    let document = with_edge(&document, "review", "rework", "retry", Some(2), None);
    let report = workflow(&document).validate(&vocabulary());
    assert!(
        report.problems().iter().any(
            |problem| matches!(problem, WorkflowError::Unreachable { node } if node.as_str() == "rework")
        ),
        "a retry must not be the only edge to a node: {:?}",
        report.problems()
    );
}

#[test]
fn workflow_unbounded_retry_is_refused() {
    let document = with_edge(THREE_NODES, "review", "gate", "retry", None, None);
    let report = workflow(&document).validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-unbounded-loop"]);
    match &report.problems()[0] {
        WorkflowError::UnboundedLoop { from, name } => {
            assert_eq!(from.as_str(), "review");
            assert_eq!(*name, EdgeName::Retry);
        }
        other => panic!("expected an unbounded loop, got {other:?}"),
    }
}

#[test]
fn workflow_zero_bound_and_a_bound_on_a_non_loop_are_refused() {
    let zero = with_edge(THREE_NODES, "review", "gate", "loop", Some(0), None);
    let report = workflow(&zero).validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-zero-bound"]);

    let bounded = with_edge(THREE_NODES, "brief", "review", "on_timeout", Some(2), None);
    let report = workflow(&bounded).validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-bound-on-non-loop"]);
}

#[test]
fn workflow_two_edges_with_one_name_from_one_node_are_refused() {
    let document = with_edge(THREE_NODES, "brief", "review", "on_success", None, None);
    let report = workflow(&document).validate(&vocabulary());
    assert!(
        report
            .problems()
            .iter()
            .any(|problem| problem.code() == "workflow-duplicate-edge"),
        "{:?}",
        report.problems()
    );
}

#[test]
fn workflow_unknown_entry_and_unknown_edge_node_are_named() {
    let missing_entry = THREE_NODES.replace("entry = \"brief\"", "entry = \"absent\"");
    let report = workflow(&missing_entry).validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-unknown-entry"]);

    let missing_target = with_edge(THREE_NODES, "review", "absent", "on_success", None, None);
    let report = workflow(&missing_target).validate(&vocabulary());
    assert_eq!(report.codes(), vec!["workflow-unknown-node"]);
    match &report.problems()[0] {
        WorkflowError::UnknownNode { side, node } => {
            assert_eq!(*side, "to");
            assert_eq!(node.as_str(), "absent");
        }
        other => panic!("expected an unknown node, got {other:?}"),
    }
}

#[test]
fn workflow_agent_without_an_output_schema_is_refused() {
    let document = THREE_NODES.replace("output = \"review_report\"\n", "");
    match Workflow::from_toml_str(&document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-missing-field");
            assert!(error.to_string().contains("output"), "{error}");
        }
        Ok(_) => panic!("an agent without an output schema cannot be gated"),
    }
}

#[test]
fn workflow_unknown_key_is_refused() {
    let document = THREE_NODES.replace("sealed = true", "sealed = true\nonwer = \"typo\"");
    match Workflow::from_toml_str(&document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-unknown-key");
            assert!(error.to_string().contains("onwer"), "{error}");
        }
        Ok(_) => panic!("an unknown key must be refused"),
    }
}

#[test]
fn workflow_unknown_key_on_a_node_is_also_refused() {
    let document = THREE_NODES.replace(
        "command = \"brief.py {id}\"",
        "command = \"brief.py {id}\"\nseldom = true",
    );
    match Workflow::from_toml_str(&document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-unknown-key");
            assert!(error.to_string().contains("seldom"), "{error}");
        }
        Ok(_) => panic!("an unknown node key must be refused"),
    }
}

#[test]
fn workflow_max_retries_is_a_bound_not_an_edge_name() {
    match EdgeName::parse("max_retries") {
        Err(error) => assert_eq!(error.code(), "workflow-unknown-edge-name"),
        Ok(_) => panic!("max_retries selects no edge"),
    }
    let bounded = with_edge(THREE_NODES, "review", "brief", "retry", Some(1), None);
    assert!(
        Workflow::from_toml_str(&bounded).is_ok(),
        "the bound belongs on the retry edge"
    );
}

#[test]
fn workflow_a_foreign_field_on_a_node_is_refused_even_when_empty() {
    let document = THREE_NODES.replace(
        "command = \"brief.py {id}\"",
        "command = \"brief.py {id}\"\nskills = []",
    );
    match Workflow::from_toml_str(&document) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-field-not-allowed");
            assert!(error.to_string().contains("skills"), "{error}");
        }
        Ok(_) => panic!("a script cannot carry an agent field"),
    }
}

#[test]
fn workflow_unknown_role_is_refused_by_name() {
    let document = THREE_NODES.replace("role = \"reviewer\"", "role = \"resolver\"");
    let report = workflow(&document).validate(&vocabulary());
    assert!(
        report.problems().iter().any(
            |problem| matches!(problem, WorkflowError::UnknownRole { role, .. } if role == "resolver")
        ),
        "{:?}",
        report.problems()
    );
}

#[test]
fn workflow_missing_command_gate_and_skill_are_refused_by_name() {
    let document = r#"
version = 1
name = "missing"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
command = "missing.py {id}"
on_enter = [{ command = "brief.py {id}", output = "run" }]

[nodes.gate]
kind = "gate"
gate = "scripts/gates/missing.sh"
on_enter = [{ gate = "scripts/gates/offline.sh", output = "gate" }]
exit = { gate = "green" }

[nodes.review]
kind = "agent"
role = "reviewer"
brief = "the frozen commit"
output = "review_report"
evidence = "required"
yields_verdict = true
skills = ["missing-skill"]

[[edges]]
from = "run"
to = "gate"
name = "on_success"

[[edges]]
from = "gate"
to = "review"
name = "on_success"
"#;
    let report = workflow(document).validate(&vocabulary());
    assert_eq!(
        report.codes(),
        vec![
            "workflow-unknown-gate",
            "workflow-unknown-skill",
            "workflow-unknown-command"
        ]
    );
    let rendered: Vec<String> = report.problems().iter().map(ToString::to_string).collect();
    assert!(
        rendered.iter().any(|line| line.contains("missing.py")),
        "{rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("scripts/gates/missing.sh")),
        "{rendered:?}"
    );
    assert!(
        rendered.iter().any(|line| line.contains("missing-skill")),
        "{rendered:?}"
    );
}

#[test]
fn workflow_parser_and_shape_refusals_are_typed() {
    match Workflow::from_toml_str("[nodes\nkind = \"script\"\n") {
        Err(error) => assert_eq!(error.code(), "workflow-malformed"),
        Ok(_) => panic!("malformed TOML must be refused"),
    }
    let version = THREE_NODES.replace("version = 1", "version = 2");
    match Workflow::from_toml_str(&version) {
        Err(error) => assert_eq!(error.code(), "workflow-version"),
        Ok(_) => panic!("an unsupported version must be refused"),
    }
    let name = THREE_NODES.replace("name = \"review\"", "name = \"Review\"");
    match Workflow::from_toml_str(&name) {
        Err(error) => assert_eq!(error.code(), "workflow-name"),
        Ok(_) => panic!("a bad workflow name must be refused"),
    }
    let empty = "version = 1\nname = \"review\"\nsealed = true\nentry = \"brief\"\n";
    match Workflow::from_toml_str(empty) {
        Err(error) => assert_eq!(error.code(), "workflow-empty"),
        Ok(_) => panic!("a workflow with no nodes must be refused"),
    }
    let node_id = THREE_NODES.replace("[nodes.brief]", "[nodes.\"Bad Id\"]");
    match Workflow::from_toml_str(&node_id) {
        Err(error) => assert_eq!(error.code(), "workflow-node-id"),
        Ok(_) => panic!("a bad node id must be refused"),
    }
    let empty_field = THREE_NODES.replace("brief = \"the frozen commit\"", "brief = \"\"");
    match Workflow::from_toml_str(&empty_field) {
        Err(error) => assert_eq!(error.code(), "workflow-empty-field"),
        Ok(_) => panic!("an empty required field must be refused"),
    }
}

/// The sentence a refusal carries: one ASCII line of at most 240 characters.
///
/// `docs/errors.md` gives that shape to a refusal's message, and the workflow
/// Display is the same contract: one line, no newline smuggled in by a format
/// argument, and short enough to be read in a log.
fn refusal_sentence(error: &WorkflowError) -> String {
    let message = error.to_string();
    assert!(!message.is_empty(), "a refusal carries a sentence");
    assert!(message.is_ascii(), "the refusal is ASCII: {message}");
    assert!(
        !message.contains('\n'),
        "the refusal is one line: {message}"
    );
    assert!(
        message.len() <= 240,
        "the refusal is at most 240 characters: {message}"
    );
    message
}

#[test]
fn workflow_a_verdict_edge_without_a_when_is_refused() {
    // The `None` arm of the verdict-condition match in `validate_edges`
    // (crates/replen-plan/src/workflow.rs). Replacing that arm with a no-op lets
    // the edge validate clean, so the codes assertion reds.
    let document = with_edge(THREE_NODES, "review", "gate", "verdict pass", None, None);
    let report = workflow(&document).validate(&vocabulary());
    assert_eq!(
        report.codes(),
        vec!["workflow-missing-when"],
        "{:?}",
        report.problems()
    );
    match Workflow::load(&document, &vocabulary()) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-missing-when");
            let message = refusal_sentence(&error);
            assert!(
                message.contains("`verdict pass` leaves `review` with no `when`"),
                "{message}"
            );
        }
        Ok(_) => panic!("a verdict edge with no `when` must be refused"),
    }
}

#[test]
fn workflow_a_verdict_edge_with_the_wrong_condition_is_refused() {
    // The guard on `Some(Condition::OutputEquals { value, .. }) if value ==
    // expected.as_str()` in `validate_edges`. Widening it to accept any
    // `OutputEquals` leaves `check_condition` satisfied by the command's
    // non-empty `verdict`, so the graph loads and this test reds.
    let document = with_edge(
        THREE_NODES,
        "review",
        "gate",
        "verdict pass",
        None,
        Some("{ verdict = \"fail\" }"),
    );
    let report = workflow(&document).validate(&vocabulary());
    assert_eq!(
        report.codes(),
        vec!["workflow-wrong-condition"],
        "{:?}",
        report.problems()
    );
    match Workflow::load(&document, &vocabulary()) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-wrong-condition");
            let message = refusal_sentence(&error);
            assert!(message.contains("output `verdict` == `fail`"), "{message}");
            assert!(message.contains("requires `pass`"), "{message}");
        }
        Ok(_) => panic!("a verdict edge naming the other verdict must be refused"),
    }
}

#[test]
fn workflow_a_state_outside_the_four_is_refused() {
    // `node_from_wire` maps `ItemState::parse`'s failure to `UnknownState`.
    // Defaulting an unknown spelling to `None` lets the node parse and the
    // loader reach validation, so the typed code assertion reds.
    let document = THREE_NODES.replace("state = \"in-review\"", "state = \"merged\"");
    match Workflow::load(&document, &vocabulary()) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-unknown-state");
            let message = refusal_sentence(&error);
            assert!(message.contains("`merged`"), "{message}");
            assert!(message.contains("the four item states"), "{message}");
        }
        Ok(_) => panic!("`merged` is not an item state and must be refused"),
    }
}

#[test]
fn workflow_an_action_without_an_output_is_refused() {
    // `actions_from_wire` refuses an absent or empty `output` with
    // `MissingActionOutput`. Synthesizing a name there lets the document parse,
    // and validation then reports the gate exit's missing output, so the typed
    // code assertion reds.
    let document = THREE_NODES.replace(
        "on_enter = [{ gate = \"scripts/gates/offline.sh\", output = \"gate\" }]",
        "on_enter = [{ gate = \"scripts/gates/offline.sh\" }]",
    );
    match Workflow::load(&document, &vocabulary()) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-action-output");
            let message = refusal_sentence(&error);
            assert!(
                message.contains("node `gate`'s action 1 has no `output`"),
                "{message}"
            );
        }
        Ok(_) => panic!("an action with no `output` must be refused"),
    }
}

#[test]
fn workflow_a_bad_artifact_name_is_refused() {
    // `ArtifactName::parse` calls `check_label`, whose byte match refuses a
    // character outside [a-z0-9_-]. Accepting a space there lets `gate result`
    // through and the typed code assertion reds.
    let document = THREE_NODES.replace("output = \"gate\"", "output = \"gate result\"");
    match Workflow::load(&document, &vocabulary()) {
        Err(error) => {
            assert_eq!(error.code(), "workflow-artifact");
            let message = refusal_sentence(&error);
            assert!(
                message.contains("`gate result` is not an artifact name"),
                "{message}"
            );
            assert!(message.contains("outside [a-z0-9_-]"), "{message}");
        }
        Ok(_) => panic!("`gate result` is not an artifact label and must be refused"),
    }
}

#[test]
fn workflow_verdict_words_are_the_boards() {
    assert_eq!(EdgeName::VerdictPass.verdict_word(), Some("pass"));
    assert_eq!(EdgeName::VerdictFail.verdict_word(), Some("fail"));
    assert_eq!(EdgeVerdict::Pass.as_str(), "pass");
    assert_eq!(GateResult::Green.as_str(), "green");
    assert_eq!(AgentEvidence::Required.as_str(), "required");
    assert_eq!(replen_base::replen_plan::Verdict::ALL.len(), 1);
}

/// The shipped lane board, judged by its own seal.
///
/// Read from the `replen-config` crate's `config/` directory, where the
/// embedded copy lives.
fn shipped_board() -> String {
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-plan"))
        .join("..")
        .join("replen-config/config")
        .join("board.toml");
    match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => panic!("the shipped board must read at {}: {error}", path.display()),
    }
}

#[test]
fn workflow_the_shipped_board_keeps_its_own_seal() {
    let shipped = shipped_board();
    let board = loaded(&shipped);
    assert!(board.sealed);
    assert!(board.seal_against(&board).is_sealed());
}

#[test]
fn workflow_a_removed_gate_edge_loads_unsealed() {
    let shipped = shipped_board();
    let without = shipped.replace(
        "on_transition = [{ command = \"dispatch.py merge {id}\", output = \"landing\" }]",
        "",
    );
    let loaded = match Workflow::load_sealed(&without, &shipped, &vocabulary()) {
        Ok(workflow) => workflow,
        Err(error) => panic!("the weakened board still parses: {error}"),
    };
    assert!(
        !loaded.sealed,
        "the pass edge is the gate edge; removing it unseals"
    );
}

#[test]
fn workflow_a_weakened_exit_loads_unsealed() {
    let shipped = shipped_board();
    let weakened = shipped.replace(
        "exit = { any = [{ verdict = \"pass\" }, { verdict = \"fail\" }] }",
        "exit = { any = [{ verdict = \"pass\" }] }",
    );
    let loaded = match Workflow::load_sealed(&weakened, &shipped, &vocabulary()) {
        Ok(workflow) => workflow,
        Err(error) => panic!("the weakened board still parses: {error}"),
    };
    assert!(!loaded.sealed, "a dropped verdict unseals the board");
}

#[test]
fn workflow_an_include_patch_replaces_one_node_whole() {
    let base = r#"
version = 1
name = "base"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
command = "brief.py {id}"
on_enter = [{ command = "brief.py {id}", output = "brief" }]

[nodes.closed]
label = "closed"
state = "closed"

[[edges]]
from = "run"
to = "closed"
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
command = "dispatch.py status"
on_enter = [{ command = "dispatch.py status", output = "status" }]
"#;
    let patched = match Workflow::load_patch(base, patch, &vocabulary()) {
        Ok(workflow) => workflow,
        Err(error) => panic!("the patch must apply: {error}"),
    };
    assert_eq!(patched.nodes.len(), 2, "the base's record survives");
    match patched
        .node(&node("run"))
        .and_then(|node| node.actions.first())
    {
        Some(Action {
            kind: ActionKind::Command { command },
            ..
        }) => assert_eq!(command, "dispatch.py status"),
        other => panic!("the patched node must be whole, got {other:?}"),
    }
    assert_eq!(
        patched
            .edge(&node("run"), EdgeName::OnSuccess)
            .map(|edge| edge.to.clone()),
        Some(node("closed")),
        "the base's edge survives"
    );
}

#[test]
fn workflow_a_patch_naming_another_base_is_refused() {
    let base = r#"
version = 1
name = "base"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
command = "brief.py {id}"
"#;
    let patch = r#"
version = 1
name = "other"
sealed = true
include = "somebody-else"
entry = "run"

[nodes.run]
kind = "script"
command = "dispatch.py status"
"#;
    match Workflow::load_patch(base, patch, &vocabulary()) {
        Err(error) => assert_eq!(error.code(), "workflow-patch-base", "{error}"),
        Ok(_) => panic!("a patch must name the base it extends"),
    }
}

#[test]
fn workflow_a_regular_document_naming_include_is_refused() {
    let document = r#"
version = 1
name = "board"
sealed = true
include = "board"
entry = "run"

[nodes.run]
kind = "script"
command = "brief.py {id}"
"#;
    match Workflow::from_toml_str(document) {
        Err(error) => assert_eq!(error.code(), "workflow-include", "{error}"),
        Ok(_) => panic!("only a patch may carry include"),
    }
}

#[test]
fn workflow_the_production_vocabulary_loads_the_shipped_board() {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-plan")).join("../..");
    let vocabulary = match WorkflowVocabulary::from_repository(
        &root,
        [skill("state-machine")],
        ["implementer".to_owned(), "reviewer".to_owned()],
    ) {
        Ok(vocabulary) => vocabulary,
        Err(error) => panic!("the real tree must build a vocabulary: {error}"),
    };
    assert!(vocabulary.knows_command("dispatch.py"));
    assert!(vocabulary.knows_command("brief.py"));
    assert!(vocabulary.knows_gate("scripts/gates/offline.sh"));
    assert!(vocabulary.knows_skill(&skill("state-machine")));
    assert!(vocabulary.knows_role("implementer"));
    if let Err(error) = Workflow::load(&shipped_board(), &vocabulary) {
        panic!("the shipped board must validate against the real vocabulary: {error}");
    }
}

#[test]
fn workflow_a_missing_name_is_refused_by_the_production_vocabulary()
-> Result<(), Box<dyn std::error::Error>> {
    let root = TempDir::new("workflow-vocabulary")?;
    fs::create_dir_all(root.join("scripts/coord"))?;
    fs::create_dir_all(root.join("scripts/gates"))?;
    fs::write(root.join("scripts/coord/known.py"), "")?;
    fs::write(root.join("scripts/gates/gate.sh"), "")?;
    let vocabulary = match WorkflowVocabulary::from_repository(
        root.path(),
        [skill("state-machine")],
        ["implementer".to_owned(), "reviewer".to_owned()],
    ) {
        Ok(vocabulary) => vocabulary,
        Err(error) => panic!("the fixture vocabulary must build: {error}"),
    };
    assert!(vocabulary.knows_command("known.py"));
    assert!(vocabulary.knows_gate("scripts/gates/gate.sh"));

    let cases = [
        (
            r#"
version = 1
name = "missing-command"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
command = "missing.py"
on_enter = [{ command = "missing.py", output = "run" }]
"#,
            "workflow-unknown-command",
            "missing.py",
        ),
        (
            r#"
version = 1
name = "missing-gate"
sealed = true
entry = "run"

[nodes.run]
kind = "gate"
gate = "scripts/gates/missing.sh"
on_enter = [{ gate = "scripts/gates/missing.sh", output = "gate" }]
exit = { gate = "green" }
"#,
            "workflow-unknown-gate",
            "scripts/gates/missing.sh",
        ),
        (
            r#"
version = 1
name = "missing-skill"
sealed = true
entry = "run"

[nodes.run]
kind = "agent"
role = "reviewer"
brief = "the commit"
output = "report"
evidence = "required"
on_enter = [
  { agent = { role = "reviewer", brief = "the commit", evidence = "required", skills = ["missing-skill"] }, output = "report" },
]
"#,
            "workflow-unknown-skill",
            "missing-skill",
        ),
    ];
    for (document, code, name) in cases {
        match Workflow::load(document, &vocabulary) {
            Err(error) => {
                assert_eq!(error.code(), code, "{name}: {error}");
                assert!(error.to_string().contains(name), "{error}");
            }
            Ok(_) => panic!("{name} must be refused by the production vocabulary"),
        }
    }
    Ok(())
}
