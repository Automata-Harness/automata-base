//! The transition table: nine rows, every guard, and the pairs it refuses.
//!
//! The table is a claim about the store, so every test here applies the command
//! a row produces through [`replen_base::replen_plan::Plan::apply`] and reads the item
//! afterwards. A row that names a field the store does not write fails a test
//! rather than drifting into a document nobody checks.
//!
//! # What the table adds to the store
//!
//! `replen-plan` answers "is this transition legal from this state". The guards
//! here answer everything else a dispatch needs to know, and each has its own
//! test: a lane, a budget, an attempt ceiling, an actor, a reason, a blocking
//! finding, a passing verdict, a green gate, an owner's approval. A guard that
//! was not tested would be a guard somebody could delete.

use replen_base::replen_orchestrator::{
    Approval, BudgetStanding, Creator, Event, Field, Guard, HumanGate, Row, Situation, Veto, row,
    rows, step,
};
use replen_base::replen_plan::{
    Close, Command, Finding, Gate, ItemState, Plan, Readiness, Role, Trigger, Verdict,
};

use crate::support::{
    Fallible, VerdictState, accepted, blocking, branch, catalog, item_of, lane, parse,
    plan_holding, plan_with, plan_with_dependency, plan_with_exhausted_attempts, sha,
};

/// The event a row is about, with a payload its guards accept.
fn event_for(trigger: Trigger) -> Event {
    match trigger {
        Trigger::Start => Event::Start {
            worktree: lane("A6.4"),
            branch: branch("replen/dev-A6.4"),
        },
        Trigger::Report => Event::Report {
            commit: sha("abcdef0"),
        },
        Trigger::Verdict => Event::Verdict {
            verdict: Verdict::Pass,
        },
        Trigger::Block => Event::Block {
            reason: String::from("the dependency landed a different API"),
        },
        Trigger::Fail => Event::Fail {
            findings: vec![blocking("the acceptance command was not run")],
        },
        Trigger::Merge => Event::Merge {
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        Trigger::Close => Event::Close {
            close: Close::Cancelled,
        },
        Trigger::Create | Trigger::Revise => {
            panic!("the orchestrator has no event for `{trigger}`: content is the plan agent's")
        }
    }
}

/// The seven events the orchestrator reacts to.
fn every_event() -> Vec<Event> {
    vec![
        event_for(Trigger::Start),
        event_for(Trigger::Report),
        event_for(Trigger::Verdict),
        event_for(Trigger::Block),
        event_for(Trigger::Fail),
        event_for(Trigger::Merge),
        event_for(Trigger::Close),
    ]
}

/// The item a row's walk starts from: its state, holding every field the test
/// expects the row to clear.
///
/// The state is the row's, and the fields are the ones `expected_clears` names,
/// not the ones the row declares. That distinction is the whole point: a
/// fixture built from `Effect::clears` would lose a field the moment a row
/// stopped declaring it, so deleting an entry would delete the probe with it and
/// the walk would keep passing while the claim disappeared. Holding the field
/// independently is what lets the reverse walk see the store clear something the
/// row no longer declares.
fn pre_row(row: &Row) -> (Plan, replen_base::replen_core::ItemId) {
    plan_holding(row.from, expected_clears(row))
}

/// What each row is expected to clear, written down rather than read from the
/// table.
///
/// This is the test's statement of the design, and it is deliberately a second
/// copy of the list the table carries. It decides what the fixture holds, so a
/// row that stops declaring an entry cannot delete the probe with it: the store
/// still clears the field, and the reverse walk reports the change the row no
/// longer declares. The forward walk iterates the table instead, so an entry a
/// row adds is probed against the store too - `is_cleared` requires the field to
/// have held a value and to be empty afterwards.
///
/// A row this test does not know about panics rather than being skipped, so a
/// new row has to say what it clears before it can join the table.
fn expected_clears(row: &Row) -> &'static [Field] {
    match (row.trigger, row.from) {
        (Trigger::Start, ItemState::Open) => &[Field::BlockedBy],
        (Trigger::Report, ItemState::InProgress) => &[Field::Verdict, Field::Findings],
        (Trigger::Verdict, ItemState::InReview) => &[],
        (Trigger::Block, ItemState::InProgress) => {
            &[Field::Worktree, Field::Branch, Field::Findings]
        }
        (Trigger::Fail, ItemState::InReview) => &[Field::Verdict, Field::Commit],
        (Trigger::Merge, ItemState::InReview) => &[Field::Verdict, Field::Worktree, Field::Branch],
        // A close applies from every live state, and the effect is the same from
        // each: every field a live item was using is given back.
        (Trigger::Close, ItemState::Open | ItemState::InProgress | ItemState::InReview) => &[
            Field::Verdict,
            Field::Worktree,
            Field::Branch,
            Field::BlockedBy,
            Field::Findings,
        ],
        (trigger, from) => panic!("the table has a row this test does not know: {trigger}/{from}"),
    }
}

/// The row's command, with the block it lifts named.
///
/// `Event::Start`'s command names no block on purpose: the orchestrator reports
/// a blocked item to the operator rather than dispatching it, and `Guard::Ready`
/// is what stops it. The store still refuses a start over a declared block
/// unless the caller names the note it is lifting - the coordinator's
/// `start --unblock` - so the one row that walks from an item holding a note has
/// the note named here. The assertion is half the point of the function: a
/// `step` that began lifting blocks on its own would fail it.
fn naming_the_block(command: Command, before: &replen_base::replen_plan::WorkItem) -> Command {
    match command {
        Command::Start {
            actor,
            item,
            worktree,
            branch,
            unblock,
        } => {
            assert!(
                unblock.is_none(),
                "`step` named a block to lift: {unblock:?}"
            );
            Command::Start {
                actor,
                item,
                worktree,
                branch,
                unblock: before.blocked_by.clone(),
            }
        }
        other => other,
    }
}

#[test]
fn every_transition_row_agrees_with_the_store() -> Fallible {
    // The property: a row's next state and its effect are the store's, not a
    // second opinion. Deleting a field from `Effect::writes` or `clears`, or
    // naming a state the command does not reach, fails here.
    //
    // The situation is the board on which everything else already holds, which
    // is what this test is not about: each guard has its own test below. For the
    // start row it is also a deliberate lie about readiness, because the fixture
    // holds a block that row clears; the honest board would veto the dispatch
    // before the store saw the command, and that veto is
    // `an_item_that_is_not_ready_is_not_started`'s subject.
    let mut walked = 0usize;
    for row in rows() {
        let (mut plan, id) = pre_row(row);
        let before = item_of(&plan, id).clone();
        let event = event_for(row.trigger);
        let situation = Situation::open(Readiness::Ready);

        let command = step(&before, &event, &situation)?;
        assert_eq!(
            command.trigger(),
            row.trigger,
            "the command for row {}/{} is the wrong trigger",
            row.trigger,
            row.from
        );
        assert_eq!(command.item(), id);

        accepted(&mut plan, naming_the_block(command, &before), &catalog());
        let after = item_of(&plan, id).clone();

        assert_eq!(
            after.state, row.to,
            "row {}/{} left the item in `{}`",
            row.trigger, row.from, after.state
        );
        for field in row.effect.writes() {
            assert!(
                field.is_set(&before, &after),
                "row {}/{} claims to write `{}` and did not",
                row.trigger,
                row.from,
                field.as_str()
            );
        }
        // The fixture holds what `expected_clears` names, but the claims
        // asserted here are the table's: an entry a row adds is probed as well,
        // and `is_cleared` fails unless the store really empties a field that
        // held a value.
        for field in row.effect.clears() {
            assert!(
                field.is_cleared(&before, &after),
                "row {}/{} claims to clear `{}` and the store did not",
                row.trigger,
                row.from,
                field.as_str()
            );
        }
        // And the other direction: a field the store changed that the row does
        // not declare is a row that has fallen behind the store. Without this,
        // a row could lose a field from `writes` and every test above would
        // still pass.
        for field in Field::ALL {
            let declared =
                row.effect.writes().contains(field) || row.effect.clears().contains(field);
            assert!(
                declared || !field.changed(&before, &after),
                "row {}/{} changed `{}` without declaring it",
                row.trigger,
                row.from,
                field.as_str()
            );
        }
        assert!(
            plan.validate(&catalog()).is_empty(),
            "row {}/{} left a plan that fails validation",
            row.trigger,
            row.from
        );
        walked += 1;
    }
    assert_eq!(walked, rows().len(), "a row was skipped");
    assert_eq!(walked, 9, "the table lost or gained a row");
    Ok(())
}

#[test]
fn every_transition_pair_outside_the_table_is_refused() -> Fallible {
    // 7 events times 4 states is 28 pairs, and the diagram has nine edges. The
    // other nineteen must be refusals that name the trigger and the state, not
    // a command the store would then have to refuse.
    let mut allowed = 0usize;
    let mut refused = 0usize;
    for state in ItemState::ALL {
        for event in every_event() {
            let (plan, id) = plan_with(*state, VerdictState::Passed);
            let item = item_of(&plan, id).clone();
            let situation = Situation::open(Readiness::Ready);
            match step(&item, &event, &situation) {
                Ok(command) => {
                    assert_eq!(command.item(), id);
                    assert!(
                        row(event.trigger(), *state).is_ok(),
                        "a pair outside the table produced a command"
                    );
                    allowed += 1;
                }
                Err(veto) => {
                    assert_eq!(
                        veto.code(),
                        "no-such-transition",
                        "for `{state}` and `{}`",
                        event.trigger()
                    );
                    assert!(row(event.trigger(), *state).is_err());
                    assert!(veto.to_string().contains(state.as_str()));
                    refused += 1;
                }
            }
        }
    }
    assert_eq!(allowed, 9);
    assert_eq!(refused, ItemState::ALL.len() * 7 - 9);
    Ok(())
}

#[test]
fn start_takes_the_lane() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let before = item_of(&plan, id).clone();
    let situation = Situation::open(plan.readiness(id)?);
    let event = event_for(Trigger::Start);

    let command = step(&before, &event, &situation)?;
    let change = accepted(&mut plan, command, &catalog());

    assert_eq!(change.from_state(), Some(ItemState::Open));
    assert_eq!(change.to_state(), ItemState::InProgress);
    assert_eq!(change.actor, Role::Orchestrator);
    let item = item_of(&plan, id);
    assert_eq!(item.worktree, Some(lane("A6.4")));
    assert_eq!(item.branch, Some(branch("replen/dev-A6.4")));
    assert_eq!(item.attempts, 1, "the attempt ledger is the start's");
    assert_eq!(item.blocked_by, None);
    Ok(())
}

#[test]
fn report_freezes_the_commit() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::InProgress, VerdictState::Missing);
    let before = item_of(&plan, id).clone();
    let command = step(
        &before,
        &event_for(Trigger::Report),
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, command, &catalog());

    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::InReview);
    assert_eq!(item.commit, Some(sha("abcdef0")));
    assert_eq!(item.verdict, None);
    assert_eq!(item.findings, [] as [replen_base::replen_plan::Finding; 0]);
    // The lane is still held: a failing review sends the same implementer back
    // to the same worktree.
    assert_eq!(item.worktree, Some(lane("A6.4")));
    Ok(())
}

#[test]
fn a_passing_verdict_does_not_close_the_item() -> Fallible {
    // The item is the design's: a pass records the verdict and the item stays
    // in review until the merge, so the moment of closure is the moment the
    // tree went green.
    let (mut plan, id) = plan_with(ItemState::InReview, VerdictState::Missing);
    let before = item_of(&plan, id).clone();
    let command = step(
        &before,
        &event_for(Trigger::Verdict),
        &Situation::open(Readiness::Ready),
    )?;
    let change = accepted(&mut plan, command, &catalog());

    assert_eq!(change.to_state(), ItemState::InReview);
    assert!(!change.is_transition(), "a verdict does not move the item");
    let item = item_of(&plan, id);
    assert_eq!(item.verdict, Some(Verdict::Pass));
    assert_eq!(item.outcome, None);
    assert_eq!(
        plan.readiness(id),
        Ok(Readiness::NotOpen {
            state: ItemState::InReview
        })
    );

    // And the merge is what closes it, which the row table says and the store
    // confirms.
    let before = item.clone();
    let merge = step(
        &before,
        &event_for(Trigger::Merge),
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, merge, &catalog());
    assert_eq!(item_of(&plan, id).state, ItemState::Closed);
    Ok(())
}

#[test]
fn a_block_report_reopens_the_item_with_its_reason() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::InProgress, VerdictState::Missing);
    let before = item_of(&plan, id).clone();
    let reason = "the dependency landed a different API";
    let command = step(
        &before,
        &Event::Block {
            reason: String::from(reason),
        },
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, command, &catalog());

    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::Open);
    assert_eq!(item.blocked_by.as_deref(), Some(reason));
    assert_eq!(item.worktree, None, "the lane is given back");
    assert_eq!(item.branch, None);
    // And the derived readiness says the note is what stops it, not a flag.
    match plan.readiness(id)? {
        Readiness::Blocked { reason: block } => {
            assert_eq!(block.to_string(), reason);
        }
        other => panic!("expected a declared block, got {other}"),
    }
    Ok(())
}

#[test]
fn a_failing_verdict_returns_the_item_with_the_finding() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::InReview, VerdictState::Missing);
    let before = item_of(&plan, id).clone();
    let finding = blocking("the evidence list was not run");
    let command = step(
        &before,
        &Event::Fail {
            findings: vec![finding.clone()],
        },
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, command, &catalog());

    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::InProgress);
    assert_eq!(item.findings, vec![finding]);
    assert_eq!(item.commit, None, "the next report is a new frozen sha");
    assert_eq!(item.verdict, None);
    Ok(())
}

#[test]
fn a_merge_closes_the_item_as_done() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::InReview, VerdictState::Passed);
    let before = item_of(&plan, id).clone();
    let command = step(
        &before,
        &event_for(Trigger::Merge),
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, command, &catalog());

    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::Closed);
    assert_eq!(item.outcome, Some(replen_base::replen_plan::Outcome::Done));
    assert_eq!(item.merge_commit, Some(sha("abcdef1")));
    // The reviewed sha is never overwritten by the merge.
    assert_eq!(item.commit, Some(sha("abcdef0")));
    assert_eq!(item.worktree, None);
    assert_eq!(item.verdict, None);
    Ok(())
}

#[test]
fn a_cancelled_close_records_the_outcome() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let before = item_of(&plan, id).clone();
    let command = step(
        &before,
        &Event::Close {
            close: Close::Cancelled,
        },
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, command, &catalog());

    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::Closed);
    assert_eq!(
        item.outcome,
        Some(replen_base::replen_plan::Outcome::Cancelled)
    );
    assert_eq!(item.superseded_by, None);
    Ok(())
}

#[test]
fn a_superseded_close_keeps_the_link() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let before = item_of(&plan, id).clone();
    // The replacement must exist, so the link points at something.
    let replacement = crate::support::create(&mut plan, crate::support::work(2, "the replacement"));
    let command = step(
        &before,
        &Event::Close {
            close: Close::Superseded { by: replacement },
        },
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, command, &catalog());

    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::Closed);
    assert_eq!(
        item.outcome,
        Some(replen_base::replen_plan::Outcome::Superseded)
    );
    assert_eq!(item.superseded_by, Some(replacement));
    assert_eq!(plan.len(), 2, "nothing is deleted");
    Ok(())
}

#[test]
fn a_close_from_every_live_state_reaches_closed() -> Fallible {
    // Three rows share one trigger, and the table has to hold all three: a
    // close from open, from progress and from review.
    for state in [ItemState::Open, ItemState::InProgress, ItemState::InReview] {
        let (mut plan, id) = plan_with(state, VerdictState::Missing);
        let before = item_of(&plan, id).clone();
        let command = step(
            &before,
            &event_for(Trigger::Close),
            &Situation::open(Readiness::Ready),
        )?;
        accepted(&mut plan, command, &catalog());
        assert_eq!(item_of(&plan, id).state, ItemState::Closed, "from {state}");
        assert_eq!(item_of(&plan, id).worktree, None, "from {state}");
    }
    Ok(())
}

#[test]
fn an_item_that_is_not_ready_is_not_started() -> Fallible {
    let (plan, first, second) = plan_with_dependency();
    let item = item_of(&plan, second).clone();
    let situation = Situation::open(plan.readiness(second)?);
    let veto = match step(&item, &event_for(Trigger::Start), &situation) {
        Ok(command) => panic!("an unready item was started: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "not-ready");
    // And the refusal names the dependency, not only the fact.
    match &veto {
        Veto::NotReady { readiness, .. } => {
            assert_eq!(
                readiness.block().map(ToString::to_string),
                Some(format!("waiting on {first}"))
            );
        }
        other => panic!("expected a readiness refusal, got {other}"),
    }
    Ok(())
}

#[test]
fn an_item_with_no_free_lane_is_not_started() -> Fallible {
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let situation = Situation {
        free_lanes: 0,
        ..Situation::open(Readiness::Ready)
    };
    let veto = match step(&item, &event_for(Trigger::Start), &situation) {
        Ok(command) => panic!("a lane appeared from nowhere: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "no-free-lane");
    Ok(())
}

#[test]
fn an_item_with_no_budget_is_not_started() -> Fallible {
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let situation = Situation {
        budget: BudgetStanding::Exhausted,
        ..Situation::open(Readiness::Ready)
    };
    let veto = match step(&item, &event_for(Trigger::Start), &situation) {
        Ok(command) => panic!("the budget admitted a reservation: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "budget-exhausted");
    Ok(())
}

#[test]
fn an_item_that_used_its_attempts_is_not_started() -> Fallible {
    let (plan, id) = plan_with_exhausted_attempts();
    let item = item_of(&plan, id).clone();
    assert_eq!(item.state, ItemState::Open);
    assert_eq!(item.attempts, item.max_attempts);
    let situation = Situation::open(plan.readiness(id)?);
    let veto = match step(&item, &event_for(Trigger::Start), &situation) {
        Ok(command) => panic!("an item past its ceiling was started: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "attempts-exhausted");
    match veto {
        Veto::AttemptsExhausted { attempts, max, .. } => {
            assert_eq!(attempts, 3);
            assert_eq!(max, 3);
        }
        other => panic!("expected an attempt refusal, got {other}"),
    }
    Ok(())
}

#[test]
fn a_plan_agent_may_not_drive_a_transition() -> Fallible {
    // `SPEC.md` section 10: the plan agent owns the content and cannot move an
    // item. The guard reads `replen_base::replen_plan::authority`, so the two tables cannot
    // disagree.
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let situation = Situation {
        actor: Role::Plan,
        ..Situation::open(Readiness::Ready)
    };
    let veto = match step(&item, &event_for(Trigger::Start), &situation) {
        Ok(command) => panic!("the plan agent moved an item: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "actor-not-permitted");
    Ok(())
}

#[test]
fn every_row_refuses_a_plan_actor() -> Fallible {
    // `SPEC.md` section 10: the plan agent owns the content and cannot move an
    // item, and every row says so by listing `Guard::Authority` first.
    //
    // `the_table_uses_exactly_the_ten_guards` cannot hold that on its own: it
    // dedups the guard names across the table, so one surviving `Authority`
    // satisfies the census however many rows lost theirs. A row that stopped
    // checking authority would still pass it. This walks the rows instead, and a
    // row that stopped checking hands back a command here rather than a refusal.
    let mut refused = 0usize;
    for row in rows() {
        let (plan, id) = pre_row(row);
        let item = item_of(&plan, id).clone();
        let situation = Situation {
            actor: Role::Plan,
            ..Situation::open(Readiness::Ready)
        };
        let veto = match step(&item, &event_for(row.trigger), &situation) {
            Ok(command) => panic!(
                "row {}/{} let the plan agent drive a transition: {command:?}",
                row.trigger, row.from
            ),
            Err(veto) => veto,
        };
        assert_eq!(
            veto.code(),
            "actor-not-permitted",
            "row {}/{} refused a plan actor for another reason",
            row.trigger,
            row.from
        );
        assert_eq!(
            veto.item(),
            Some(id),
            "row {}/{} did not name the item it refused",
            row.trigger,
            row.from
        );
        refused += 1;
    }
    assert_eq!(refused, rows().len(), "a row was skipped");
    Ok(())
}

#[test]
fn a_blank_block_reason_is_refused() -> Fallible {
    let (plan, id) = plan_with(ItemState::InProgress, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let veto = match step(
        &item,
        &Event::Block {
            reason: String::from("   "),
        },
        &Situation::open(Readiness::Ready),
    ) {
        Ok(command) => panic!("a block with no reason was accepted: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "reason-missing");
    Ok(())
}

#[test]
fn a_failure_with_nothing_blocking_is_refused() -> Fallible {
    // Otherwise a reviewer could reopen an item with an advisory nit and no
    // instruction at all.
    let (plan, id) = plan_with(ItemState::InReview, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let advisory = parse(Finding::advisory("a wording nit"), "a finding");
    let veto = match step(
        &item,
        &Event::Fail {
            findings: vec![advisory],
        },
        &Situation::open(Readiness::Ready),
    ) {
        Ok(command) => panic!("an advisory-only failure reopened the item: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "no-blocking-finding");
    Ok(())
}

#[test]
fn a_merge_without_a_pass_is_refused() -> Fallible {
    let (plan, id) = plan_with(ItemState::InReview, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let veto = match step(
        &item,
        &event_for(Trigger::Merge),
        &Situation::open(Readiness::Ready),
    ) {
        Ok(command) => panic!("an unpassed item was merged: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "not-passed");
    Ok(())
}

#[test]
fn a_merge_over_a_red_gate_is_refused() -> Fallible {
    let (plan, id) = plan_with(ItemState::InReview, VerdictState::Passed);
    let item = item_of(&plan, id).clone();
    let veto = match step(
        &item,
        &Event::Merge {
            merge_commit: sha("abcdef1"),
            gate: Gate::Red,
        },
        &Situation::open(Readiness::Ready),
    ) {
        Ok(command) => panic!("a red gate was merged: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "gate-not-green");
    Ok(())
}

#[test]
fn the_policy_refuses_before_the_store_does() -> Fallible {
    // Defence in depth, stated honestly: the policy refuses a red-gate merge
    // with the same code the store would give, so the refusal an operator reads
    // does not depend on which layer caught it. The policy is the earlier of
    // the two, not a replacement for the other.
    let (mut plan, id) = plan_with(ItemState::InReview, VerdictState::Passed);
    let item = item_of(&plan, id).clone();
    let event = Event::Merge {
        merge_commit: sha("abcdef1"),
        gate: Gate::Red,
    };
    let veto = match step(&item, &event, &Situation::open(Readiness::Ready)) {
        Ok(command) => panic!("the policy merged a red gate: {command:?}"),
        Err(veto) => veto,
    };

    let stored =
        crate::support::refused(&mut plan, event.command(id, Role::Orchestrator), &catalog());
    assert_eq!(veto.code(), stored.code());
    Ok(())
}

#[test]
fn cancelling_a_user_created_item_needs_the_owner() -> Fallible {
    let (mut plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let situation = Situation {
        creator: Creator::User,
        ..Situation::open(Readiness::Ready)
    };
    let veto = match step(&item, &event_for(Trigger::Close), &situation) {
        Ok(command) => panic!("a user-created item was cancelled without the owner: {command:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "needs-human");
    assert_eq!(
        veto.item(),
        Some(id),
        "the refusal names the item the gate is about"
    );
    assert_eq!(
        veto.to_string(),
        format!(
            "a person must answer: {}",
            HumanGate::CancelUserCreated { item: id }
        )
    );

    // With the owner's answer the same event proceeds, and the answer is for
    // this gate and this item only.
    let situation = Situation {
        creator: Creator::User,
        approval: Approval::granted(HumanGate::CancelUserCreated { item: id }),
        ..Situation::open(Readiness::Ready)
    };
    let command = step(&item, &event_for(Trigger::Close), &situation)?;
    accepted(&mut plan, command, &catalog());
    assert_eq!(item_of(&plan, id).state, ItemState::Closed);
    Ok(())
}

#[test]
fn a_plan_created_item_may_be_cancelled_without_asking() -> Fallible {
    // The control for the test above: the gate is about authorship, not about
    // closing. A plan-authored item is the plan's to withdraw.
    let (mut plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id).clone();
    let command = step(
        &item,
        &event_for(Trigger::Close),
        &Situation::open(Readiness::Ready),
    )?;
    accepted(&mut plan, command, &catalog());
    assert_eq!(item_of(&plan, id).state, ItemState::Closed);
    Ok(())
}

#[test]
fn the_table_uses_exactly_the_ten_guards() {
    // The census of guards: every guard this crate names appears in a row, and
    // the table uses no other. A guard that was removed from every row would
    // leave a test above asserting a refusal nobody performs, and this test
    // fails instead.
    let mut used: Vec<&'static str> = rows()
        .iter()
        .flat_map(|row| row.guards.iter().map(|guard| guard.as_str()))
        .collect();
    used.sort_unstable();
    used.dedup();

    let mut expected = vec![
        Guard::Authority.as_str(),
        Guard::Ready.as_str(),
        Guard::LaneFree.as_str(),
        Guard::BudgetAdmits.as_str(),
        Guard::AttemptsLeft.as_str(),
        Guard::ReasonGiven.as_str(),
        Guard::BlockingFinding.as_str(),
        Guard::Passed.as_str(),
        Guard::GreenGate.as_str(),
        Guard::MayCancel.as_str(),
    ];
    expected.sort_unstable();
    assert_eq!(used, expected);
}
