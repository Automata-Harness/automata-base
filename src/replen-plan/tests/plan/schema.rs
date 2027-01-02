//! The validation rules, one test per rule that a plan can break.
//!
//! Each test builds the smallest plan that breaks exactly one thing and asserts
//! on the stable code, not on the sentence: a message may be improved, a code
//! may not be changed without changing the contract.

use replen_base::replen_plan::{
    Command, Creator, Effort, Kind, KnownSkills, ModelCriterion, Plan, Role, Size, Violations,
    WorkItem,
};

use crate::support::{
    accepted, block, block_in, catalog, document, glob, id_text, item, item_of, load, plan,
    plan_id, refused, sha, skill, violations_of, work,
};

#[test]
fn cycle_rejected() {
    // A cycle can only arrive from a document: through the store, the first
    // `Create` of the pair is refused for its missing dependency, so the graph
    // never becomes cyclic. The file is the honest route, and this is what
    // validation is for.
    let text = format!(
        "{}{}",
        block_in(1, "open", &format!("deps = [\"{}\"]", id_text(2))),
        block_in(2, "open", &format!("deps = [\"{}\"]", id_text(1))),
    );
    let plan = load(&text);
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("cycle"),
        "expected a cycle, got {violations}"
    );
    // The cycle is reported as the walk that closes it, so the plan agent knows
    // which edge to break.
    let Some(violation) = violations
        .iter()
        .find(|violation| violation.code() == "cycle")
    else {
        panic!("no cycle violation in {violations}");
    };
    assert!(
        violation.detail().contains(&id_text(1)) && violation.detail().contains(&id_text(2)),
        "the cycle does not name both items: {}",
        violation.detail()
    );
}

#[test]
fn self_dependency_rejected() {
    let plan = load(&block_in(
        1,
        "open",
        &format!("deps = [\"{}\"]", id_text(1)),
    ));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("self-dependency"),
        "expected a self-dependency, got {violations}"
    );
    assert!(violations.has_code("cycle"), "got {violations}");
}

#[test]
fn missing_dependency_rejected() {
    let mut plan = plan();
    let item = work(1, "waits on nothing that exists").with_deps([item(9)]);
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "invalid");
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("missing-dependency"),
        "expected a missing dependency, got {violations}"
    );
}

#[test]
fn empty_acceptance_rejected() {
    let mut plan = plan();
    let mut item = work(1, "nothing would decide that it is done");
    item.acceptance.clear();
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "invalid");
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("empty-acceptance"),
        "expected an empty acceptance, got {violations}"
    );
    // The empty list is the defect; a blank entry is a different one.
    assert!(!violations.has_code("blank-acceptance"));
}

#[test]
fn blank_acceptance_entry_rejected() {
    let mut plan = plan();
    let item = work(1, "one command and one blank line").with_acceptance(["", "  "]);
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    let blanks = violations
        .iter()
        .filter(|violation| violation.code() == "blank-acceptance")
        .count();
    assert_eq!(
        blanks, 2,
        "both blank entries should be reported: {violations}"
    );
}

#[test]
fn unknown_skill_rejected() {
    let mut base = plan();
    let item = work(1, "needs a skill nobody wrote").with_skills([skill("does-not-exist")]);
    let refusal = refused(
        &mut base,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("unknown-skill"),
        "expected an unknown skill, got {violations}"
    );

    // And the same item is accepted once the catalog knows the name: the check
    // is the catalog's answer, not a hardcoded list.
    let known = KnownSkills::new([skill("does-not-exist")]);
    let mut fresh = plan();
    let item = work(1, "needs a skill somebody wrote").with_skills([skill("does-not-exist")]);
    accepted(
        &mut fresh,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &known,
    );
}

#[test]
fn duplicate_exclusive_key_rejected() {
    // Two items in the same wave, both editing the workspace manifest. Their
    // scopes are disjoint everywhere else, which is why no scope comparison
    // would have caught it.
    let mut plan = plan();
    let key = crate::support::exclusive("Cargo.toml");
    let first = work(1, "one manifest edit").with_exclusive([key.clone()]);
    let second = work(2, "another manifest edit").with_exclusive([key]);
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: first,
        },
        &catalog(),
    );
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: second,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("duplicate-exclusive-key"),
        "expected a duplicate key, got {violations}"
    );
}

#[test]
fn exclusive_key_may_repeat_across_waves() {
    // The key is unique *per wave*. The second item waits on the first, so they
    // cannot run together and the key is free again.
    let mut plan = plan();
    let key = crate::support::exclusive("Cargo.toml");
    let first = work(1, "one manifest edit").with_exclusive([key.clone()]);
    let second = work(2, "the next manifest edit")
        .with_exclusive([key])
        .with_deps([item(1)]);
    for item in [first, second] {
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item,
            },
            &catalog(),
        );
    }
    assert!(plan.validate(&catalog()).is_empty());
    assert_eq!(waves_len(&plan), 2);
}

/// The number of waves, or a panic naming the cycle.
fn waves_len(plan: &Plan) -> usize {
    match plan.waves() {
        Ok(waves) => waves.len(),
        Err(cycle) => panic!("the plan should order: {cycle}"),
    }
}

#[test]
fn empty_scope_rejected() {
    let mut plan = plan();
    let mut item = work(1, "touches everything and says nothing");
    item.scope.clear();
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("empty-scope"),
        "expected an empty scope, got {violations}"
    );
}

#[test]
fn an_item_with_no_role_is_refused() {
    // A document that omits `roles` gets the default pair, so only an explicit
    // empty list reaches this. Such an item is open forever with nothing else
    // wrong with it, which is the kind of hole the board should not have.
    let plan = load(&block(1, "roles = []"));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("no-roles"),
        "expected a roles violation, got {violations}"
    );
}

#[test]
fn a_non_implementation_item_needs_no_scope_or_criteria() {
    // An item the Plan agent alone works declares no code, so the two rules
    // that exist to build an implementer's brief do not apply to it.
    let mut plan = plan();
    let mut item = work(1, "a decision, not an edit").with_roles([Role::Plan]);
    item.scope.clear();
    item.model_criteria.clear();
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
}

#[test]
fn no_model_criteria_rejected() {
    let mut plan = plan();
    let mut item = work(1, "no model can be chosen for this");
    item.model_criteria.clear();
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("no-model-criteria"),
        "expected a routing violation, got {violations}"
    );
}

#[test]
fn effort_below_floor_rejected() {
    let mut plan = plan();
    let item = work(1, "an XL item briefed as if it were small")
        .with_size(Size::Xl)
        .with_effort(Effort::Low);
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("effort-below-floor"),
        "expected an effort floor violation, got {violations}"
    );
}

#[test]
fn effort_above_the_floor_is_allowed() {
    // Risk raises the effort above the floor; nothing lowers it below.
    let mut plan = plan();
    let item = work(1, "a small item whose failure would be silent")
        .with_size(Size::S)
        .with_effort(Effort::Max);
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
}

#[test]
fn negative_reserve_rejected() {
    let mut plan = plan();
    let item = work(1, "a reserve that is really a refund").with_reserve(-5);
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("negative-reserve"),
        "expected a negative reserve, got {violations}"
    );
}

#[test]
fn budget_over_ceiling_rejected() {
    let mut plan = plan();
    for n in 1..=2 {
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item: work(n, "spends the ceiling").with_reserve(40),
            },
            &catalog(),
        );
    }
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(3, "one reserve too many").with_reserve(40),
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("budget-over-ceiling"),
        "expected a budget violation, got {violations}"
    );
}

#[test]
fn attempts_over_ceiling_rejected() {
    // A document, because the count is the orchestrator's ledger and a create
    // may not arrive carrying one: this is the hand-edited file that says the
    // ledger ran past its ceiling, and validation is what catches it there.
    let plan = load(&block_in(1, "open", "attempts = 4\nmax_attempts = 3"));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("attempts-over-ceiling"),
        "expected an attempts violation, got {violations}"
    );
}

#[test]
fn an_attempt_ceiling_of_zero_is_rejected() {
    // A zero ceiling is an item that can never start: the first `Start` would
    // put `attempts` at 1 against a ceiling of 0, and every later one is
    // refused by the ledger. The item would sit open forever while the
    // orchestrator diagnosed a stuck lane rather than the declaration that
    // stuck it, which is why the ceiling is refused where it is written.
    let plan = load(&block_in(1, "open", "max_attempts = 0"));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("no-attempts-allowed"),
        "expected a zero-ceiling violation, got {violations}"
    );

    // And the control: one attempt allowed is legal, so the rule is about zero
    // rather than about a small ceiling.
    let legal = load(&block_in(1, "open", "max_attempts = 1"));
    assert!(
        legal.validate(&catalog()).is_empty(),
        "a ceiling of one should be clean, got {}",
        legal.validate(&catalog())
    );
}

#[test]
fn superseded_by_unknown_rejected() {
    let plan = load(&block_in(
        1,
        "closed",
        &format!(
            "outcome = \"superseded\"\nsuperseded_by = \"{}\"",
            id_text(9)
        ),
    ));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("superseded-by-unknown"),
        "expected an unknown replacement, got {violations}"
    );
}

#[test]
fn invalid_plan_lists_every_violation() {
    // One item, three defects. A validator that stopped at the first would make
    // the plan agent guess.
    let mut plan = plan();
    let mut item = work(1, "wrong in three ways");
    item.acceptance.clear();
    item.scope.clear();
    item.model_criteria.clear();
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    for code in ["empty-acceptance", "empty-scope", "no-model-criteria"] {
        assert!(violations.has_code(code), "missing {code} in {violations}");
    }
    assert!(violations.len() >= 3, "got {violations}");
}

#[test]
fn the_violation_list_is_in_check_order() {
    // Acceptance before scope before routing, as the design names them, even
    // though the item was built the other way round.
    let mut plan = plan();
    let mut item = work(1, "wrong in three ways");
    item.model_criteria.clear();
    item.scope.clear();
    item.acceptance.clear();
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let codes = violations_of(&refusal).codes();
    let position = |code: &str| {
        codes
            .iter()
            .position(|candidate| *candidate == code)
            .unwrap_or_else(|| panic!("{code} is missing from {codes:?}"))
    };
    assert!(position("empty-acceptance") < position("empty-scope"));
    assert!(position("empty-scope") < position("no-model-criteria"));
}

#[test]
fn waves_follow_the_graph_and_are_deterministic() -> Result<(), Box<dyn std::error::Error>> {
    let mut plan = plan();
    // 1 and 3 are independent; 2 waits on 1; 4 waits on 2 and 3.
    let items = [
        work(1, "first"),
        work(2, "after the first").with_deps([item(1)]),
        work(3, "also first"),
        work(4, "after the second and the third").with_deps([item(2), item(3)]),
    ];
    for item in items {
        accepted(
            &mut plan,
            Command::Create {
                actor: Role::Plan,
                item,
            },
            &catalog(),
        );
    }
    let waves = plan.waves()?;
    assert_eq!(
        waves,
        vec![vec![item(1), item(3)], vec![item(2)], vec![item(4)]]
    );
    // Twice, because a wave order that changes between calls is not an order.
    assert_eq!(plan.waves()?, waves);
    Ok(())
}

#[test]
fn an_item_claiming_another_plan_is_refused() {
    let mut plan = plan();
    let mut item = work(1, "belongs elsewhere");
    item.plan = crate::support::parse(
        replen_base::replen_core::PlanId::parse("plan_0000000000000000000000000b"),
        "the other plan id",
    );
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "item-moved-between-plans");
}

#[test]
fn a_duplicate_item_id_is_refused() {
    let mut plan = plan();
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(1, "the same item twice"),
        },
        &catalog(),
    );
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: work(1, "the same item twice"),
        },
        &catalog(),
    );
    assert_eq!(refusal.code(), "duplicate-item");
    assert_eq!(plan.len(), 1);
}

#[test]
fn a_blank_title_is_refused() {
    // A title is what every report, every board row and every commit body
    // starts from, so an item without one is unreadable rather than merely
    // terse.
    let mut plan = plan();
    let mut item = work(1, "a title");
    item.title = String::from("   ");
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("empty-title"),
        "expected an empty title, got {violations}"
    );
}

#[test]
fn an_item_whose_plan_field_disagrees_is_refused_by_validation() {
    // The store refuses this earlier, so the only way in is a hand-edited
    // document - and validation is what catches it there.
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
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("wrong-plan"),
        "expected a wrong plan, got {violations}"
    );
}

#[test]
fn a_model_criterion_outside_the_vocabulary_does_not_parse() {
    assert!(ModelCriterion::parse("vibes").is_err());
    assert_eq!(ModelCriterion::ALL.len(), 6);
}

#[test]
fn a_kind_outside_the_vocabulary_does_not_parse() {
    // The kind is a closed set at the door: a document that says `kind =
    // "refactor"` is refused while it is read, so no item reaches a brief whose
    // kind nothing knows how to write.
    let text = document(&block(1, "kind = \"refactor\""));
    let error = match Plan::from_toml_str(&text) {
        Ok(plan) => panic!("the document should be refused, got {} items", plan.len()),
        Err(error) => error,
    };
    assert!(
        error.to_string().contains("refactor"),
        "the refusal should name the value: {error}"
    );
    // And every known spelling round-trips through a document.
    for kind in Kind::ALL {
        let plan = load(&block(1, &format!("kind = \"{}\"", kind.as_str())));
        assert_eq!(item_of(&plan, item(1)).kind, *kind);
    }
}

#[test]
fn an_audit_kind_cannot_be_scheduled_for_an_implementer() {
    // The kind decides who may take the lane. An audit writes nothing, so the
    // role that writes is exactly the role it may not have; the document still
    // parses, because a hand-edited file can say anything, and validation is
    // where the combination is refused.
    let plan = load(&block(1, "kind = \"audit\""));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("audit-is-not-an-implementation"),
        "expected an audit role violation, got {violations}"
    );

    // With the implementer dropped it is well formed, and the two rules that
    // exist to build an implementer's brief no longer apply to it: an audit
    // declares no scope and asks for no model criterion.
    let text = format!(
        "{}{}",
        block(1, "kind = \"audit\"\nroles = [\"reviewer\"]"),
        block_in(2, "open", &format!("deps = [\"{}\"]", id_text(1)),)
    );
    let plan = load(&text);
    let violations = plan.validate(&catalog());
    assert!(
        !violations.has_code("audit-is-not-an-implementation"),
        "an audit worked by the reviewer should pass, got {violations}"
    );
}

#[test]
fn a_fix_kind_is_still_an_implementation_and_needs_a_scope() {
    // The kind is orthogonal to the state machine and to the brief's shape: a
    // `fix` is worked by an implementer, so it owes a scope and a criterion like
    // any implementation. What changes is the evidence it must produce, which is
    // the board's rule and not this crate's.
    let mut plan = plan();
    let mut item = work(1, "a defect in merged code").with_kind(Kind::Fix);
    item.scope.clear();
    let refusal = refused(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &catalog(),
    );
    let violations = violations_of(&refusal);
    assert!(
        violations.has_code("empty-scope"),
        "expected an empty scope, got {violations}"
    );
}

#[test]
fn a_size_outside_the_range_does_not_parse() {
    // "Size in range" is the vocabulary's job: a weight that is not one of the
    // four cannot reach an item, so no scheduler ever multiplies by it.
    let text = document(&block(1, "size = \"xxl\""));
    assert!(Plan::from_toml_str(&text).is_err());
    for size in Size::ALL {
        assert_eq!(Size::parse(size.as_str()), Ok(*size));
    }
}

#[test]
fn the_authority_helper_answers_what_the_store_would() {
    // Exposed so a tool layer can refuse a call before building a command, with
    // the same answer the store gives.
    use replen_base::replen_plan::{Operation, Role, authority};
    assert!(authority(Role::Plan, Operation::MutateContent));
    assert!(!authority(Role::Plan, Operation::DriveTransition));
    assert!(authority(Role::Orchestrator, Operation::DriveTransition));
    assert!(!authority(Role::Orchestrator, Operation::MutateContent));
    assert!(authority(Role::Human, Operation::MutateContent));
    assert!(authority(Role::Human, Operation::DriveTransition));
}

#[test]
fn an_item_with_a_well_formed_body_passes() {
    // The control: every other test in this file is a refusal, so one plan has
    // to be clean or the refusals prove nothing.
    let mut plan = plan();
    let item = work(1, "a well-formed item");
    accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: item.clone(),
        },
        &catalog(),
    );
    assert!(plan.validate(&catalog()).is_empty());
    assert_eq!(plan.get(item.id), Some(&item));
    assert_eq!(plan.id(), plan_id());
}

#[test]
fn an_item_is_created_once_and_keeps_its_body() {
    let mut plan = plan();
    let item = WorkItem::new(item(1), plan_id(), "a title")
        .with_creator(Creator::Plan)
        .with_acceptance(["cargo test -p replen-plan --locked"])
        .with_scope([glob("crates/replen-plan/**")])
        .with_criteria([ModelCriterion::Role]);
    let change = accepted(
        &mut plan,
        Command::Create {
            actor: Role::Plan,
            item: item.clone(),
        },
        &catalog(),
    );
    assert!(change.before.is_none());
    assert_eq!(change.after, item);
    assert_eq!(change.trigger, replen_base::replen_plan::Trigger::Create);
}

#[test]
fn a_negative_ceiling_rejects_every_reserve() {
    // The ceiling is a declaration on the plan, so a negative one is a
    // whole-plan violation rather than an item's.
    let plan = Plan::new(
        plan_id(),
        crate::support::parse(replen_base::replen_plan::PlanName::parse("m6"), "m6"),
        -1,
    );
    let violations: Violations = plan.validate(&catalog());
    assert!(
        violations.has_code("negative-ceiling"),
        "expected a negative ceiling, got {violations}"
    );
}

#[test]
fn a_document_with_a_reserve_that_does_not_fit_is_refused() {
    let plan = load(&block_in(1, "open", "budget_reserve = 101"));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("budget-over-ceiling"),
        "expected a budget violation, got {violations}"
    );
}

#[test]
fn reserves_that_overflow_an_i64_are_refused() {
    // Two legal reserves whose sum does not fit: `i64::MAX` and one. Neither
    // item is negative and neither is over the ceiling on its own - the
    // overflow is the only defect - so a check that added them with a wrapping
    // or saturating `+` would total a negative number and pass the ceiling
    // comparison, silently admitting reserves the plan cannot hold.
    //
    // A document, because the store refuses the first item as over-ceiling: the
    // shape this rule exists for is a hand-edited file, which is the door that
    // skips the store's own arithmetic.
    let plan = load(&format!(
        "{}{}",
        block_in(1, "open", "budget_reserve = 9223372036854775807"),
        block_in(2, "open", "budget_reserve = 1"),
    ));
    let violations = plan.validate(&catalog());
    assert!(
        violations.has_code("budget-overflow"),
        "expected an overflow, got {violations}"
    );
    // And it is not reported as the ceiling: a wrapped total would have said
    // the reserves fit, which is the defect this test exists to catch.
    assert!(
        !violations.has_code("budget-over-ceiling"),
        "an overflowing total is not a total, got {violations}"
    );
}

#[test]
fn an_item_in_the_plan_is_the_item_in_the_document() {
    let plan = load(&block_in(1, "open", "description = \"a sentence\""));
    let item = item_of(&plan, item(1));
    assert_eq!(item.description, "a sentence");
    assert_eq!(item.acceptance.len(), 1);
    assert_eq!(item.scope, vec![glob("crates/replen-plan/**")]);
    assert_eq!(sha("abcdef0").as_str(), "abcdef0");
    assert!(document("").contains("budget_ceiling"));
}
