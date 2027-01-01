//! `STUCK`: work remains and nothing can run.
//!
//! The property under test is that a board which cannot progress is *reported*,
//! with a reason per item, and never as an empty wave. An empty dispatch list
//! and a stuck report look the same to a caller that only reads the list, which
//! is why [`Progress`] is an enum and not a `Vec`.
//!
//! The cycle case is the one worth reading. A cyclic plan cannot be built
//! through the store - `Plan::apply` validates the plan it would produce and a
//! cycle is a validation failure - so it arrives as a document a human wrote,
//! which is exactly how one arrives in practice. `assess` then reports both
//! members with the cycle they are in, because the repair is to break one edge
//! and the operator cannot choose without seeing the path.

use replen_base::replen_orchestrator::{Capacity, Progress, Stuck, Why, assess};
use replen_base::replen_plan::{Close, Command, ItemState, Plan, Role};

use crate::support::{
    Fallible, accepted, block, cancel, catalog, create, cyclic_plan, item, item_of,
    plan_with_dependency, plan_with_exhausted_attempts, plan_with_three, start, work,
};

/// The stuck report of a board that must be stuck.
fn stuck_of(plan: &Plan, capacity: Capacity) -> Stuck {
    let Progress::Stuck(stuck) = assess(plan, &capacity) else {
        panic!("expected a stuck board");
    };
    stuck
}

#[test]
fn stuck_state_is_reported_with_a_reason_per_item() {
    // Two items that depend on each other. Neither can ever become ready, so
    // there is no event to wait for and no wave to dispatch: the board is
    // stuck, and it says so about both items.
    let plan = cyclic_plan();
    let progress = assess(&plan, &Capacity::new(1));

    assert!(progress.is_stuck(), "a cyclic board was not reported stuck");
    assert!(
        progress.dispatch().is_empty(),
        "a stuck board dispatched something"
    );

    let Some(stuck) = progress.stuck() else {
        panic!("a stuck board carried no report");
    };
    assert_eq!(stuck.len(), 2, "every remaining item must be named");
    for id in [item(1), item(2)] {
        match stuck.of(id) {
            Some(Why::Cycle { path }) => {
                // The path is the plan's own walk: it starts at the smallest
                // identifier and closes on itself, so both members carry the
                // same path. The repair is to break one edge, and the operator
                // needs the edges, not only their own name.
                assert_eq!(path.len(), 3, "two items and the repeat");
                assert_eq!(path.first(), path.last(), "the path does not close");
                assert!(path.contains(&id), "the path does not name {id}");
                assert!(
                    path.contains(&item(if id == item(1) { 2 } else { 1 })),
                    "the path does not name the other half"
                );
            }
            other => panic!("expected a cycle reason for {id}, got {other:?}"),
        }
    }
    // And the report reads as prose an operator can act on.
    let text = stuck.to_string();
    assert!(text.contains("cycle"), "got {text}");
    assert!(text.contains(&item(1).to_string()), "got {text}");
}

#[test]
fn stuck_state_names_the_cycle_rather_than_an_empty_wave() {
    // The same board, read the way a caller that only looked at the dispatch
    // list would read it. The wave is empty; the report is not, and the two are
    // different answers rather than the same one.
    let plan = cyclic_plan();
    let progress = assess(&plan, &Capacity::new(2));
    assert_eq!(progress.dispatch(), []);
    match &progress {
        Progress::Stuck(stuck) => {
            assert!(!stuck.is_empty(), "a stuck report with no reason");
            assert_eq!(
                stuck.reasons().iter().map(|r| r.item).collect::<Vec<_>>(),
                vec![item(1), item(2)],
                "the reasons are in identifier order"
            );
        }
        other => panic!("expected a stuck report, got {other:?}"),
    }
}

#[test]
fn stuck_state_from_a_declared_block() {
    // An item that blocked and said why. Nothing is running, so nothing will
    // change it but a person or a plan amendment.
    let mut plan = crate::support::plan();
    let id = create(&mut plan, work(1, "the item that stopped"));
    start(&mut plan, id);
    block(&mut plan, id, "the API it needs does not exist yet");

    let stuck = stuck_of(&plan, Capacity::new(1));
    assert_eq!(stuck.len(), 1);
    assert_eq!(
        stuck.of(id),
        Some(&Why::Declared {
            reason: String::from("the API it needs does not exist yet")
        })
    );
    assert!(
        stuck
            .to_string()
            .contains("the API it needs does not exist")
    );
}

#[test]
fn stuck_state_from_a_withdrawn_dependency() {
    let (mut plan, first, second) = plan_with_dependency();
    cancel(&mut plan, first);

    let stuck = stuck_of(&plan, Capacity::new(1));
    assert_eq!(stuck.len(), 1, "the cancelled item is closed, not stuck");
    assert_eq!(
        stuck.of(second),
        Some(&Why::Withdrawn {
            dependency: first,
            outcome: replen_base::replen_plan::Outcome::Cancelled
        })
    );
}

#[test]
fn stuck_state_from_an_exhausted_attempt_ceiling() {
    let (plan, id) = plan_with_exhausted_attempts();
    let stuck = stuck_of(&plan, Capacity::new(1));
    assert_eq!(
        stuck.of(id),
        Some(&Why::AttemptsExhausted {
            attempts: 3,
            max: 3
        })
    );
    // Raising the ceiling is a content change, so the report says so rather
    // than implying the orchestrator could retry.
    assert!(
        stuck
            .to_string()
            .contains("only the plan agent may raise it")
    );
}

#[test]
fn stuck_state_from_an_exhausted_budget() {
    let (plan, ids) = plan_with_three();
    let stuck = stuck_of(&plan, Capacity::exhausted(2));
    assert_eq!(stuck.len(), ids.len());
    for id in ids {
        assert_eq!(stuck.of(id), Some(&Why::BudgetExhausted), "for {id}");
    }
}

#[test]
fn stuck_state_from_no_free_lane_with_nothing_running() {
    // A board with no lanes and nothing in flight is a misconfiguration, and
    // it is stuck: no event will free a lane that does not exist.
    let (plan, ids) = plan_with_three();
    let stuck = stuck_of(&plan, Capacity::new(0));
    assert_eq!(stuck.len(), ids.len());
    for id in ids {
        assert_eq!(stuck.of(id), Some(&Why::NoFreeLane), "for {id}");
    }
}

#[test]
fn stuck_state_is_not_reported_while_a_lane_is_busy() {
    // The control that keeps the report from paging a person about a board
    // that is working: nothing may start, but something is running, so an
    // event is coming.
    let (mut plan, first, second) = plan_with_dependency();
    start(&mut plan, first);

    match assess(&plan, &Capacity::new(0)) {
        Progress::Waiting { running, blocked } => {
            assert_eq!(running, vec![first]);
            assert_eq!(blocked.len(), 1);
            assert_eq!(blocked[0].item, second);
            assert_eq!(
                blocked[0].why,
                Why::WaitingOn { dependency: first },
                "the waiting report still says what is waiting on what"
            );
        }
        other => panic!("a busy board was not reported as waiting: {other:?}"),
    }
}

#[test]
fn stuck_state_is_not_reported_for_a_finished_plan() {
    let mut plan = crate::support::plan();
    let id = create(&mut plan, work(1, "the only item"));
    start(&mut plan, id);
    accepted(
        &mut plan,
        Command::Report {
            actor: Role::Orchestrator,
            item: id,
            commit: crate::support::sha("abcdef0"),
        },
        &catalog(),
    );
    accepted(
        &mut plan,
        Command::Verdict {
            actor: Role::Orchestrator,
            item: id,
            verdict: replen_base::replen_plan::Verdict::Pass,
        },
        &catalog(),
    );
    accepted(
        &mut plan,
        Command::Merge {
            actor: Role::Orchestrator,
            item: id,
            merge_commit: crate::support::sha("abcdef1"),
            gate: replen_base::replen_plan::Gate::Green,
        },
        &catalog(),
    );
    assert_eq!(assess(&plan, &Capacity::new(0)), Progress::Complete);
    assert_eq!(
        assess(&crate::support::plan(), &Capacity::new(0)),
        Progress::Complete
    );
}

#[test]
fn stuck_state_dispatches_only_what_fits_the_free_lanes() -> Fallible {
    let (plan, ids) = plan_with_three();
    match assess(&plan, &Capacity::new(2)) {
        Progress::Runnable { dispatch } => {
            assert_eq!(
                dispatch,
                vec![ids[0], ids[1]],
                "identifier order, two lanes"
            );
        }
        other => panic!("expected a runnable wave, got {other:?}"),
    }
    // And the whole set with enough lanes.
    match assess(&plan, &Capacity::new(3)) {
        Progress::Runnable { dispatch } => assert_eq!(dispatch, ids),
        other => panic!("expected a runnable wave, got {other:?}"),
    }
    Ok(())
}

#[test]
fn stuck_state_orders_reasons_by_identifier() {
    // A mixed board: item 1 is ready, item 2 waits on item 3, and item 3 is
    // ready. The graph reason for item 2 is collected in the first pass and the
    // capacity reasons for items 1 and 3 in the second, so without the sort the
    // report would read 2, 1, 3. Two runs would still agree on that order,
    // which is why determinism is not enough: the order an operator reads needs
    // its own test.
    let mut plan = crate::support::plan();
    let one = create(&mut plan, work(1, "a ready item"));
    let three = create(&mut plan, work(3, "the dependency"));
    let two = create(&mut plan, work(2, "the dependent").with_deps([three]));

    let stuck = stuck_of(&plan, Capacity::new(0));
    assert_eq!(
        stuck
            .reasons()
            .iter()
            .map(|reason| reason.item)
            .collect::<Vec<_>>(),
        vec![one, two, three],
        "the report is not in identifier order"
    );
    assert_eq!(stuck.of(one), Some(&Why::NoFreeLane));
    assert_eq!(stuck.of(two), Some(&Why::WaitingOn { dependency: three }));
    assert_eq!(stuck.of(three), Some(&Why::NoFreeLane));
}

#[test]
fn stuck_state_is_the_same_on_two_calls() {
    // Determinism: no clock, no hash map, no counter. Two calls on one plan
    // return the same answer, which is what lets a report and a decision agree.
    let plan = cyclic_plan();
    let first = assess(&plan, &Capacity::new(1));
    let second = assess(&plan, &Capacity::new(1));
    assert_eq!(first, second);

    let (busy, _, _) = plan_with_dependency();
    assert_eq!(
        assess(&busy, &Capacity::new(0)),
        assess(&busy, &Capacity::new(0))
    );
}

#[test]
fn stuck_state_ignores_items_that_are_closed() {
    // A closed item is not work that remains, so it is never a reason. The
    // control: closing the only open item leaves nothing to report.
    let mut plan = crate::support::plan();
    let id = create(&mut plan, work(1, "the item that was withdrawn"));
    accepted(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: id,
            close: Close::Cancelled,
        },
        &catalog(),
    );
    assert_eq!(assess(&plan, &Capacity::new(1)), Progress::Complete);
    assert_eq!(item_of(&plan, id).state, ItemState::Closed);
}
