//! The Plan agent's surface: what it can do, what it can only ask for, and what
//! it cannot reach at all.
//!
//! The three properties this file exists to pin down are the review checklist of
//! A6.3:
//!
//! 1. no tool changes an item's state - [`tools_no_call_changes_an_items_state`]
//!    walks every mutating tool and every change it returns;
//! 2. `cancel` and `supersede` express intent and close nothing -
//!    [`tools_cancel_expresses_intent_and_closes_nothing`] and
//!    [`tools_supersede_creates_the_replacement_and_asks_for_the_close`];
//! 3. a refusal is a typed code with a sentence that says what to do -
//!    [`tools_every_refusal_is_actionable`].
//!
//! The transitions the surface cannot drive are driven here directly through
//! [`replen_base::replen_plan::Plan::apply`], under the Orchestrator, because that is the only
//! way they happen and a test that used the tools to reach `in-progress` would be
//! testing something that does not exist.

use replen_base::replen_core::{ItemId, PlanId};
use replen_base::replen_plan::{
    Adjustment, BlockKind, Board, Close, Command, Creator, Filter, Gate, ItemChange, Plan, Refusal,
    Role, Standing, Trigger, WorkItem, authority,
};

use crate::support::{
    accepted, block, board, branch, catalog, document, draft, glob, id_text, item, lane, parse,
    plan_id, refused, revision, sha, skill, tools, work,
};

/// Apply a command to whichever plan on the board holds its item.
///
/// The tool surface has no way to do this, which is the point: this helper is
/// the Orchestrator's door, not the Plan agent's.
fn drive(
    board: &mut Board,
    command: Command,
    skills: &dyn replen_base::replen_plan::SkillCatalog,
) -> ItemChange {
    let id = command.item();
    let Some(plan) = board.values_mut().find(|plan| plan.get(id).is_some()) else {
        panic!("{id} is not on the board");
    };
    accepted(plan, command, skills)
}

/// Put an item on the board through the store, for the fixtures the surface
/// cannot build: an item with a declared block, say.
///
/// The block is reached the only way it happens - a start, then a block report -
/// because a create may not arrive with a position field already written:
/// [`Command::Create`] carries a whole item, and a `blocked_by` on one would be
/// the Plan agent writing the orchestrator's half.
fn seed(
    board: &mut Board,
    item: WorkItem,
    reason: &str,
    skills: &dyn replen_base::replen_plan::SkillCatalog,
) {
    let id = item.id;
    let plan_id = item.plan;
    let Some(plan) = board.get_mut(&plan_id) else {
        panic!("{plan_id} is not on the board");
    };
    accepted(
        plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        skills,
    );
    drive(
        board,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.3"),
            branch: branch("ai/dev-A6.3"),
            unblock: None,
        },
        skills,
    );
    drive(
        board,
        Command::Block {
            actor: Role::Orchestrator,
            item: id,
            reason: String::from(reason),
        },
        skills,
    );
}

/// Drive an item to `closed` as `done`, the only way it happens.
fn to_done(board: &mut Board, id: ItemId, skills: &dyn replen_base::replen_plan::SkillCatalog) {
    drive(
        board,
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.3"),
            branch: branch("ai/dev-A6.3"),
            unblock: None,
        },
        skills,
    );
    drive(
        board,
        Command::Report {
            actor: Role::Orchestrator,
            item: id,
            commit: sha("abcdef0"),
        },
        skills,
    );
    drive(
        board,
        Command::Verdict {
            actor: Role::Orchestrator,
            item: id,
            verdict: replen_base::replen_plan::Verdict::Pass,
        },
        skills,
    );
    drive(
        board,
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
        skills,
    );
}

/// The item a tool created, or a panic naming the refusal.
fn created(
    board: &mut Board,
    drafted: replen_base::replen_plan::Draft,
    skills: &dyn replen_base::replen_plan::SkillCatalog,
) -> ItemId {
    let mut surface = tools(board, skills);
    match surface.create(drafted) {
        Ok(change) => change.after.id,
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
}

/// A second plan, for the tests that need the `plan` filter to be a real
/// question rather than a tautology.
fn other_plan() -> Plan {
    Plan::new(
        parse(PlanId::parse("plan_0000000000000000000000000b"), "plan b"),
        parse(replen_base::replen_plan::PlanName::parse("m7"), "m7"),
        100,
    )
}

#[test]
fn tools_create_returns_the_item_with_its_id() {
    let skills = catalog();
    let mut board = board();
    let change = {
        let mut surface = tools(&mut board, &skills);
        match surface.create(draft(1, "the first item")) {
            Ok(change) => change,
            Err(refusal) => panic!("the create should have been accepted: {refusal}"),
        }
    };

    assert!(change.before.is_none(), "a creation has no before");
    assert_eq!(change.after.id, item(1));
    assert_eq!(change.after.creator, Some(Creator::Plan));
    assert_eq!(change.actor, Role::Plan);
    assert_eq!(change.trigger, Trigger::Create);
    let plan = board.get(&plan_id());
    assert!(
        plan.is_some_and(|plan| plan.len() == 1 && plan.get(item(1)).is_some()),
        "the item is in the plan the draft named"
    );
}

#[test]
fn tools_create_keeps_an_identifier_the_caller_has() {
    // An import keeps its own identity: the identifier came from wherever the
    // item was imported from, and minting a new one would break the link.
    let skills = catalog();
    let mut board = board();
    let drafted = draft(7, "an imported item").with_id(item(7));
    let mut surface = tools(&mut board, &skills);
    let change = match surface.create(drafted) {
        Ok(change) => change,
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    };
    assert_eq!(change.after.id, item(7));
}

#[test]
fn tools_create_runs_full_validation() {
    let skills = catalog();
    let mut board = board();
    // A draft with a title and nothing else: no acceptance, no scope, no model
    // criterion. All three are violations, and the surface reports all three.
    let bare = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::Plan,
        replen_base::replen_plan::Revision::new("a title and no brief"),
    );
    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.create(bare) {
        Ok(change) => panic!("the create should have been refused: {change:?}"),
        Err(refusal) => refusal,
    };

    assert_eq!(refusal.code(), "invalid");
    let Some(violations) = refusal.violations() else {
        panic!("the refusal carries no violations: {refusal}");
    };
    for code in ["empty-acceptance", "empty-scope", "no-model-criteria"] {
        assert!(
            violations.has_code(code),
            "expected `{code}`, got {violations}"
        );
    }
    assert!(
        board.get(&plan_id()).is_some_and(Plan::is_empty),
        "a refused create writes nothing"
    );
}

#[test]
fn tools_an_item_without_a_creator_is_refused() {
    // The store's own answer, with the surface out of the way: the creator has
    // no default, so an item that never says is refused rather than guessed at.
    let skills = catalog();
    let mut plan = replen_base::replen_plan::Plan::new(
        plan_id(),
        parse(replen_base::replen_plan::PlanName::parse("m6"), "m6"),
        100,
    );
    let anonymous = WorkItem::new(item(1), plan_id(), "no provenance")
        .with_acceptance(["cargo test -p replen-plan --locked"])
        .with_scope([glob("crates/replen-plan/**")])
        .with_criteria([replen_base::replen_plan::ModelCriterion::Role]);
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: anonymous,
        },
        &skills,
    );
    assert_eq!(refusal.code(), "invalid");
    assert!(
        refusal.to_string().contains("no-creator"),
        "the refusal does not name the missing creator: {refusal}"
    );
    assert!(
        refusal.to_string().contains("no default"),
        "the refusal does not say there is no default: {refusal}"
    );
}

#[test]
fn tools_a_draft_cannot_be_built_without_a_creator() {
    // Compile-time: `Draft::new` and `Draft::of` both take the creator as an
    // argument and `Draft` has no `Default`, so "the caller forgot" is not a
    // program that builds. This test states the property; the compiler is what
    // enforces it.
    let drafted =
        replen_base::replen_plan::Draft::new(plan_id(), Creator::User, "the owner's item");
    assert_eq!(drafted.creator, Creator::User);
    assert_eq!(drafted.id, None, "the surface mints an identifier");
}

#[test]
fn tools_create_in_an_unknown_plan_is_refused() {
    let skills = catalog();
    let mut board = board();
    let stray = replen_base::replen_plan::Draft::of(
        parse(PlanId::parse("plan_0000000000000000000000000b"), "plan b"),
        Creator::Plan,
        revision(1, "an item for a plan nobody holds"),
    );
    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.create(stray) {
        Ok(change) => panic!("the create should have been refused: {change:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "unknown-plan");
    assert!(
        refusal
            .to_string()
            .contains("plan_0000000000000000000000000b"),
        "the refusal does not name the plan: {refusal}"
    );
}

#[test]
fn tools_a_duplicate_identifier_is_refused() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "the first item"), &skills);
    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.create(draft(1, "the same identifier again")) {
        Ok(change) => panic!("the create should have been refused: {change:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "duplicate-item");
    assert!(
        refusal.to_string().contains(&id_text(1)),
        "the refusal does not name the item: {refusal}"
    );
}

#[test]
fn tools_update_changes_content_and_leaves_the_position() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "the first title"), &skills);
    drive(
        &mut board,
        Command::Start {
            actor: Role::Orchestrator,
            item: item(1),
            worktree: lane("A6.3"),
            branch: branch("ai/dev-A6.3"),
            unblock: None,
        },
        &skills,
    );

    let changed = revision(1, "a better title")
        .with_description("the paragraph the implementer reads")
        .with_skills([skill("graph-validation")]);
    let change = {
        let mut surface = tools(&mut board, &skills);
        match surface.update(item(1), changed) {
            Ok(change) => change,
            Err(refusal) => panic!("the update should have been accepted: {refusal}"),
        }
    };

    assert_eq!(change.after.title, "a better title");
    assert_eq!(
        change.after.description,
        "the paragraph the implementer reads"
    );
    assert_eq!(
        change.after.state,
        replen_base::replen_plan::ItemState::InProgress
    );
    assert!(
        change.after.worktree.is_some(),
        "the update left the lane alone"
    );
    assert_eq!(change.after.attempts, 1, "the ledger is the store's");
    assert_eq!(change.actor, Role::Plan);
}

#[test]
fn tools_update_of_an_unknown_item_is_refused() {
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.update(item(9), revision(9, "nowhere")) {
        Ok(change) => panic!("the update should have been refused: {change:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "unknown-item");
    assert!(refusal.to_string().contains(&id_text(9)), "{refusal}");
}

#[test]
fn tools_revision_cannot_change_the_creator() {
    // `Revision` has no creator field, so the surface cannot express this. The
    // store refuses it anyway, which is the second wall: a `Revise` carrying a
    // different creator is a rewrite of the human gate.
    let skills = catalog();
    let mut plan = replen_base::replen_plan::Plan::new(
        plan_id(),
        parse(replen_base::replen_plan::PlanName::parse("m6"), "m6"),
        100,
    );
    let original = work(1, "the first item");
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: original.clone(),
        },
        &skills,
    );
    let mut rewritten = original;
    rewritten.creator = Some(Creator::User);
    let refusal = refused(
        &mut plan,
        Command::Revise {
            actor: Role::Plan,
            item: rewritten,
        },
        &skills,
    );
    assert_eq!(refusal.code(), "creator-revised");
    assert!(
        refusal.to_string().contains("creator"),
        "the refusal does not name the field: {refusal}"
    );
}

#[test]
fn tools_cancel_expresses_intent_and_closes_nothing() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "an item nobody wants"), &skills);
    let before = board.clone();

    let intent = {
        let surface = tools(&mut board, &skills);
        match surface.cancel(item(1)) {
            Ok(intent) => intent,
            Err(refusal) => panic!("the cancel should have been accepted: {refusal}"),
        }
    };

    assert_eq!(intent.item, item(1));
    assert_eq!(intent.plan, plan_id());
    assert_eq!(intent.close, Close::Cancelled);
    assert_eq!(intent.actor, Role::Plan);
    assert_eq!(board, before, "a cancel changes nothing at all");
}

#[test]
fn tools_cancel_of_a_closed_item_is_refused() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "already finished"), &skills);
    to_done(&mut board, item(1), &skills);

    let surface = tools(&mut board, &skills);
    let refusal = match surface.cancel(item(1)) {
        Ok(intent) => panic!("the cancel should have been refused: {intent:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "illegal-transition");
    assert!(
        refusal.to_string().contains("closed"),
        "the refusal does not say where the item is: {refusal}"
    );
}

#[test]
fn tools_cancel_names_a_user_created_item_as_the_owners() {
    // The gap this item closes: the orchestrator reads the creator from the item
    // rather than being told, and the intent carries the item so the answer is
    // one lookup away.
    let skills = catalog();
    let mut board = board();
    let drafted = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::User,
        revision(1, "the owner's idea"),
    )
    .with_id(item(1));
    created(&mut board, drafted, &skills);

    let surface = tools(&mut board, &skills);
    let intent = match surface.cancel(item(1)) {
        Ok(intent) => intent,
        Err(refusal) => panic!("the cancel should have been accepted: {refusal}"),
    };
    let shown = match surface.show(intent.item) {
        Ok(shown) => shown,
        Err(refusal) => panic!("the item is on the board: {refusal}"),
    };
    assert_eq!(shown.item.creator, Some(Creator::User));
    assert!(
        shown
            .item
            .creator
            .is_some_and(Creator::needs_owner_to_cancel),
        "the owner has to answer before this is withdrawn"
    );
    assert!(
        !Creator::Plan.needs_owner_to_cancel(),
        "the plan's own items are the plan's to withdraw"
    );
}

#[test]
fn tools_supersede_creates_the_replacement_and_asks_for_the_close() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "the first attempt"), &skills);

    let supersede = {
        let mut surface = tools(&mut board, &skills);
        match surface.supersede(item(1), draft(2, "the rewrite")) {
            Ok(supersede) => supersede,
            Err(refusal) => panic!("the supersede should have been accepted: {refusal}"),
        }
    };

    assert_eq!(supersede.created.after.id, item(2));
    assert_eq!(
        supersede.intent.close,
        Close::Superseded { by: item(2) },
        "the intent names the replacement"
    );
    assert_eq!(supersede.intent.item, item(1));
    let plan = board.get(&plan_id());
    assert!(
        plan.is_some_and(|plan| plan
            .get(item(1))
            .is_some_and(|old| old.state == replen_base::replen_plan::ItemState::Open
                && old.superseded_by.is_none())),
        "the old item is still open and unlinked: the close is the Orchestrator's"
    );

    // And when the Orchestrator agrees, the link lands.
    drive(
        &mut board,
        Command::Close {
            actor: Role::Orchestrator,
            item: supersede.intent.item,
            close: supersede.intent.close,
        },
        &skills,
    );
    let plan = board.get(&plan_id());
    assert!(
        plan.is_some_and(|plan| plan
            .get(item(1))
            .is_some_and(|old| old.superseded_by == Some(item(2))
                && old.outcome == Some(replen_base::replen_plan::Outcome::Superseded))),
        "the close the orchestrator drove did not record the link"
    );
}

#[test]
fn tools_supersede_refuses_a_replacement_in_another_plan() {
    let skills = catalog();
    let mut board = board();
    board.insert(other_plan().id(), other_plan());
    created(&mut board, draft(1, "the first attempt"), &skills);

    let stray = replen_base::replen_plan::Draft::of(
        parse(PlanId::parse("plan_0000000000000000000000000b"), "plan b"),
        Creator::Plan,
        revision(2, "a replacement in the wrong milestone"),
    );
    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.supersede(item(1), stray) {
        Ok(supersede) => panic!("the supersede should have been refused: {supersede:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "item-moved-between-plans");
}

#[test]
fn tools_supersede_of_an_item_whose_plan_is_not_on_the_board_is_refused() {
    // The old answer: `supersede`'s `# Errors` did not promise `UnknownPlan`,
    // because the replacement's plan is the replaced item's plan, which the
    // board was said to hold. The new answer: a board is not validated when it
    // is constructed, so `Plan::from_toml_str` can load a plan holding an item
    // whose `plan` field names another plan, and `Tools::new` checks nothing;
    // the create then looks that name up and refuses.
    let text = document(&block(1, "")).replace(
        "plan = \"plan_0000000000000000000000000a\"\n\
         creator",
        "plan = \"plan_0000000000000000000000000b\"\n\
         creator",
    );
    let plan = match Plan::from_toml_str(&text) {
        Ok(plan) => plan,
        Err(error) => panic!("the document should parse: {error}"),
    };
    let mut board = Board::new();
    board.insert(plan.id(), plan);
    let elsewhere = parse(PlanId::parse("plan_0000000000000000000000000b"), "plan b");
    let replacement =
        replen_base::replen_plan::Draft::of(elsewhere, Creator::Plan, revision(2, "the rewrite"))
            .with_id(item(2));
    let skills = catalog();
    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.supersede(item(1), replacement) {
        Ok(supersede) => panic!("the supersede should have been refused: {supersede:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal, Refusal::UnknownPlan { plan: elsewhere });
    assert_eq!(refusal.code(), "unknown-plan");
    assert!(
        refusal.to_string().contains("add it"),
        "the refusal does not say what to do: {refusal}"
    );
}

#[test]
fn tools_supersede_of_a_closed_item_is_refused() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "already finished"), &skills);
    to_done(&mut board, item(1), &skills);

    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.supersede(item(1), draft(2, "too late")) {
        Ok(supersede) => panic!("the supersede should have been refused: {supersede:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "illegal-transition");
}

#[test]
fn tools_no_call_changes_an_items_state() {
    // The review checklist's first line, walked rather than asserted in prose.
    // Every mutating tool runs, and every change it returns is checked: none of
    // them moves an item, and none of them is a transition trigger.
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "one"), &skills);
    created(&mut board, draft(2, "two"), &skills);
    let states_before: Vec<_> = board
        .values()
        .flat_map(|plan| plan.items().map(|item| (item.id, item.state)))
        .collect();

    let mut changes: Vec<ItemChange> = Vec::new();
    {
        let mut surface = tools(&mut board, &skills);
        changes.push(match surface.create(draft(3, "three")) {
            Ok(change) => change,
            Err(refusal) => panic!("the create should have been accepted: {refusal}"),
        });
        changes.push(
            match surface.update(item(1), revision(1, "one, reworded")) {
                Ok(change) => change,
                Err(refusal) => panic!("the update should have been accepted: {refusal}"),
            },
        );
        changes.push(
            match surface.estimate(
                item(2),
                Adjustment::new(1, "the plan under-counts the second item").ok(),
            ) {
                Ok(estimated) => estimated.change,
                Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
            },
        );
        let superseded = match surface.supersede(item(3), draft(4, "three, rewritten")) {
            Ok(supersede) => supersede,
            Err(refusal) => panic!("the supersede should have been accepted: {refusal}"),
        };
        changes.push(superseded.created);
        // `cancel` returns an intent and no change: it cannot be a transition
        // because it cannot write.
        match surface.cancel(item(1)) {
            Ok(intent) => assert_eq!(intent.actor, Role::Plan),
            Err(refusal) => panic!("the cancel should have been accepted: {refusal}"),
        }
    }

    for change in &changes {
        assert!(
            !change.is_transition(),
            "{} moved {} from {:?} to {}",
            change.trigger,
            change.item,
            change.from_state(),
            change.to_state()
        );
        assert!(
            !change.trigger.is_transition(),
            "{} is a transition trigger",
            change.trigger
        );
        if let Some(before) = &change.before {
            assert_eq!(
                before.state, change.after.state,
                "{} changed the state of {}",
                change.trigger, change.item
            );
        }
    }

    for (id, state) in states_before {
        let now = board
            .values()
            .find_map(|plan| plan.get(id))
            .map(|item| item.state);
        assert_eq!(now, Some(state), "{id} moved");
    }
    // And the two triggers the surface can produce are exactly the content pair.
    for trigger in [Trigger::Create, Trigger::Revise] {
        assert!(!trigger.is_transition(), "{trigger} moves an item");
    }
}

#[test]
fn tools_actor_check_every_call_names_the_plan_agent() {
    // The `actor_check` half of the evidence: the surface is the Plan agent's,
    // every change it makes is recorded under that role, and the store's own
    // check agrees that the role may not drive a transition.
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "one"), &skills);

    let mut surface = tools(&mut board, &skills);
    let change = match surface.update(item(1), revision(1, "one, reworded")) {
        Ok(change) => change,
        Err(refusal) => panic!("the update should have been accepted: {refusal}"),
    };
    assert_eq!(change.actor, Role::Plan);
    assert!(authority(
        change.actor,
        replen_base::replen_plan::Operation::MutateContent
    ));
    assert!(
        !authority(
            change.actor,
            replen_base::replen_plan::Operation::DriveTransition
        ),
        "the Plan agent may not drive a transition"
    );

    let listing = surface.list(&Filter::default());
    assert_eq!(listing.actor, Role::Plan);
    let shown = match surface.show(item(1)) {
        Ok(shown) => shown,
        Err(refusal) => panic!("the item is on the board: {refusal}"),
    };
    assert_eq!(shown.actor, Role::Plan);
    let intent = match surface.cancel(item(1)) {
        Ok(intent) => intent,
        Err(refusal) => panic!("the cancel should have been accepted: {refusal}"),
    };
    assert_eq!(intent.actor, Role::Plan);
}

#[test]
fn tools_list_filters_by_state() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "open"), &skills);
    created(&mut board, draft(2, "also open"), &skills);
    drive(
        &mut board,
        Command::Start {
            actor: Role::Orchestrator,
            item: item(2),
            worktree: lane("A6.3"),
            branch: branch("ai/dev-A6.3"),
            unblock: None,
        },
        &skills,
    );

    let surface = tools(&mut board, &skills);
    let open = surface.list(&Filter {
        state: Some(replen_base::replen_plan::ItemState::Open),
        ..Filter::default()
    });
    assert_eq!(open.ids(), vec![item(1)]);
    let in_progress = surface.list(&Filter {
        state: Some(replen_base::replen_plan::ItemState::InProgress),
        ..Filter::default()
    });
    assert_eq!(in_progress.ids(), vec![item(2)]);
    assert_eq!(surface.list(&Filter::default()).len(), 2);
}

#[test]
fn tools_list_filters_by_plan() {
    let skills = catalog();
    let mut board = board();
    let other = other_plan();
    let other_id = other.id();
    board.insert(other_id, other);
    created(&mut board, draft(1, "in m6"), &skills);
    let elsewhere =
        replen_base::replen_plan::Draft::of(other_id, Creator::Plan, revision(2, "in m7"))
            .with_id(item(2));
    created(&mut board, elsewhere, &skills);

    let surface = tools(&mut board, &skills);
    let here = surface.list(&Filter {
        plan: Some(plan_id()),
        ..Filter::default()
    });
    assert_eq!(here.ids(), vec![item(1)]);
    let there = surface.list(&Filter {
        plan: Some(other_id),
        ..Filter::default()
    });
    assert_eq!(there.ids(), vec![item(2)]);
    let nowhere = surface.list(&Filter {
        plan: Some(parse(
            PlanId::parse("plan_0000000000000000000000000c"),
            "plan c",
        )),
        ..Filter::default()
    });
    assert!(
        nowhere.is_empty(),
        "a plan the surface does not hold selects nothing"
    );
}

#[test]
fn tools_list_filters_by_readiness() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "the dependency"), &skills);
    let dependent = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::Plan,
        revision(2, "the dependent").with_deps([item(1)]),
    )
    .with_id(item(2));
    created(&mut board, dependent, &skills);

    let surface = tools(&mut board, &skills);
    let ready = surface.list(&Filter {
        standing: Some(Standing::Ready),
        ..Filter::default()
    });
    assert_eq!(ready.ids(), vec![item(1)]);
    let waiting = surface.list(&Filter {
        standing: Some(Standing::NotReady),
        ..Filter::default()
    });
    assert_eq!(waiting.ids(), vec![item(2)]);
}

#[test]
fn tools_list_filters_by_block_kind() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "the dependency"), &skills);
    let dependent = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::Plan,
        revision(2, "the dependent").with_deps([item(1)]),
    )
    .with_id(item(2));
    created(&mut board, dependent, &skills);
    // An item whose block is a note rather than a dependency. The surface has no
    // field for `blocked_by` - it is not content the Plan agent writes - so the
    // fixture is seeded through the store, by a start and a block report.
    seed(
        &mut board,
        work(3, "waiting on a decision"),
        "the owner has not chosen a licence",
        &skills,
    );

    let surface = tools(&mut board, &skills);
    let on_a_dependency = surface.list(&Filter {
        block: Some(BlockKind::OpenDependency),
        ..Filter::default()
    });
    assert_eq!(on_a_dependency.ids(), vec![item(2)]);
    let on_a_note = surface.list(&Filter {
        block: Some(BlockKind::Declared),
        ..Filter::default()
    });
    assert_eq!(on_a_note.ids(), vec![item(3)]);
    let none = surface.list(&Filter {
        block: Some(BlockKind::WithdrawnDependency),
        ..Filter::default()
    });
    assert!(none.is_empty());
}

#[test]
fn tools_list_computes_readiness_at_call_time() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "the dependency"), &skills);
    let dependent = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::Plan,
        revision(2, "the dependent").with_deps([item(1)]),
    )
    .with_id(item(2));
    created(&mut board, dependent, &skills);

    let before = {
        let surface = tools(&mut board, &skills);
        surface.list(&Filter {
            standing: Some(Standing::Ready),
            ..Filter::default()
        })
    };
    assert_eq!(before.ids(), vec![item(1)], "the dependent is not ready");

    // Nothing about the dependent changed: only its dependency closed. A stored
    // readiness would still say blocked.
    to_done(&mut board, item(1), &skills);

    let after = {
        let surface = tools(&mut board, &skills);
        surface.list(&Filter {
            standing: Some(Standing::Ready),
            ..Filter::default()
        })
    };
    assert_eq!(
        after.ids(),
        vec![item(2)],
        "readiness is derived on every call"
    );
}

#[test]
fn tools_show_explains_why_an_item_is_blocked() {
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "the dependency"), &skills);
    let dependent = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::Plan,
        revision(2, "the dependent").with_deps([item(1)]),
    )
    .with_id(item(2));
    created(&mut board, dependent, &skills);

    let surface = tools(&mut board, &skills);
    let shown = match surface.show(item(2)) {
        Ok(shown) => shown,
        Err(refusal) => panic!("the item is on the board: {refusal}"),
    };
    assert_eq!(
        shown
            .readiness
            .block()
            .map(replen_base::replen_plan::Block::kind),
        Some(BlockKind::OpenDependency),
        "the block is the dependency, not a note"
    );
    assert!(
        shown.why().contains("blocked") && shown.why().contains(&id_text(1)),
        "the answer does not say what it waits on: {}",
        shown.why()
    );

    let ready = match surface.show(item(1)) {
        Ok(shown) => shown,
        Err(refusal) => panic!("the item is on the board: {refusal}"),
    };
    assert!(ready.readiness.is_ready());
    assert!(ready.why().contains("ready"), "{}", ready.why());
}

#[test]
fn tools_show_of_an_unknown_item_is_refused() {
    let skills = catalog();
    let mut board = board();
    let surface = tools(&mut board, &skills);
    let refusal = match surface.show(item(9)) {
        Ok(shown) => panic!("the show should have been refused: {shown:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "unknown-item");
    assert!(refusal.to_string().contains(&id_text(9)), "{refusal}");
}

#[test]
fn tools_every_refusal_is_actionable() {
    // The checklist's third line. Each refusal names what is wrong and what to
    // do about it, because a plan agent repairs by reading the sentence. The
    // surface can reach six variants - the four the store shares with every
    // caller, plus the two identity ones - and each is pinned here, not only
    // the three an early version of this test walked.
    let skills = catalog();
    let mut board = board();
    created(&mut board, draft(1, "one"), &skills);
    created(&mut board, draft(2, "already finished"), &skills);
    to_done(&mut board, item(2), &skills);

    let mut surface = tools(&mut board, &skills);
    let unknown_item = match surface.update(item(9), revision(9, "nowhere")) {
        Ok(change) => panic!("the update should have been refused: {change:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(unknown_item.code(), "unknown-item");
    assert!(
        unknown_item.to_string().contains("not in the plan"),
        "{unknown_item}"
    );

    let unknown_skill = match surface.update(
        item(1),
        revision(1, "one").with_skills([skill("no-such-skill")]),
    ) {
        Ok(change) => panic!("the update should have been refused: {change:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(unknown_skill.code(), "invalid");
    assert!(
        unknown_skill.to_string().contains("no-such-skill"),
        "the refusal does not name the skill: {unknown_skill}"
    );
    assert!(
        unknown_skill.to_string().contains("unknown-skill"),
        "the refusal does not name the check: {unknown_skill}"
    );

    let unknown_plan = {
        let stray = replen_base::replen_plan::Draft::of(
            parse(PlanId::parse("plan_0000000000000000000000000b"), "plan b"),
            Creator::Plan,
            revision(3, "somewhere else"),
        );
        match surface.create(stray) {
            Ok(change) => panic!("the create should have been refused: {change:?}"),
            Err(refusal) => refusal,
        }
    };
    assert_eq!(unknown_plan.code(), "unknown-plan");
    assert!(
        unknown_plan.to_string().contains("add it"),
        "the refusal does not say what to do: {unknown_plan}"
    );

    // A create colliding with an identifier the plan already holds: the repair
    // is to revise that item or to choose another identifier, and the sentence
    // has to name the item so the caller knows which.
    let duplicate = match surface.create(draft(1, "one again")) {
        Ok(change) => panic!("the create should have been refused: {change:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(duplicate.code(), "duplicate-item");
    assert!(
        duplicate.to_string().contains(&id_text(1)) && duplicate.to_string().contains("already"),
        "the refusal does not name the item it collides with: {duplicate}"
    );

    // A cancel of an item that has already closed: the repair is that the
    // transition does not apply, and the sentence names both the state it is in
    // and the states the trigger does apply to.
    let closed = match surface.cancel(item(2)) {
        Ok(intent) => panic!("the cancel should have been refused: {intent:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(closed.code(), "illegal-transition");
    assert!(
        closed.to_string().contains("closed"),
        "the refusal does not name the state: {closed}"
    );

    // A replacement drafted into another plan: the repair is to write the item
    // where it belongs, and the sentence names both plans.
    let moved = {
        let elsewhere = parse(PlanId::parse("plan_0000000000000000000000000b"), "plan b");
        let replacement =
            replen_base::replen_plan::Draft::of(elsewhere, Creator::Plan, revision(4, "elsewhere"))
                .with_id(item(4));
        match surface.supersede(item(1), replacement) {
            Ok(supersede) => panic!("the supersede should have been refused: {supersede:?}"),
            Err(refusal) => refusal,
        }
    };
    assert_eq!(moved.code(), "item-moved-between-plans");
    assert!(
        moved.to_string().contains(&plan_id().to_string())
            && moved
                .to_string()
                .contains("plan_0000000000000000000000000b"),
        "the refusal does not name both plans: {moved}"
    );
}
