//! The seventh layer against the transition table: one vocabulary.
//!
//! The shipped board and audit moved to A6.20b with the executor's golden test.
//! This fixture names the four states and the table's transitions so the type's
//! edges and conditions can be compared with `replen-orchestrator`'s table. It is
//! not the board: A6.20b's golden test is what proves the documents.

use std::collections::BTreeSet;

use replen_base::replen_plan::{
    ActionKind, Condition, EdgeName, FieldName, ItemState, NodeId, NodeKind, Predicate, Workflow,
    WorkflowVocabulary,
};

use replen_base::replen_orchestrator::rows;

/// A small graph over the four states and the table's transitions.
const TABLE: &str = r#"
version = 1
name = "table"
sealed = true
entry = "open"

[nodes.open]
label = "open: ready or not"
state = "open"

[nodes.start]
kind = "script"
state = "in-progress"
command = "dispatch.py start {id}"
on_enter = [{ command = "dispatch.py start {id}", output = "lane" }]

[nodes.report]
kind = "script"
state = "in-progress"
command = "dispatch.py report {id} --commit {commit}"
on_enter = [{ command = "dispatch.py report {id} --commit {commit}", output = "commit" }]

[nodes.review]
kind = "agent"
state = "in-review"
role = "reviewer"
brief = "the commit"
output = "review_report"
evidence = "required"
yields_verdict = true
on_enter = [
  { agent = { role = "reviewer", brief = "the commit", evidence = "required", yields_verdict = true }, output = "review_report" },
  { command = "dispatch.py review {id} --verdict {verdict} --reviewer {reviewer}", output = "verdict", from = 1 },
]
exit = { any = [{ verdict = "pass" }, { verdict = "fail" }] }

[nodes.merge]
kind = "script"
state = "in-review"
command = "dispatch.py merge {id}"
on_enter = [{ command = "dispatch.py merge {id}", output = "landing" }]

[nodes.close]
kind = "script"
command = "dispatch.py close {id} --outcome cancelled"
on_enter = [{ command = "dispatch.py close {id} --outcome cancelled", output = "close" }]

[nodes.closed]
label = "closed: no work runs"
state = "closed"

[[edges]]
from = "open"
to = "start"
name = "on_success"

[[edges]]
from = "start"
to = "report"
name = "on_success"

[[edges]]
from = "report"
to = "review"
name = "on_success"

[[edges]]
from = "review"
to = "merge"
name = "verdict pass"
when = { verdict = "pass" }

[[edges]]
from = "review"
to = "start"
name = "verdict fail"
when = { verdict = "fail" }

[[edges]]
from = "report"
to = "open"
name = "on_error"
when = { field = "blocked_by", present = true }

[[edges]]
from = "open"
to = "close"
name = "always"

[[edges]]
from = "start"
to = "close"
name = "always"

[[edges]]
from = "review"
to = "close"
name = "always"

[[edges]]
from = "merge"
to = "closed"
name = "on_success"

[[edges]]
from = "merge"
to = "review"
name = "on_error"
when = { field = "merge_attempt", present = true }

[[edges]]
from = "close"
to = "closed"
name = "on_success"
"#;

/// A node id that parses.
fn node(text: &str) -> NodeId {
    match NodeId::parse(text) {
        Ok(node) => node,
        Err(error) => panic!("the fixture `{text}` should parse: {error}"),
    }
}

/// A field name that parses.
fn field(text: &str) -> FieldName {
    match FieldName::parse(text) {
        Ok(field) => field,
        Err(error) => panic!("the fixture `{text}` should parse: {error}"),
    }
}

/// An artifact name that parses.
fn artifact(text: &str) -> replen_base::replen_plan::ArtifactName {
    match replen_base::replen_plan::ArtifactName::parse(text) {
        Ok(artifact) => artifact,
        Err(error) => panic!("the fixture `{text}` should parse: {error}"),
    }
}

/// The values the fixture resolves against.
fn vocabulary() -> WorkflowVocabulary {
    let mut vocabulary = WorkflowVocabulary::new();
    vocabulary.insert_command("dispatch.py");
    for role in ["implementer", "orchestrator", "plan", "reviewer"] {
        vocabulary.insert_role(role);
    }
    vocabulary
}

/// The fixture, parsed and validated.
fn workflow() -> Workflow {
    match Workflow::load(TABLE, &vocabulary()) {
        Ok(workflow) => workflow,
        Err(error) => panic!("the fixture must validate: {error}"),
    }
}

/// The state a node runs in, when it has one.
fn state(workflow: &Workflow, id: &NodeId) -> Option<ItemState> {
    workflow.node(id).and_then(|node| node.state)
}

/// The target of a named edge.
fn target(workflow: &Workflow, from: &str, name: EdgeName) -> NodeId {
    let Some(edge) = workflow.edge(&node(from), name) else {
        panic!("{from} must carry a `{name}` edge");
    };
    edge.to.clone()
}

/// The four states the table moves between are the four the fixture tags, and no
/// fifth is expressible. `start` is the open -> in-progress step.
fn check_start(workflow: &Workflow) {
    let states: BTreeSet<ItemState> = workflow
        .nodes
        .values()
        .filter_map(|node| node.state)
        .collect();
    let table_states: BTreeSet<ItemState> =
        rows().iter().flat_map(|row| [row.from, row.to]).collect();
    assert_eq!(states, table_states);

    assert_eq!(state(workflow, &node("open")), Some(ItemState::Open));
    assert_eq!(state(workflow, &node("start")), Some(ItemState::InProgress));
    assert_eq!(target(workflow, "open", EdgeName::OnSuccess), node("start"));
    match workflow.node(&node("start")).map(|node| &node.kind) {
        Some(Some(NodeKind::Script(script))) => {
            assert!(script.command.starts_with("dispatch.py start {id}"));
        }
        other => panic!("start must be a script, got {other:?}"),
    }
}

/// `report` is the in-progress -> in-review step.
fn check_report(workflow: &Workflow) {
    assert_eq!(
        state(workflow, &node("report")),
        Some(ItemState::InProgress)
    );
    assert_eq!(state(workflow, &node("review")), Some(ItemState::InReview));
    assert_eq!(
        target(workflow, "start", EdgeName::OnSuccess),
        node("report")
    );
    assert_eq!(
        target(workflow, "report", EdgeName::OnSuccess),
        node("review")
    );
}

/// The reviewer stays in in-review while recording, and its pass permits merge;
/// its fail returns to in-progress with no bound.
fn check_verdict(workflow: &Workflow) {
    let review = workflow
        .node(&node("review"))
        .unwrap_or_else(|| panic!("review must be a node"));
    assert_eq!(review.state, Some(ItemState::InReview));
    match &review.exit {
        Some(Predicate::Any(children)) => {
            assert_eq!(
                children,
                &[
                    Predicate::Condition(Condition::OutputEquals {
                        output: artifact("verdict"),
                        value: "pass".to_owned(),
                    }),
                    Predicate::Condition(Condition::OutputEquals {
                        output: artifact("verdict"),
                        value: "fail".to_owned(),
                    }),
                ]
            );
        }
        other => panic!("review must exit on a pass or a fail, got {other:?}"),
    }
    let pass = workflow
        .edge(&node("review"), EdgeName::VerdictPass)
        .unwrap_or_else(|| panic!("review must carry a verdict pass edge"));
    assert_eq!(pass.to, node("merge"));
    assert_eq!(
        pass.when,
        Some(Condition::OutputEquals {
            output: artifact("verdict"),
            value: "pass".to_owned(),
        })
    );
    let fail = workflow
        .edge(&node("review"), EdgeName::VerdictFail)
        .unwrap_or_else(|| panic!("review must carry a verdict fail edge"));
    assert_eq!(fail.to, node("start"));
    assert_eq!(
        fail.when,
        Some(Condition::OutputEquals {
            output: artifact("verdict"),
            value: "fail".to_owned(),
        })
    );
    assert_eq!(fail.max_retries, None, "the table bounds no fail verdict");
}

/// An in-progress report can return to open.
fn check_block(workflow: &Workflow) {
    let blocked = workflow
        .edge(&node("report"), EdgeName::OnError)
        .unwrap_or_else(|| panic!("report must carry an on_error edge"));
    assert_eq!(blocked.to, node("open"));
    assert_eq!(
        blocked.when,
        Some(Condition::FieldPresent {
            field: field("blocked_by")
        })
    );
}

/// Merge is in-review -> closed, and the close leaves every live state.
fn check_merge_and_close(workflow: &Workflow) {
    assert_eq!(state(workflow, &node("merge")), Some(ItemState::InReview));
    assert_eq!(
        target(workflow, "merge", EdgeName::OnSuccess),
        node("closed")
    );
    assert_eq!(state(workflow, &node("closed")), Some(ItemState::Closed));

    for live in ["open", "start", "review"] {
        assert_eq!(target(workflow, live, EdgeName::Always), node("close"));
    }
    assert_eq!(
        target(workflow, "close", EdgeName::OnSuccess),
        node("closed")
    );
}

#[test]
fn workflow_transitions_are_the_table_transitions() {
    let workflow = workflow();
    check_start(&workflow);
    check_report(&workflow);
    check_verdict(&workflow);
    check_block(&workflow);
    check_merge_and_close(&workflow);
}

#[test]
fn workflow_merge_conflict_is_a6_14s_merge_attempt() {
    let workflow = workflow();
    let merge = node("merge");
    let conflict = workflow
        .edge(&merge, EdgeName::OnError)
        .unwrap_or_else(|| panic!("merge must carry an on_error edge"));
    assert_eq!(conflict.to, node("review"));
    assert_eq!(
        conflict.when,
        Some(Condition::FieldPresent {
            field: field("merge_attempt")
        })
    );
    let merge_node = workflow
        .node(&merge)
        .unwrap_or_else(|| panic!("merge must be a node"));
    assert_eq!(
        merge_node
            .actions
            .first()
            .map(|action| action.output.as_str()),
        Some("landing"),
        "merge_attempt is written by the merge, not produced by an action"
    );
    assert!(
        !workflow
            .nodes
            .values()
            .flat_map(|node| node.actions.iter())
            .any(|action| action.output.as_str() == "merge_attempt"),
        "no action produces the conflict record"
    );
    assert!(matches!(
        merge_node.actions.first().map(|action| &action.kind),
        Some(ActionKind::Command { command }) if command.starts_with("dispatch.py merge")
    ));
}

#[test]
fn workflow_verdict_words_are_the_boards() {
    assert_eq!(EdgeName::VerdictPass.verdict_word(), Some("pass"));
    assert_eq!(EdgeName::VerdictFail.verdict_word(), Some("fail"));
    // The stored verdict stays ADR-0005's one value: the second word is an
    // output value and an edge condition, not a state.
    assert_eq!(replen_base::replen_plan::Verdict::ALL.len(), 1);
}
