//! A session with no plan.
//!
//! # The property the item exists for
//!
//! The harness has a workflow, and the workflow must not be mandatory. A person
//! who wants a function renamed should be able to say "you are the implementer,
//! change this" and watch it happen, with no board, no item, no review and no
//! merge.
//!
//! # How that is structural here
//!
//! [`Session::of`] reads the role's declaration and derives the workflow from
//! its authority. The plan agent may compose plan content, so its session is a
//! [`Workflow::Board`]; the implementer may not, so its session is a
//! [`Workflow::Task`] - a request, done and reported. There is no `board()`
//! accessor to answer `None`, no `item` field to be `Some`, and no capability
//! that puts an item on a board. A caller cannot ask a task session for a work
//! item, because there is nothing in the type to ask.
//!
//! What still applies is everything else: the role's authority is unchanged, so
//! the implementer's session reaches exactly the files and gates it reached
//! before. The turn loop, the kernel, the permissions and the budget are other
//! crates' and are untouched by this one; `replen-agent`'s `tests/no_plan.rs` runs
//! that half.

use std::error::Error;

use replen_base::replen_roles::{Board, Invocation, RoleId, Session, Workflow};
use serde_json::{Value, json};

type Fallible = Result<(), Box<dyn Error>>;

#[test]
fn the_plan_agent_is_not_required() -> Fallible {
    // A session whose main agent is the implementer: a task, and no board.
    let task = Session::of(RoleId::Implementer)?;
    assert_eq!(task.workflow(), Workflow::Task);
    assert_eq!(task.invocation(), Invocation::Both);
    assert_eq!(task.main().id(), RoleId::Implementer);

    // It implements: every capability the work needs is admitted through the
    // session, in the order a run would reach for it.
    for name in [
        "fs.read",
        "fs.list",
        "knowledge.read",
        "fs.edit",
        "fs.write",
        "proc.exec",
        "gate.run",
        "skill.call",
        "git.write",
    ] {
        let admitted = task.admit(name);
        assert!(admitted.is_ok(), "the implementer session refused `{name}`");
    }

    // And the board's three writes are not reachable, so there is no item to
    // put on a board and no transition to ask for. This is the authority table
    // doing the work, not a workflow flag.
    for name in ["plan.write", "plan.transition", "item.transition"] {
        assert!(
            task.admit(name).is_err(),
            "the task session admitted `{name}`, which is a board"
        );
    }

    // The prompt it runs under is the implementer's: the plan prompt is never
    // loaded, so nothing tells the model about a board it does not have.
    assert_eq!(task.main().prompt().role(), RoleId::Implementer);
    assert_eq!(task.record().role, RoleId::Implementer);
    assert_eq!(
        task.record().prompt_file,
        "prompts/implementer.md",
        "a session with no plan must not carry the plan prompt"
    );

    // By contrast, the plan agent's session has a board.
    let plan = Session::of(RoleId::Plan)?;
    assert_eq!(plan.workflow(), Workflow::Board);
    assert_eq!(plan.main().id(), RoleId::Plan);
    Ok(())
}

#[test]
fn a_plan_session_authors_a_board_and_the_orchestrator_drives_it() -> Fallible {
    let plan = Session::of(RoleId::Plan)?;
    assert_eq!(plan.workflow(), Workflow::Board);

    // The board is the plan agent's answer, and its items are the steps it
    // named. This is what "the board exists" means: the plan's own output.
    let report = plan_report();
    let validated = plan.main().validate_output(&report)?;
    let board = Board::composed(&validated)?;
    assert_eq!(board.len(), 3);
    let first = board.items().first().ok_or("the board is empty")?;
    assert_eq!(first.title(), "give the turn loop a bound");
    assert_eq!(first.weight(), 2);
    assert_eq!(first.kind(), "epic");
    assert_eq!(first.parent(), None);
    assert_eq!(first.deps(), ["A6.1".to_owned()]);
    let child = board.items().get(1).ok_or("the first child is missing")?;
    assert_eq!(child.title(), "record the stop reason");
    assert_eq!(child.kind(), "implement");
    assert_eq!(child.parent(), Some("give the turn loop a bound"));

    Ok(())
}

#[test]
fn a_weight_of_one_point_zero_is_refused_by_the_board_it_cannot_read() -> Fallible {
    // `1.0` is an integer to the schema's validator - it has no fractional
    // part, and refusing it would refuse a report an encoder wrote correctly -
    // so `validate_output` accepts this plan. The board stores a `u32` and
    // still refuses the step, naming it: it neither normalises the value to 1
    // nor drops the step, because a dropped step is a board that silently
    // describes less work than the plan did.
    let plan = Session::of(RoleId::Plan)?;
    let mut report = plan_report();
    let steps = report
        .get_mut("steps")
        .and_then(Value::as_array_mut)
        .ok_or("the fixture has no steps")?;
    let child = steps.get_mut(1).ok_or("the fixture has no first child")?;
    *child.get_mut("weight").ok_or("the child has no weight")? = json!(1.0);

    let validated = plan.main().validate_output(&report)?;
    let planned = validated
        .value()
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("the plan has no steps")?
        .len();
    let error = match Board::composed(&validated) {
        Ok(board) => {
            return Err(format!(
                "the board composed {} of the plan's {planned} steps instead of refusing \
                 the one it cannot read",
                board.len()
            )
            .into());
        }
        Err(error) => error,
    };
    assert_eq!(error.code(), "role.schema_shape");
    let text = error.to_string();
    assert!(text.contains("record the stop reason"), "{text}");
    assert!(text.contains("index 1"), "{text}");
    assert!(text.contains("1.0"), "{text}");
    Ok(())
}

/// A plan report the plan agent's schema accepts.
///
/// The weight-2 step is an epic with two children: after A6.41 a step of
/// weight > 1 is a contract, and its children carry the weight-1 slices. The
/// test still proves what it always did - a plan report validates and composes
/// into a board - now with the kind and parent the board carries.
fn plan_report() -> Value {
    json!({
        "steps": [
            {
                "title": "give the turn loop a bound",
                "weight": 2,
                "kind": "epic",
                "deps": ["A6.1"]
            },
            {
                "title": "record the stop reason",
                "weight": 1,
                "parent": "give the turn loop a bound"
            },
            {
                "title": "print the stop reason",
                "weight": 1,
                "kind": "docs",
                "parent": "give the turn loop a bound"
            }
        ],
        "notes": "one epic with two slices, the first waiting for the loop",
        "research": {
            "searches": [],
            "findings": [],
            "gaps": [],
            "skipped": "this test is about the composition, not the research"
        }
    })
}
