//! The transition table, the actor check and supersession.
//!
//! Every row of the `INDEX.md` diagram is a test here, and so is every edge it
//! does not have. The actor check is the other half: `SPEC.md` section 10 says
//! only the Plan agent mutates content and only the Orchestrator drives a
//! transition, and a store that let either do both would make the table a
//! suggestion.
//!
//! # Who the actor is
//!
//! The actor of a transition command is the role that **records** it, not the
//! role that proposed it. `SPEC.md` gives the implementer and the reviewer
//! "propose only": a report and a finding are proposals, and the Orchestrator is
//! what turns one into a state change. So `Command::Report` is applied by the
//! Orchestrator, and applying it as the implementer is
//! [`replen_base::replen_plan::Refusal::ActorNotPermitted`] - which is what
//! `actor_check_refuses_an_implementer_and_a_reviewer_driving_a_transition`
//! pins down.

use replen_base::replen_core::{ItemId, WORKSPACE_MARKER};
use replen_base::replen_plan::{
    Block, BranchName, Close, Command, CommitSha, Finding, Gate, ItemChange, ItemState, Operation,
    Outcome, Plan, Readiness, Refusal, Role, Trigger, Verdict, WorkItem, WorktreePath,
};

use crate::support::{
    accepted, block_in, branch, catalog, exclusive, id_text, item, item_of, lane, load, parse,
    plan, refused, sha, work,
};

/// A plan holding one accepted, well-formed item, and the item's id.
fn plan_with_one() -> (Plan, ItemId) {
    let mut plan = plan();
    let id = item(1);
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(1, "the only item"),
        },
        &catalog(),
    );
    (plan, id)
}

/// Start an item as the orchestrator and return the change.
fn start(plan: &mut Plan, id: ItemId) -> ItemChange {
    accepted(
        plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    )
}

/// Report a commit as the orchestrator.
fn report(plan: &mut Plan, id: ItemId, commit: &str) {
    accepted(
        plan,
        Command::Report {
            actor: Role::Orchestrator,
            item: id,
            commit: sha(commit),
        },
        &catalog(),
    );
}

/// Record a passing verdict as the orchestrator.
fn pass(plan: &mut Plan, id: ItemId) {
    accepted(
        plan,
        Command::Verdict {
            actor: Role::Orchestrator,
            item: id,
            verdict: Verdict::Pass,
        },
        &catalog(),
    );
}

/// Walk one item from open to closed as done.
fn drive_to_done(plan: &mut Plan, id: ItemId) {
    start(plan, id);
    report(plan, id, "abcdef0");
    pass(plan, id);
    accepted(
        plan,
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        &catalog(),
    );
}

#[test]
fn start_moves_open_to_in_progress_and_takes_the_lane() {
    let (mut plan, id) = plan_with_one();
    assert_eq!(plan.readiness(id), Ok(Readiness::Ready));

    let change = start(&mut plan, id);
    assert_eq!(change.from_state(), Some(ItemState::Open));
    assert_eq!(change.to_state(), ItemState::InProgress);
    assert_eq!(change.trigger, Trigger::Start);
    assert_eq!(change.actor, Role::Orchestrator);

    let item = item_of(&plan, id);
    assert_eq!(item.worktree, Some(lane("A6.2")));
    assert_eq!(item.branch, Some(branch("ai/dev-A6.2")));
    assert_eq!(item.attempts, 1);
    // The change is the event: the actor, the item before and the item after.
    let Some(before) = &change.before else {
        panic!("a start has a before");
    };
    assert!(before.worktree.is_none());
    assert!(change.after.worktree.is_some());
    assert!(change.is_transition());
}

#[test]
fn report_moves_in_progress_to_in_review_with_the_commit() {
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    let change = accepted(
        &mut plan,
        Command::Report {
            actor: Role::Orchestrator,
            item: id,
            commit: sha("abcdef0"),
        },
        &catalog(),
    );
    assert_eq!(change.to_state(), ItemState::InReview);
    let item = item_of(&plan, id);
    assert_eq!(item.commit, Some(sha("abcdef0")));
    assert_eq!(item.verdict, None);
    // The lane is still held: the worktree is not released until the item
    // closes, because a failing review sends the same implementer back to it.
    assert!(item.worktree.is_some());
}

#[test]
fn a_report_of_a_block_reopens_the_item() {
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    accepted(
        &mut plan,
        Command::Block {
            actor: Role::Orchestrator,
            item: id,
            reason: String::from("the dependency landed a different API"),
        },
        &catalog(),
    );
    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::Open);
    assert!(item.worktree.is_none());
    assert!(item.branch.is_none());
    assert!(item.blocked_by.is_some());
    // And the derived readiness says why, rather than a stored flag.
    let readiness = match plan.readiness(id) {
        Ok(readiness) => readiness,
        Err(refusal) => panic!("the item should be known: {refusal}"),
    };
    assert!(readiness.block().is_some(), "got {readiness}");
}

#[test]
fn a_failing_verdict_returns_the_item_to_progress_with_findings() {
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    report(&mut plan, id, "abcdef0");

    let finding = parse(
        Finding::blocking("the acceptance command was not run"),
        "a finding",
    );
    accepted(
        &mut plan,
        Command::Fail {
            actor: Role::Orchestrator,
            item: id,
            findings: vec![finding.clone()],
        },
        &catalog(),
    );

    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::InProgress);
    assert_eq!(item.findings, vec![finding]);
    // The commit under review is cleared: the next report is a new frozen sha.
    assert_eq!(item.commit, None);
    assert_eq!(item.verdict, None);
}

#[test]
fn a_failing_verdict_with_nothing_blocking_is_refused() {
    // Otherwise a reviewer could reopen an item with an advisory nit and no
    // instruction at all.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    report(&mut plan, id, "abcdef0");

    let advisory = parse(Finding::advisory("a wording nit"), "a finding");
    let refusal = refused(
        &mut plan,
        Command::Fail {
            actor: Role::Orchestrator,
            item: id,
            findings: vec![advisory],
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "no-blocking-finding");
    assert_eq!(item_of(&plan, id).state, ItemState::InReview);
}

#[test]
fn merge_requires_a_pass_and_a_green_gate() {
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    report(&mut plan, id, "abcdef0");

    // No verdict yet.
    let refusal = refused(
        &mut plan,
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "not-passed");

    pass(&mut plan, id);

    // A pass with a red gate is still refused: a merge is not done until the
    // tree is green.
    let refusal = refused(
        &mut plan,
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Red,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "gate-not-green");
    assert_eq!(item_of(&plan, id).state, ItemState::InReview);

    let change = accepted(
        &mut plan,
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        &catalog(),
    );
    assert_eq!(change.to_state(), ItemState::Closed);
    let item = item_of(&plan, id);
    assert_eq!(item.outcome, Some(Outcome::Done));
    // The reviewed sha is never overwritten by the merge.
    assert_eq!(item.commit, Some(sha("abcdef0")));
    assert_eq!(item.merge_commit, Some(sha("abcdef1")));
    assert!(item.worktree.is_none());
    assert!(plan.validate(&catalog()).is_empty());
}

#[test]
fn a_verdict_does_not_move_the_item() {
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    report(&mut plan, id, "abcdef0");
    pass(&mut plan, id);
    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::InReview);
    assert_eq!(item.verdict, Some(Verdict::Pass));
    // A pass does not satisfy dependents: only a closed item does.
    assert_eq!(
        plan.readiness(id),
        Ok(Readiness::NotOpen {
            state: ItemState::InReview
        })
    );
}

#[test]
fn a_cancelled_close_keeps_the_item_and_records_the_outcome() {
    let (mut plan, id) = plan_with_one();
    accepted(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: id,
            close: Close::Cancelled,
        },
        &catalog(),
    );
    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::Closed);
    assert_eq!(item.outcome, Some(Outcome::Cancelled));
    assert!(item.superseded_by.is_none());
}

#[test]
fn supersession_keeps_the_old_item_with_a_link() {
    // The replacement exists first, so the link points at something.
    let mut plan = plan();
    for n in [1, 2] {
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item: work(n, "a version of the item"),
            },
            &catalog(),
        );
    }

    let change = accepted(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: item(1),
            close: Close::Superseded { by: item(2) },
        },
        &catalog(),
    );

    let old = item_of(&plan, item(1));
    assert_eq!(old.state, ItemState::Closed);
    assert_eq!(old.outcome, Some(Outcome::Superseded));
    assert_eq!(old.superseded_by, Some(item(2)));
    // History is kept in full: the body the item had before the close is in the
    // change, and the item is still in the plan.
    let Some(before) = &change.before else {
        panic!("a close has a before");
    };
    assert_eq!(before.state, ItemState::Open);
    assert_eq!(plan.len(), 2);
    assert!(plan.validate(&catalog()).is_empty());
}

#[test]
fn a_supersession_link_must_point_at_a_real_other_item() {
    // Both halves through the store, not only through a document: an unknown
    // replacement and a self-link are each refused by validation, so nothing is
    // deleted and nothing points nowhere.
    let (mut plan, id) = plan_with_one();
    let refusal = refused(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: id,
            close: Close::Superseded { by: item(9) },
        },
        &catalog(),
    );
    let violations = crate::support::violations_of(&refusal);
    assert!(
        violations.has_code("superseded-by-unknown"),
        "got {violations}"
    );

    let refusal = refused(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: id,
            close: Close::Superseded { by: id },
        },
        &catalog(),
    );
    let violations = crate::support::violations_of(&refusal);
    assert!(violations.has_code("self-supersession"), "got {violations}");
    // And the item is untouched by both refusals.
    assert_eq!(item_of(&plan, id).state, ItemState::Open);
}

#[test]
fn a_superseded_dependency_blocks_its_dependents() {
    // Silently unblocking them would ship work whose premise was withdrawn.
    let mut plan = plan();
    for n in [1, 2, 3] {
        let item = if n == 2 {
            work(n, "waits on the first").with_deps([item(1)])
        } else {
            work(n, "the item")
        };
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item,
            },
            &catalog(),
        );
    }
    accepted(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: item(1),
            close: Close::Superseded { by: item(3) },
        },
        &catalog(),
    );

    let readiness = match plan.readiness(item(2)) {
        Ok(readiness) => readiness,
        Err(refusal) => panic!("the dependent is known: {refusal}"),
    };
    match readiness.block() {
        Some(Block::WithdrawnDependency {
            item: dependency,
            outcome,
        }) => {
            assert_eq!(*dependency, item(1));
            assert_eq!(*outcome, Outcome::Superseded);
        }
        other => panic!("expected a withdrawn dependency, got {other:?}"),
    }
    assert!(!plan.ready_set().contains(&item(2)));
}

#[test]
fn a_cancelled_dependency_blocks_its_dependents() {
    let mut plan = plan();
    for n in [1, 2] {
        let item = if n == 2 {
            work(n, "waits on the first").with_deps([item(1)])
        } else {
            work(n, "the item")
        };
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item,
            },
            &catalog(),
        );
    }
    accepted(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: item(1),
            close: Close::Cancelled,
        },
        &catalog(),
    );

    let readiness = match plan.readiness(item(2)) {
        Ok(readiness) => readiness,
        Err(refusal) => panic!("the dependent is known: {refusal}"),
    };
    assert!(
        matches!(
            readiness.block(),
            Some(Block::WithdrawnDependency {
                outcome: Outcome::Cancelled,
                ..
            })
        ),
        "got {readiness}"
    );
}

#[test]
fn a_done_dependency_unblocks_its_dependents() {
    // The control for the two tests above: readiness is derived, so it changes
    // when the dependency closes and needs no stored flag to change with it.
    let mut plan = plan();
    for n in [1, 2] {
        let item = if n == 2 {
            work(n, "waits on the first").with_deps([item(1)])
        } else {
            work(n, "the item")
        };
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item,
            },
            &catalog(),
        );
    }
    assert!(!plan.ready_set().contains(&item(2)));

    drive_to_done(&mut plan, item(1));

    assert_eq!(plan.readiness(item(2)), Ok(Readiness::Ready));
    assert!(plan.ready_set().contains(&item(2)));
}

#[test]
fn an_illegal_transition_is_a_typed_refusal() {
    let (mut plan, id) = plan_with_one();
    // Start twice: the second one does not begin from open.
    start(&mut plan, id);
    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
    match refusal {
        Refusal::IllegalTransition { from, trigger, .. } => {
            assert_eq!(from, ItemState::InProgress);
            assert_eq!(trigger, Trigger::Start);
        }
        other => panic!("expected an illegal transition, got {other}"),
    }
}

#[test]
fn a_merge_from_open_is_a_typed_refusal() {
    let (mut plan, id) = plan_with_one();
    let refusal = refused(
        &mut plan,
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
}

#[test]
fn a_report_from_open_is_a_typed_refusal() {
    let (mut plan, id) = plan_with_one();
    let refusal = refused(
        &mut plan,
        Command::Report {
            actor: Role::Orchestrator,
            item: id,
            commit: sha("abcdef0"),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
}

#[test]
fn a_close_from_closed_is_a_typed_refusal() {
    let (mut plan, id) = plan_with_one();
    accepted(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: id,
            close: Close::Cancelled,
        },
        &catalog(),
    );
    let refusal = refused(
        &mut plan,
        Command::Close {
            actor: Role::Human,
            item: id,
            close: Close::Cancelled,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
}

#[test]
fn actor_check_refuses_the_plan_agent_driving_a_transition() {
    // The Plan agent owns the content and deliberately cannot move an item: a
    // plan that could start its own items would be scheduling itself.
    let (mut plan, id) = plan_with_one();
    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Plan,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "actor-not-permitted");
    match refusal {
        Refusal::ActorNotPermitted {
            actor, operation, ..
        } => {
            assert_eq!(actor, Role::Plan);
            assert_eq!(operation, Operation::DriveTransition);
        }
        other => panic!("expected an actor refusal, got {other}"),
    }
    // And nothing happened.
    assert_eq!(item_of(&plan, id).state, ItemState::Open);
}

#[test]
fn actor_check_refuses_the_orchestrator_mutating_content() {
    let (mut plan, _) = plan_with_one();
    let mut revised = work(1, "rewritten by the wrong role");
    revised.title = String::from("a title the orchestrator invented");
    let refusal = refused(
        &mut plan,
        Command::Revise {
            actor: Role::Orchestrator,
            item: revised,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "actor-not-permitted");
    match refusal {
        Refusal::ActorNotPermitted { operation, .. } => {
            assert_eq!(operation, Operation::MutateContent);
        }
        other => panic!("expected an actor refusal, got {other}"),
    }
}

#[test]
fn actor_check_refuses_an_implementer_and_a_reviewer_driving_a_transition() {
    // Both may propose; neither may mutate. A report and a finding are
    // proposals, and the orchestrator records them.
    let (mut plan, id) = plan_with_one();
    for actor in [Role::Implementer, Role::Reviewer] {
        let refusal = refused(
            &mut plan,
            Command::Start {
                actor,
                item: id,
                worktree: lane("A6.2"),
                branch: branch("ai/dev-A6.2"),
                unblock: None,
            },
            &catalog(),
        );
        assert_eq!(refusal.code(), "actor-not-permitted", "for {actor}");
    }
    // And neither may rewrite the content.
    for actor in [Role::Implementer, Role::Reviewer] {
        let refusal = refused(
            &mut plan,
            Command::Revise {
                actor,
                item: work(1, "rewritten by the wrong role"),
            },
            &catalog(),
        );
        assert_eq!(refusal.code(), "actor-not-permitted", "for {actor}");
    }
}

#[test]
fn an_implementers_report_is_a_proposal_the_orchestrator_records() {
    // `SPEC.md`: the implementer proposes only. So the report command carries
    // the orchestrator as its actor, and the implementer's own attempt is a
    // refusal rather than a quiet success.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    let refusal = refused(
        &mut plan,
        Command::Report {
            actor: Role::Implementer,
            item: id,
            commit: sha("abcdef0"),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "actor-not-permitted");
    assert_eq!(item_of(&plan, id).state, ItemState::InProgress);

    report(&mut plan, id, "abcdef0");
    assert_eq!(item_of(&plan, id).state, ItemState::InReview);
}

#[test]
fn a_content_edit_may_not_change_a_position_field() {
    // A `Revise` carries a whole item, so this is where "change the title" and
    // "change the state" are told apart.
    let (mut plan, id) = plan_with_one();
    let mut revised = item_of(&plan, id).clone();
    revised.title = String::from("a better title");
    revised.state = ItemState::InProgress;
    let refusal = refused(
        &mut plan,
        Command::Revise {
            actor: Role::Plan,
            item: revised,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "content-changes-state");
    match refusal {
        Refusal::ContentChangesState { field, .. } => assert_eq!(field, "state"),
        other => panic!("expected a content refusal, got {other}"),
    }
}

#[test]
fn a_content_edit_may_not_change_the_lane_or_the_attempt_count() {
    // Every position field is refused, not only the state: a lane is the
    // orchestrator's to give and take, and the attempt count is its ledger.
    let (mut plan, id) = plan_with_one();
    for (field, mutate) in [
        ("worktree", 0u8),
        ("branch", 1),
        ("attempts", 2),
        ("blocked_by", 3),
        ("outcome", 4),
        ("commit", 5),
        ("merge_commit", 6),
        ("verdict", 7),
        ("superseded_by", 8),
        ("findings", 9),
    ] {
        let mut revised = item_of(&plan, id).clone();
        match mutate {
            0 => revised.worktree = Some(lane("elsewhere")),
            1 => revised.branch = Some(branch("ai/dev-elsewhere")),
            2 => revised.attempts = 2,
            3 => revised.blocked_by = Some(String::from("a note")),
            4 => revised.outcome = Some(Outcome::Cancelled),
            5 => revised.commit = Some(sha("abcdef0")),
            6 => revised.merge_commit = Some(sha("abcdef1")),
            7 => revised.verdict = Some(Verdict::Pass),
            8 => revised.superseded_by = Some(item(2)),
            _ => revised.findings = vec![parse(Finding::blocking("x"), "a finding")],
        }
        let refusal = refused(
            &mut plan,
            Command::Revise {
                actor: Role::Plan,
                item: revised,
            },
            &catalog(),
        );
        assert_eq!(refusal.code(), "content-changes-state", "for {field}");
        match refusal {
            Refusal::ContentChangesState { field: named, .. } => {
                assert_eq!(named, field, "the wrong field was named");
            }
            other => panic!("expected a content refusal, got {other}"),
        }
    }
}

#[test]
fn the_plan_agent_may_raise_the_attempt_ceiling() {
    // The ceiling is a declaration about how much rework the item is worth, so
    // it is content; the count is the orchestrator's ledger and is not.
    let (mut plan, id) = plan_with_one();
    let mut revised = item_of(&plan, id).clone();
    revised.max_attempts = 5;
    accepted(
        &mut plan,
        Command::Revise {
            actor: Role::Plan,
            item: revised,
        },
        &catalog(),
    );
    assert_eq!(item_of(&plan, id).max_attempts, 5);
}

#[test]
fn a_content_edit_that_leaves_the_position_alone_is_accepted() {
    let (mut plan, id) = plan_with_one();
    let mut revised = item_of(&plan, id).clone();
    revised.title = String::from("a better title");
    revised.description = String::from("and a description");
    let change = accepted(
        &mut plan,
        Command::Revise {
            actor: Role::Plan,
            item: revised.clone(),
        },
        &catalog(),
    );
    assert_eq!(change.trigger, Trigger::Revise);
    assert_eq!(change.from_state(), Some(change.to_state()));
    assert!(!change.is_transition());
    assert_eq!(plan.get(id), Some(&revised));
}

#[test]
fn the_human_may_do_both() {
    let (mut plan, id) = plan_with_one();
    let mut revised = item_of(&plan, id).clone();
    revised.title = String::from("the owner's wording");
    accepted(
        &mut plan,
        Command::Revise {
            actor: Role::Human,
            item: revised,
        },
        &catalog(),
    );
    start(&mut plan, id);
    assert_eq!(item_of(&plan, id).state, ItemState::InProgress);
}

#[test]
fn every_change_names_its_actor_and_both_sides() {
    // The event is the change, and it carries enough to rebuild the item: the
    // whole item before and the whole item after, not a patch.
    let (mut plan, id) = plan_with_one();
    let change = start(&mut plan, id);
    assert_eq!(change.actor, Role::Orchestrator);
    assert_eq!(change.plan, plan.id());
    assert_eq!(change.item, id);
    let Some(before) = &change.before else {
        panic!("a start has a before");
    };
    assert!(before.worktree.is_none());
    assert!(change.after.worktree.is_some());
    assert_ne!(before, &change.after);
}

#[test]
fn an_unknown_item_is_a_typed_refusal() {
    let (mut plan, _) = plan_with_one();
    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: item(9),
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "unknown-item");
}

#[test]
fn a_blank_block_reason_is_refused() {
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    let refusal = refused(
        &mut plan,
        Command::Block {
            actor: Role::Orchestrator,
            item: id,
            reason: String::from("   "),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "blank-block-reason");
}

#[test]
fn a_refused_command_leaves_the_plan_exactly_as_it_was() {
    // The property that makes the store usable: validation runs on the state a
    // command would produce, and a refusal writes nothing.
    let (mut plan, id) = plan_with_one();
    let before = plan.clone();
    let _refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Plan,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );
    assert_eq!(plan, before);
}

#[test]
fn readiness_of_an_unknown_item_is_a_typed_refusal() {
    let (plan, _) = plan_with_one();
    assert_eq!(
        plan.readiness(item(9)).err().map(|refusal| refusal.code()),
        Some("unknown-item")
    );
}

#[test]
fn the_whole_diagram_runs_end_to_end() {
    // One item through every edge the diagram has: open, in progress, review,
    // a failing verdict, review again, a pass, closed as done. The point is
    // that no intermediate state fails validation, which is what a stale field
    // would break.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    report(&mut plan, id, "abcdef0");
    assert!(plan.validate(&catalog()).is_empty(), "in review");

    accepted(
        &mut plan,
        Command::Fail {
            actor: Role::Orchestrator,
            item: id,
            findings: vec![parse(Finding::blocking("rework it"), "a finding")],
        },
        &catalog(),
    );
    assert!(plan.validate(&catalog()).is_empty(), "reopened");

    report(&mut plan, id, "abcdef2");
    pass(&mut plan, id);
    accepted(
        &mut plan,
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef3"),
            gate: Gate::Green,
        },
        &catalog(),
    );
    assert!(plan.validate(&catalog()).is_empty(), "closed");
    assert_eq!(
        plan.readiness(id),
        Ok(Readiness::NotOpen {
            state: ItemState::Closed
        })
    );
}

#[test]
fn the_lane_types_are_the_ones_the_board_uses() {
    // Small assertions on the two shapes, so a change to either is a test
    // failure rather than a surprise in a coordinator command.
    let path: WorktreePath = lane("A6.2");
    let name: BranchName = branch("ai/dev-A6.2");
    let commit: CommitSha = sha("abcdef0");
    assert_eq!(path.as_str(), format!("{WORKSPACE_MARKER}/worktrees/A6.2"));
    assert_eq!(name.as_str(), "ai/dev-A6.2");
    assert_eq!(commit.to_string(), "abcdef0");
    assert_eq!(exclusive("Cargo.toml").as_str(), "Cargo.toml");
    let _: WorkItem = work(1, "a title");
}

/// A plan of two items where the second waits on the first, which is open.
///
/// The dependent is a well-formed item whose only obstacle is the graph, so a
/// refusal about it can only be about readiness.
fn plan_with_open_dependency() -> (Plan, ItemId) {
    let mut plan = plan();
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(1, "the dependency"),
        },
        &catalog(),
    );
    let dependent = work(2, "waits on the first").with_deps([item(1)]);
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: dependent,
        },
        &catalog(),
    );
    (plan, item(2))
}

#[test]
fn a_start_on_an_item_with_an_open_dependency_is_refused() {
    // The transition table answers "may a start begin from this state", and the
    // answer for an open item is yes. Readiness answers a different question -
    // "is there anything to start" - and the store used to ask only the first,
    // so a start dispatched work the plan had already said cannot run. This is
    // the `open` -> `in-progress` row's own condition: "when readiness says
    // yes".
    let (mut plan, id) = plan_with_open_dependency();
    assert_eq!(
        plan.readiness(id),
        Ok(Readiness::Blocked {
            reason: Block::OpenDependency { item: item(1) }
        })
    );

    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "not-ready");
    match refusal {
        Refusal::NotReady { reason, .. } => {
            assert_eq!(reason, Block::OpenDependency { item: item(1) });
        }
        other => panic!("expected a readiness refusal, got {other}"),
    }
    // And nothing happened: the item is still open, holds no lane and has not
    // spent an attempt.
    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::Open);
    assert!(item.worktree.is_none());
    assert_eq!(item.attempts, 0);
}

#[test]
fn a_start_on_an_item_with_a_live_block_is_refused_and_keeps_the_note() {
    // The other shape: nothing is wrong with the graph, and a person has said
    // why the item cannot go. A start that erased the note would dispatch it
    // and destroy the only record of why it had been stopped.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    accepted(
        &mut plan,
        Command::Block {
            actor: Role::Orchestrator,
            item: id,
            reason: String::from("the owner has not chosen a licence"),
        },
        &catalog(),
    );
    let note = item_of(&plan, id).blocked_by.clone();
    assert_eq!(note.as_deref(), Some("the owner has not chosen a licence"));

    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "not-ready");
    match refusal {
        Refusal::NotReady { reason, .. } => {
            assert_eq!(
                reason,
                Block::Declared {
                    reason: String::from("the owner has not chosen a licence")
                }
            );
        }
        other => panic!("expected a readiness refusal, got {other}"),
    }
    // The note is exactly where it was, and the lane is still free.
    let item = item_of(&plan, id);
    assert_eq!(item.blocked_by, note);
    assert_eq!(item.state, ItemState::Open);
    assert!(item.worktree.is_none());
    assert_eq!(item.attempts, 1, "the first start's attempt, and no more");
}

#[test]
fn a_start_on_a_closed_item_is_an_illegal_transition() {
    // The `Start` row's upper bound. `open` is the only state a start begins
    // from: a closed item has no work left to take a lane for, and a table
    // widened to `[open, closed]` would reopen it by starting it.
    let (mut plan, id) = plan_with_one();
    drive_to_done(&mut plan, id);
    assert_eq!(item_of(&plan, id).state, ItemState::Closed);

    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: None,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
    match refusal {
        Refusal::IllegalTransition { from, trigger, .. } => {
            assert_eq!(from, ItemState::Closed);
            assert_eq!(trigger, Trigger::Start);
        }
        other => panic!("expected an illegal transition, got {other}"),
    }
    assert_eq!(item_of(&plan, id).state, ItemState::Closed);
}

#[test]
fn a_second_report_from_review_is_an_illegal_transition() {
    // The `Report | Block` row's upper bound. A report from `in-review` would
    // overwrite the reviewed sha and clear the passing verdict: the review that
    // happened would be replaced by one that did not, and the merge would then
    // land a commit nobody reviewed.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    report(&mut plan, id, "abcdef0");
    pass(&mut plan, id);
    let reviewed = item_of(&plan, id).clone();
    assert_eq!(reviewed.commit, Some(sha("abcdef0")));
    assert_eq!(reviewed.verdict, Some(Verdict::Pass));

    let refusal = refused(
        &mut plan,
        Command::Report {
            actor: Role::Orchestrator,
            item: id,
            commit: sha("fedcba9"),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
    match refusal {
        Refusal::IllegalTransition { from, trigger, .. } => {
            assert_eq!(from, ItemState::InReview);
            assert_eq!(trigger, Trigger::Report);
        }
        other => panic!("expected an illegal transition, got {other}"),
    }
    // The reviewed sha and the verdict are exactly as the review left them.
    assert_eq!(item_of(&plan, id), &reviewed);
}

#[test]
fn a_block_report_from_review_is_an_illegal_transition() {
    // The same row's other half. A block from `in-review` would send reviewed
    // work back to `open` while the reviewed commit is still frozen, which is
    // two contradictory facts: the work is done and it has not started.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    report(&mut plan, id, "abcdef0");

    let refusal = refused(
        &mut plan,
        Command::Block {
            actor: Role::Orchestrator,
            item: id,
            reason: String::from("the dependency landed a different API"),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
    assert_eq!(item_of(&plan, id).state, ItemState::InReview);
}

#[test]
fn a_failing_verdict_from_in_progress_is_an_illegal_transition() {
    // The `Verdict | Fail | Merge` row's lower bound. A `Fail` from
    // `in-progress` is a review of a commit that was never frozen: the item
    // would take findings about work nobody reported, and the finding would sit
    // on an item whose next report overwrites it.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    let finding = parse(Finding::blocking("rework it"), "a finding");

    let refusal = refused(
        &mut plan,
        Command::Fail {
            actor: Role::Orchestrator,
            item: id,
            findings: vec![finding],
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "illegal-transition");
    match refusal {
        Refusal::IllegalTransition { from, trigger, .. } => {
            assert_eq!(from, ItemState::InProgress);
            assert_eq!(trigger, Trigger::Fail);
        }
        other => panic!("expected an illegal transition, got {other}"),
    }
    assert_eq!(item_of(&plan, id).state, ItemState::InProgress);
    assert_eq!(item_of(&plan, id).findings, [] as [Finding; 0]);
}

#[test]
fn a_create_may_not_arrive_in_progress() {
    // A create carries a whole item, so at the type level "a new item" and "a
    // new item that already holds a lane" are one shape. The Plan agent may
    // not give an item a lane - that is the orchestrator's half - and a create
    // that did would be the content role writing a position field.
    let mut plan = plan();
    let mut item = work(1, "already started");
    item.state = ItemState::InProgress;
    item.worktree = Some(lane("A6.2"));
    item.branch = Some(branch("ai/dev-A6.2"));
    item.attempts = 1;

    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "create-writes-position");
    match refusal {
        Refusal::CreateWritesPosition { field, .. } => assert_eq!(field, "state"),
        other => panic!("expected a create refusal, got {other}"),
    }
    assert!(plan.is_empty());
}

#[test]
fn a_create_may_not_arrive_closed_as_done() {
    // The reviewer's probe: a Plan-role create of an item that is already
    // closed as done, with a reviewed commit and a merge commit, used to be
    // accepted, and the merge that followed was accepted too. That is a merge
    // of a review that never happened, driven by the role that may not drive a
    // transition at all. Now the create is refused, so the item is not in the
    // plan and the merge has nothing to land.
    let mut plan = plan();
    let mut created = work(1, "closed before it existed");
    created.state = ItemState::Closed;
    created.outcome = Some(Outcome::Done);
    created.commit = Some(sha("abcdef0"));
    created.merge_commit = Some(sha("abcdef1"));

    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: created,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "create-writes-position");
    match refusal {
        Refusal::CreateWritesPosition { field, .. } => assert_eq!(field, "state"),
        other => panic!("expected a create refusal, got {other}"),
    }

    // And the follow-up the probe relied on is now an unknown item: the merge
    // is not merely refused for its gate or its verdict, there is nothing to
    // merge.
    let refusal = refused(
        &mut plan,
        Command::Merge {
            actor: Role::Coordinator,
            item: item(1),
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "unknown-item");
    assert!(plan.is_empty());
}

#[test]
fn a_create_may_not_arrive_with_a_ledger_or_a_finding() {
    // Every position field, not only the state: the ledger, the block note,
    // the verdict, the findings and the supersession link are all the
    // orchestrator's, and a create that carried one would be fabricating the
    // history a transition was supposed to record.
    let mut plan = plan();
    for (field, mutate) in [
        ("worktree", 0u8),
        ("branch", 1),
        ("blocked_by", 2),
        ("verdict", 3),
        ("outcome", 4),
        ("commit", 5),
        ("merge_commit", 6),
        ("findings", 7),
        ("attempts", 8),
        ("superseded_by", 9),
    ] {
        let mut created = work(1, "arrives with a position");
        match mutate {
            0 => created.worktree = Some(lane("A6.2")),
            1 => created.branch = Some(branch("ai/dev-A6.2")),
            2 => created.blocked_by = Some(String::from("a note")),
            3 => created.verdict = Some(Verdict::Pass),
            4 => created.outcome = Some(Outcome::Cancelled),
            5 => created.commit = Some(sha("abcdef0")),
            6 => created.merge_commit = Some(sha("abcdef1")),
            7 => created.findings = vec![parse(Finding::blocking("x"), "a finding")],
            8 => created.attempts = 1,
            _ => created.superseded_by = Some(item(2)),
        }
        let refusal = refused(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item: created,
            },
            &catalog(),
        );
        assert_eq!(refusal.code(), "create-writes-position", "for {field}");
        match refusal {
            Refusal::CreateWritesPosition { field: named, .. } => {
                assert_eq!(named, field, "the wrong field was named");
            }
            other => panic!("expected a create refusal, got {other}"),
        }
    }
    assert!(plan.is_empty());
}

#[test]
fn a_create_that_sets_only_content_is_accepted() {
    // The control: the guard refuses the position half and nothing else, so a
    // create that declares content - including the fields a fresh item starts
    // empty - is still accepted.
    let mut plan = plan();
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(2, "the dependency"),
        },
        &catalog(),
    );
    let item = work(1, "a fresh item").with_deps([item(2)]).with_reserve(5);
    let change = accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    assert!(change.before.is_none());
    assert_eq!(change.to_state(), ItemState::Open);
    assert_eq!(plan.len(), 2);
}

#[test]
fn an_unrecorded_outcome_on_a_closed_dependency_blocks_the_dependent() {
    // A dependency that is closed and does not say how cannot be counted as
    // done: `done` is the only outcome that satisfies a dependent, and a
    // missing outcome is not `done`. The document is the only route, because
    // the store refuses to close an item without an outcome - which is why the
    // `from_toml_str` path is where this shape arrives.
    let text = format!(
        "{}{}",
        block_in(1, "closed", ""),
        block_in(2, "open", &format!("deps = [\"{}\"]", id_text(1))),
    );
    let plan = load(&text);
    // The document itself is incoherent, and says so.
    assert!(
        plan.validate(&catalog()).has_code("closed-without-outcome"),
        "the fixture should be the incoherent one"
    );

    // And readiness refuses to guess: the dependent is blocked by the missing
    // outcome rather than silently unblocked by the closed state.
    assert_eq!(
        plan.readiness(item(2)),
        Ok(Readiness::Blocked {
            reason: Block::UnrecordedOutcome { item: item(1) }
        })
    );
    assert!(!plan.ready_set().contains(&item(2)));
}

#[test]
fn a_start_that_names_the_block_it_lifts_is_accepted() {
    // The other half of the rule above, and the reason it is not a blanket
    // refusal: a blocked item has no route back otherwise. `start` refuses it,
    // `report` needs it in-progress, and a `Revise` may not write the note. The
    // coordinator's answer is to say the obstacle is gone - `dispatch.py start
    // --unblock` - and the store records the same claim by requiring the start
    // to name the note it lifts.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    accepted(
        &mut plan,
        Command::Block {
            actor: Role::Orchestrator,
            item: id,
            reason: String::from("the dependency landed a different API"),
        },
        &catalog(),
    );

    let change = accepted(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: Some(String::from("the dependency landed a different API")),
        },
        &catalog(),
    );
    assert_eq!(change.from_state(), Some(ItemState::Open));
    assert_eq!(change.to_state(), ItemState::InProgress);
    let item = item_of(&plan, id);
    assert!(item.blocked_by.is_none(), "the note it lifted is gone");
    assert_eq!(item.attempts, 2, "a re-dispatch is a second attempt");
}

#[test]
fn a_start_that_names_a_different_block_is_refused() {
    // Naming *a* note is not naming *the* note. A start that lifted a block by
    // quoting something else would erase a reason nobody had read, which is the
    // defect this pair of tests exists to close.
    let (mut plan, id) = plan_with_one();
    start(&mut plan, id);
    accepted(
        &mut plan,
        Command::Block {
            actor: Role::Orchestrator,
            item: id,
            reason: String::from("the owner has not chosen a licence"),
        },
        &catalog(),
    );

    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: Some(String::from("the gate was red")),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "not-ready");
    assert_eq!(
        item_of(&plan, id).blocked_by.as_deref(),
        Some("the owner has not chosen a licence")
    );
}

#[test]
fn a_start_cannot_lift_a_dependency_block() {
    // The lift is only for a *declared* block. A start cannot repair the graph:
    // an open dependency, a withdrawn one and an unrecorded outcome all refuse
    // however the caller phrases the claim, because there is no note to name.
    let (mut plan, id) = plan_with_open_dependency();
    let refusal = refused(
        &mut plan,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.2"),
            branch: branch("ai/dev-A6.2"),
            unblock: Some(String::from("waiting on item_00000000000000000000000001")),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "not-ready");
    match refusal {
        Refusal::NotReady { reason, .. } => {
            assert_eq!(reason, Block::OpenDependency { item: item(1) });
        }
        other => panic!("expected a readiness refusal, got {other}"),
    }
    assert_eq!(item_of(&plan, id).state, ItemState::Open);
}
