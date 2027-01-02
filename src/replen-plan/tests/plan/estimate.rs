//! The estimate: a deterministic baseline, and a bounded adjustment over it.
//!
//! The review checklist's second line is the property here: the baseline and the
//! adjustment are two fields of one value, so a caller can print them apart and a
//! reviewer can see whether a model moved anything at all. The tests walk the
//! rules the baseline documents, the bound on the adjustment, and the floor that
//! keeps a lowered size from leaving an item under-briefed.

use replen_base::replen_core::{ItemId, PlanId};
use replen_base::replen_plan::{
    Adjustment, Baseline, Board, Command, Creator, Effort, Estimate, Filter, Gate,
    MAX_ADJUSTMENT_STEPS, Plan, Role, Size,
};

use crate::support::{
    accepted, board, branch, catalog, draft, glob, id_text, item, lane, parse, plan_id, revision,
    sha, tools, work,
};

/// Drive an item to `closed` as `done` through the store, so the history the
/// baseline reads contains a finished precedent.
fn to_done(board: &mut Board, id: ItemId, skills: &dyn replen_base::replen_plan::SkillCatalog) {
    let commands = [
        Command::Start {
            actor: Role::Orchestrator,
            item: id,
            worktree: lane("A6.3"),
            branch: branch("ai/dev-A6.3"),
            unblock: None,
        },
        Command::Report {
            actor: Role::Orchestrator,
            item: id,
            commit: sha("abcdef0"),
        },
        Command::Verdict {
            actor: Role::Orchestrator,
            item: id,
            verdict: replen_base::replen_plan::Verdict::Pass,
        },
        Command::Merge {
            actor: Role::Coordinator,
            item: id,
            merge_commit: sha("abcdef1"),
            gate: Gate::Green,
        },
    ];
    for command in commands {
        let plan = board
            .values_mut()
            .find(|plan| plan.get(id).is_some())
            .unwrap_or_else(|| panic!("{id} is not on the board"));
        accepted(plan, command, skills);
    }
}

/// Put a finished item on the board with a given shape, as history.
fn precedent(
    board: &mut Board,
    n: u64,
    size: Size,
    effort: Effort,
    scope: &str,
    skills: &dyn replen_base::replen_plan::SkillCatalog,
) {
    let past = work(n, "a precedent")
        .with_size(size)
        .with_effort(effort)
        .with_scope([glob(scope)]);
    let plan = board
        .get_mut(&plan_id())
        .unwrap_or_else(|| panic!("the fixture plan is on the board"));
    accepted(
        plan,
        Command::Create {
            actor: Role::Plan,
            item: past,
        },
        skills,
    );
    to_done(board, item(n), skills);
}

#[test]
fn tools_estimate_records_the_baseline_and_the_adjustment_separately() {
    // The checklist's second line, read off the returned value: two fields, not
    // one number and a comment.
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    match surface.create(draft(1, "one item")) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let adjustment = match Adjustment::new(1, "the plan under-counts the migration") {
        Ok(adjustment) => adjustment,
        Err(error) => panic!("the adjustment should be legal: {error}"),
    };
    let estimated = match surface.estimate(item(1), Some(adjustment)) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };

    // The baseline is what the declared shape implies.
    assert_eq!(estimated.estimate.baseline.scope_globs, 1);
    assert_eq!(estimated.estimate.baseline.dependencies, 0);
    assert_eq!(estimated.estimate.baseline.size, Size::S);
    assert_eq!(estimated.estimate.baseline.effort, Effort::Low);

    // The adjustment is the model's, and it is not folded into the baseline.
    let Some(recorded) = &estimated.estimate.adjustment else {
        panic!("the adjustment was dropped: {:?}", estimated.estimate);
    };
    assert_eq!(recorded.steps(), 1);
    assert_eq!(recorded.reason(), "the plan under-counts the migration");
    assert_eq!(estimated.estimate.steps(), 1);

    // The result is derived from both, and the item carries only the result.
    assert_eq!(estimated.estimate.size(), Size::M);
    assert_eq!(estimated.estimate.effort(), Effort::Medium);
    assert_eq!(estimated.change.after.size, Size::M);
    assert_eq!(estimated.change.after.effort, Effort::Medium);
    assert!(
        !estimated.change.is_transition(),
        "an estimate is content, not a transition"
    );
}

#[test]
fn tools_estimate_without_an_adjustment_is_the_baseline_alone() {
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    match surface.create(draft(1, "one item")) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let estimated = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert!(estimated.estimate.adjustment.is_none());
    assert_eq!(estimated.estimate.steps(), 0);
    assert_eq!(
        estimated.change.after.size,
        estimated.estimate.baseline.size
    );
    assert_eq!(
        estimated.change.after.effort,
        estimated.estimate.baseline.effort
    );
}

#[test]
fn tools_estimate_baseline_is_deterministic() {
    // The same item and the same history, twice: no clock, no model, no
    // randomness, so the answer cannot drift between two calls.
    let skills = catalog();
    let mut board = board();
    precedent(
        &mut board,
        2,
        Size::L,
        Effort::High,
        "crates/replen-plan/**",
        &skills,
    );
    let mut surface = tools(&mut board, &skills);
    match surface.create(draft(1, "one item")) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let first = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated.estimate,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    let second = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated.estimate,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert_eq!(first, second);
}

#[test]
fn tools_estimate_reads_the_scope_size_and_the_dependency_count() {
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    // Three globs is `M`; six dependencies is two rungs of risk.
    let drafted = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::Plan,
        revision(1, "a wide item").with_scope([
            glob("crates/replen-plan/src/a.rs"),
            glob("crates/replen-plan/src/b.rs"),
            glob("crates/replen-plan/src/c.rs"),
        ]),
    )
    .with_id(item(1));
    match surface.create(drafted) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    // Six dependencies, each a closed item, so the plan stays valid.
    for n in 2..=7 {
        match surface.create(draft(n, "a dependency")) {
            Ok(_) => {}
            Err(refusal) => panic!("the create should have been accepted: {refusal}"),
        }
    }
    let with_deps = revision(1, "a wide item")
        .with_scope([
            glob("crates/replen-plan/src/a.rs"),
            glob("crates/replen-plan/src/b.rs"),
            glob("crates/replen-plan/src/c.rs"),
        ])
        .with_deps((2..=7).map(item));
    match surface.update(item(1), with_deps) {
        Ok(_) => {}
        Err(refusal) => panic!("the update should have been accepted: {refusal}"),
    }
    let estimated = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert_eq!(estimated.estimate.baseline.scope_globs, 3);
    assert_eq!(estimated.estimate.baseline.dependencies, 6);
    assert_eq!(estimated.estimate.baseline.size, Size::M);
    assert_eq!(
        estimated.estimate.baseline.effort,
        Effort::Max,
        "six dependencies is two rungs above the floor, capped at max"
    );
}

#[test]
fn tools_estimate_borrows_from_a_similar_closed_item() {
    let skills = catalog();
    let mut board = board();
    // A finished item over the same files, one size up: the same region of the
    // tree costs the same again.
    precedent(
        &mut board,
        2,
        Size::L,
        Effort::High,
        "crates/replen-plan/**",
        &skills,
    );
    let mut surface = tools(&mut board, &skills);
    match surface.create(draft(1, "another change in the same crate")) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let estimated = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert_eq!(estimated.estimate.baseline.similar, vec![item(2)]);
    assert_eq!(estimated.estimate.baseline.size, Size::L);
    assert_eq!(estimated.estimate.baseline.effort, Effort::High);
}

#[test]
fn tools_estimate_ignores_an_unrelated_and_an_unfinished_item() {
    let skills = catalog();
    let mut board = board();
    // An unrelated closed item, and a related one that is still open: neither is
    // a precedent, because neither says what the work cost.
    precedent(
        &mut board,
        2,
        Size::Xl,
        Effort::Max,
        "crates/replen-orchestrator/**",
        &skills,
    );
    let open = work(3, "still open")
        .with_size(Size::Xl)
        .with_effort(Effort::Max);
    let plan = board
        .get_mut(&plan_id())
        .unwrap_or_else(|| panic!("the fixture plan is on the board"));
    accepted(
        plan,
        Command::Create {
            actor: Role::Plan,
            item: open,
        },
        &skills,
    );
    let mut surface = tools(&mut board, &skills);
    match surface.create(draft(1, "a small change")) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let estimated = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert!(
        estimated.estimate.baseline.similar.is_empty(),
        "nothing similar has closed: {:?}",
        estimated.estimate.baseline.similar
    );
    assert_eq!(estimated.estimate.baseline.size, Size::S);
}

#[test]
fn tools_estimate_does_not_use_the_item_as_its_own_precedent() {
    // `Tools::estimate` looks an item up with no state filter and
    // `Command::Revise` does not refuse a closed one, so estimating an item that
    // has already closed reaches the history that contains the item itself. Its
    // scope always overlaps its own, so the identity filter is the one thing
    // that keeps it out: without it the item borrows its size and risk from
    // itself and the estimate agrees with itself, which is the failure the
    // baseline's doc names.
    let skills = catalog();
    let mut board = board();
    {
        let mut surface = tools(&mut board, &skills);
        match surface.create(draft(1, "one item")) {
            Ok(_) => {}
            Err(refusal) => panic!("the create should have been accepted: {refusal}"),
        }
    }
    to_done(&mut board, item(1), &skills);

    let mut surface = tools(&mut board, &skills);
    let estimated = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert!(
        estimated.estimate.baseline.similar.is_empty(),
        "the item is its own precedent: {:?}",
        estimated.estimate.baseline.similar
    );
}

#[test]
fn tools_estimate_adjustment_is_bounded() {
    // The bound is on the type, not on the caller's discipline: there is no way
    // to build an adjustment larger than one rung.
    assert_eq!(MAX_ADJUSTMENT_STEPS, 1);
    for steps in [2, 3, 7, -2, -7, i8::MAX, i8::MIN] {
        assert!(
            Adjustment::new(steps, "because").is_err(),
            "{steps} should be out of bounds"
        );
    }
    for steps in [-1, 0, 1] {
        assert!(
            Adjustment::new(steps, "because").is_ok(),
            "{steps} should be in bounds"
        );
    }
    assert!(
        Adjustment::new(1, "  ").is_err(),
        "an adjustment with no reason is a second guess"
    );
}

#[test]
fn tools_estimate_never_lands_below_the_floor() {
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    // Five globs is `L`, so the floor is `high`.
    let drafted = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::Plan,
        revision(1, "five regions").with_scope([
            glob("crates/replen-plan/src/a.rs"),
            glob("crates/replen-plan/src/b.rs"),
            glob("crates/replen-plan/src/c.rs"),
            glob("crates/replen-plan/src/d.rs"),
            glob("crates/replen-plan/src/e.rs"),
        ]),
    )
    .with_id(item(1));
    match surface.create(drafted) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let down = match Adjustment::new(-1, "the fifth glob is a manifest line") {
        Ok(adjustment) => adjustment,
        Err(error) => panic!("the adjustment should be legal: {error}"),
    };
    let estimated = match surface.estimate(item(1), Some(down)) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert_eq!(estimated.estimate.baseline.size, Size::L);
    assert_eq!(estimated.estimate.size(), Size::M);
    assert!(
        estimated.estimate.effort() >= Effort::floor(estimated.estimate.size()),
        "the effort fell below the floor its size sets: {:?}",
        estimated.estimate
    );
    // And the item the store accepted agrees: validation would have refused it
    // otherwise, which is the point of applying the size before the effort.
    assert!(estimated.change.after.effort >= Effort::floor(estimated.change.after.size));
}

#[test]
fn tools_estimate_clamps_an_effort_already_below_its_sizes_floor() {
    // The clamp is live only when the baseline's own effort is *already* below
    // the floor of the size the adjustment lands on - `tools_estimate_never_
    // lands_below_the_floor` starts at the floor of its own size, so it never
    // reaches this arm. Every field is public because the baseline is data a
    // report prints, so a test can build the shape directly.
    let below = Estimate {
        baseline: Baseline {
            size: Size::Xl,
            effort: Effort::Medium,
            scope_globs: 7,
            dependencies: 0,
            similar: Vec::new(),
        },
        adjustment: Adjustment::new(-1, "the seventh glob is a manifest line").ok(),
    };
    // One rung down from `Xl` is `L`, whose floor is `high`; the baseline's
    // effort shifted down one is `low`. Without the clamp the item lands at
    // `low` - below the floor of the size it just took - which is the
    // under-briefed state the module doc says cannot happen.
    assert_eq!(below.size(), Size::L);
    assert_eq!(
        below.baseline.effort.shift(below.steps()),
        Effort::Low,
        "the fixture only exercises the clamp when the shifted effort is below the floor"
    );
    assert_eq!(
        below.effort(),
        Effort::High,
        "the effort fell to `low`, below the `high` floor of the `L` it landed on"
    );
    assert_eq!(below.effort(), Effort::floor(below.size()));
}

#[test]
fn tools_estimate_refuses_a_recorded_adjustment_out_of_bounds() {
    // The doc on `Adjustment` says `Deserialize` goes through the same
    // constructor, so an adjustment read back from an event cannot be out of
    // bounds either. That is the half the constructor cannot test: deserialize
    // is reachable by whoever holds the event log, and forty rungs is forty
    // rungs outside a bound of one.
    let forged: Result<Adjustment, _> = toml::from_str("steps = 40\nreason = \"because\"\n");
    assert!(
        forged.is_err(),
        "a recorded adjustment of forty rungs deserialized: {forged:?}"
    );
    let blank: Result<Adjustment, _> = toml::from_str("steps = 1\nreason = \"   \"\n");
    assert!(
        blank.is_err(),
        "a recorded adjustment with no reason deserialized: {blank:?}"
    );

    // And a legal adjustment does round-trip, so the constructor is not simply
    // refusing everything the deserializer hands it.
    let legal = match Adjustment::new(-1, "the fifth glob is a manifest line") {
        Ok(adjustment) => adjustment,
        Err(error) => panic!("the fixture should be legal: {error}"),
    };
    let text = match toml::to_string(&legal) {
        Ok(text) => text,
        Err(error) => panic!("the fixture should serialize: {error}"),
    };
    let read: Adjustment = match toml::from_str(&text) {
        Ok(read) => read,
        Err(error) => panic!("the legal adjustment should read back: {error}"),
    };
    assert_eq!(read, legal);
}

#[test]
fn tools_estimate_of_an_unknown_item_is_refused() {
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    let refusal = match surface.estimate(item(9), None) {
        Ok(estimated) => panic!("the estimate should have been refused: {estimated:?}"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.code(), "unknown-item");
    assert!(refusal.to_string().contains(&id_text(9)), "{refusal}");
}

#[test]
fn tools_estimate_is_the_only_way_the_surface_sets_a_size() {
    // `Revision` has no size field, so `update` cannot set one: the estimate owns
    // size and effort, and the tool that records them is the one that also
    // records why.
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    match surface.create(draft(1, "one item")) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let before = match surface.show(item(1)) {
        Ok(shown) => shown,
        Err(refusal) => panic!("the item is on the board: {refusal}"),
    };
    let change = match surface.update(item(1), revision(1, "one, reworded")) {
        Ok(change) => change,
        Err(refusal) => panic!("the update should have been accepted: {refusal}"),
    };
    assert_eq!(change.after.size, before.item.size);
    assert_eq!(change.after.effort, before.item.effort);
    assert_eq!(surface.list(&Filter::default()).ids(), vec![item(1)]);
}

#[test]
fn tools_estimate_records_the_creator_untouched() {
    let skills = catalog();
    let mut board = board();
    let mut surface = tools(&mut board, &skills);
    let drafted = replen_base::replen_plan::Draft::of(
        plan_id(),
        Creator::User,
        revision(1, "the owner's item"),
    )
    .with_id(item(1));
    match surface.create(drafted) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let estimated = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert_eq!(
        estimated.change.after.creator,
        Some(Creator::User),
        "an estimate is content and leaves provenance alone"
    );
}

#[test]
fn tools_estimate_reads_the_whole_board() {
    // A precedent in another plan is still a precedent: the history is the board
    // the surface holds, not the plan the item happens to live in.
    let skills = catalog();
    let mut board = board();
    let other = Plan::new(
        parse(PlanId::parse("plan_0000000000000000000000000b"), "plan b"),
        parse(replen_base::replen_plan::PlanName::parse("m7"), "m7"),
        100,
    );
    let other_id = other.id();
    board.insert(other_id, other);
    let precedent_item = work(2, "a precedent in another milestone")
        .with_size(Size::L)
        .with_effort(Effort::High);
    let other_plan = board
        .get_mut(&other_id)
        .unwrap_or_else(|| panic!("the second plan is on the board"));
    let mut moved = precedent_item;
    moved.plan = other_id;
    accepted(
        other_plan,
        Command::Create {
            actor: Role::Plan,
            item: moved,
        },
        &skills,
    );
    to_done(&mut board, item(2), &skills);

    let mut surface = tools(&mut board, &skills);
    match surface.create(draft(1, "a change in the same crate")) {
        Ok(_) => {}
        Err(refusal) => panic!("the create should have been accepted: {refusal}"),
    }
    let estimated = match surface.estimate(item(1), None) {
        Ok(estimated) => estimated,
        Err(refusal) => panic!("the estimate should have been accepted: {refusal}"),
    };
    assert_eq!(estimated.estimate.baseline.similar, vec![item(2)]);
    assert_eq!(estimated.estimate.baseline.size, Size::L);
    assert_eq!(estimated.estimate.baseline.effort, Effort::High);
    assert_eq!(
        estimated.estimate.baseline.scope_globs, 1,
        "the item's own scope, not the precedent's"
    );
}
