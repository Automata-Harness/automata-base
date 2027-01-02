//! The closed decision set: what a model may answer, and what happens then.
//!
//! Three properties, and each has a test that fails if it is removed:
//!
//! 1. the set is closed in spelling - a name outside the six is refused;
//! 2. the set is closed in *meaning* - a name inside the six that does not
//!    apply to the item is refused, with a reason that names the decision and
//!    the state;
//! 3. a decision that is applied is recorded as request, proposal, validation
//!    and action, in that order, and a refused one records no action at all.
//!
//! The fourth property is the one that keeps a model from widening its own
//! permission: `accept_risk` does not merge anything, it raises the owner's
//! gate.

use replen_base::replen_core::ItemId;
use replen_base::replen_orchestrator::{
    Action, Answer, Approval, Capacity, Creator, Decision, DecisionRecord, HumanGate, Judgement,
    Progress, Request, Ruling, Situation, Veto, Why, assess, decide,
};
use replen_base::replen_plan::{Gate, ItemState, Readiness};

use crate::support::{
    Fallible, VerdictState, item, item_of, plan_in_progress_with_exhausted_attempts, plan_with,
    plan_with_exhausted_attempts,
};

/// A request offering the whole set, so a refusal is about the decision and not
/// about the request.
fn request_for(id: ItemId) -> Request {
    match Request::new(
        id,
        Decision::ALL.to_vec(),
        Decision::Escalate,
        "a decision is needed",
    ) {
        Ok(request) => request,
        Err(veto) => panic!("the fixture request should build: {veto}"),
    }
}

/// Whether a decision fits an item in a state with a given gate.
///
/// Written out rather than derived from the code, because a test that asked the
/// code what the answer was would assert nothing. This is the design's table:
/// a retry re-runs an implementer that holds a lane, a reassignment or a split
/// cannot discard a frozen review, and a risk can only be accepted over a red
/// gate.
fn expected(state: ItemState, decision: Decision, gate: Gate) -> bool {
    use Decision::{AcceptRisk, Cancel, Escalate, Reassign, Retry, Split};
    use ItemState::{Closed, InProgress, InReview, Open};
    // Closed is checked first, and not as an arm of the match: a closed item is
    // offered nothing, `escalate` and `cancel` included. Written as an arm
    // beside `(_, Escalate | Cancel) => true` the order was the whole rule,
    // which is why the two `false` arms are one `if` and one fallthrough.
    if state == Closed {
        return false;
    }
    match decision {
        Escalate | Cancel => true,
        Reassign | Split => matches!(state, Open | InProgress),
        Retry => state == InProgress,
        AcceptRisk => state == InReview && gate == Gate::Red,
    }
}

#[test]
fn every_decision_is_in_the_closed_set() -> Fallible {
    assert_eq!(Decision::ALL.len(), 6);
    for decision in Decision::ALL {
        assert_eq!(Decision::parse(decision.as_str())?, *decision);
        assert_eq!(decision.to_string(), decision.as_str());
    }
    assert_eq!(
        Decision::spellings(),
        "retry, reassign, split, escalate, cancel, accept_risk"
    );
    Ok(())
}

#[test]
fn an_unknown_decision_name_is_refused() -> Fallible {
    // Spelling is the first half of closure: a name outside the set has no
    // meaning here, and the refusal says what the set is.
    for text in ["pray", "Retry", "accept-risk", "ACCEPT_RISK", ""] {
        let veto = match Decision::parse(text) {
            Ok(decision) => panic!("`{text}` was read as `{decision}`"),
            Err(veto) => veto,
        };
        assert_eq!(veto.code(), "unknown-decision");
        assert!(veto.to_string().contains(&Decision::spellings()));
    }
    Ok(())
}

#[test]
fn an_invalid_decision_is_refused_with_a_reason() -> Fallible {
    // The second half of closure. Every decision in the set is offered to every
    // state, and only the pairs the design allows are applied; the rest are
    // refused with the decision, the state and why they do not go together.
    let mut applied = 0usize;
    let mut refused = 0usize;
    for state in ItemState::ALL {
        for decision in Decision::ALL {
            for gate in [Gate::Green, Gate::Red] {
                let (plan, id) = plan_with(*state, VerdictState::Missing);
                let item = item_of(&plan, id);
                let situation = Situation {
                    gate,
                    ..Situation::open(Readiness::Ready)
                };
                let answer = Answer {
                    decision: *decision,
                    item: id,
                };
                let ruling = decide(&request_for(id), Some(&answer), item, &situation);

                if expected(*state, *decision, gate) {
                    assert!(
                        ruling.action().is_some(),
                        "`{decision}` should apply to an item in `{state}` with a {gate:?} gate"
                    );
                    assert_eq!(
                        ruling.records().len(),
                        4,
                        "an applied decision records four"
                    );
                    applied += 1;
                    continue;
                }

                let Some(veto) = ruling.refusal() else {
                    panic!("`{decision}` was applied to an item in `{state}`");
                };
                assert_eq!(
                    veto.code(),
                    "not-applicable",
                    "`{decision}` in `{state}` with a {gate:?} gate"
                );
                let text = veto.to_string();
                assert!(
                    text.contains(decision.as_str()),
                    "the refusal does not name the decision: {text}"
                );
                assert!(
                    text.contains(state.as_str()),
                    "the refusal does not name the state: {text}"
                );
                assert!(ruling.action().is_none(), "a refusal produced an action");
                assert_eq!(ruling.records().len(), 3, "a refusal records three");
                refused += 1;
            }
        }
    }
    assert!(applied > 0 && refused > 0);
    assert_eq!(
        applied + refused,
        ItemState::ALL.len() * Decision::ALL.len() * 2
    );
    Ok(())
}

#[test]
fn a_decision_about_another_item_is_refused() -> Fallible {
    // A model that answers about the wrong item has stopped answering the
    // question, and applying its answer to the requested item would be a
    // decision nobody made about it.
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let work = item_of(&plan, id);
    let answer = Answer {
        decision: Decision::Escalate,
        item: item(9),
    };
    let ruling = decide(
        &request_for(id),
        Some(&answer),
        work,
        &Situation::open(Readiness::Ready),
    );
    let Some(veto) = ruling.refusal() else {
        panic!("an answer about another item was applied");
    };
    assert_eq!(veto.code(), "wrong-item");
    assert_eq!(
        *veto,
        Veto::WrongItem {
            asked: id,
            answered: item(9)
        }
    );
    Ok(())
}

#[test]
fn a_decision_the_request_did_not_offer_is_refused() -> Fallible {
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id);
    let request = match Request::new(
        id,
        vec![Decision::Escalate],
        Decision::Escalate,
        "only one answer is offered",
    ) {
        Ok(request) => request,
        Err(veto) => panic!("the fixture request should build: {veto}"),
    };
    let answer = Answer {
        decision: Decision::Cancel,
        item: id,
    };
    let ruling = decide(
        &request,
        Some(&answer),
        item,
        &Situation::open(Readiness::Ready),
    );
    assert_eq!(
        ruling.refusal().map(Veto::code),
        Some("not-offered"),
        "a decision outside the request was applied"
    );
    Ok(())
}

#[test]
fn the_model_cannot_accept_a_risk_itself() -> Fallible {
    // The property that keeps a model from widening its own permission: the
    // answer raises the owner's gate, and the orchestrator does not merge.
    let (plan, id) = plan_with(ItemState::InReview, VerdictState::Passed);
    let item = item_of(&plan, id);
    let situation = Situation {
        gate: Gate::Red,
        ..Situation::open(Readiness::Ready)
    };
    let answer = Answer {
        decision: Decision::AcceptRisk,
        item: id,
    };
    let ruling = decide(&request_for(id), Some(&answer), item, &situation);
    let Some(action) = ruling.action() else {
        panic!(
            "a risk acceptance over a red gate was refused: {:?}",
            ruling.refusal()
        );
    };
    assert_eq!(action, &Action::Ask(HumanGate::AcceptRisk { item: id }));
    assert!(
        action.command().is_none(),
        "the model produced a store command"
    );
    Ok(())
}

#[test]
fn accept_risk_over_a_green_gate_is_refused() -> Fallible {
    // Nothing to accept: the item may simply be merged, and a risk acceptance
    // recorded over a green gate would be a decision about a risk that is not
    // there.
    let (plan, id) = plan_with(ItemState::InReview, VerdictState::Passed);
    let item = item_of(&plan, id);
    let answer = Answer {
        decision: Decision::AcceptRisk,
        item: id,
    };
    let ruling = decide(
        &request_for(id),
        Some(&answer),
        item,
        &Situation::open(Readiness::Ready),
    );
    let Some(veto) = ruling.refusal() else {
        panic!("a risk was accepted over a green gate");
    };
    assert_eq!(veto.code(), "not-applicable");
    assert!(veto.to_string().contains("the gate is green"));
    Ok(())
}

#[test]
fn a_retry_over_the_attempt_ceiling_is_refused() -> Fallible {
    // The ceiling is content and the count is the orchestrator's ledger: a
    // retry that ignored the ceiling would be a transition that silently raised
    // a declaration only the plan agent may change.
    let (plan, id) = plan_in_progress_with_exhausted_attempts();
    let item = item_of(&plan, id);
    assert_eq!(item.state, ItemState::InProgress);
    assert_eq!(item.attempts, item.max_attempts);
    let answer = Answer {
        decision: Decision::Retry,
        item: id,
    };
    let ruling = decide(
        &request_for(id),
        Some(&answer),
        item,
        &Situation::open(Readiness::Ready),
    );
    assert_eq!(ruling.refusal().map(Veto::code), Some("attempts-exhausted"));
    Ok(())
}

#[test]
fn no_model_takes_the_default_rather_than_waiting() -> Fallible {
    // Property 4: no model available is a determined outcome. The default is
    // checked and applied, so the board records a question instead of waiting
    // for an answer that will never come.
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id);
    let situation = Situation::open(Readiness::Ready);
    let request = Request::for_stuck(item, &situation, "the item has no answer")?;
    assert_eq!(request.default_decision(), Decision::Escalate);

    let ruling = decide(&request, None, item, &situation);
    assert!(
        !ruling.asked_model(),
        "a model was asked when none was available"
    );
    let Some(action) = ruling.action() else {
        panic!("the default was refused: {:?}", ruling.refusal());
    };
    assert_eq!(action, &Action::Ask(HumanGate::Escalation { item: id }));
    // And the record says the default was taken, not that a model answered.
    let kinds: Vec<&DecisionRecord> = ruling.records().iter().collect();
    assert_eq!(kinds.len(), 3, "requested, validated, applied");
    assert!(matches!(kinds[0], DecisionRecord::Requested(_)));
    match kinds[1] {
        DecisionRecord::Validated {
            answer: None,
            verdict: Judgement::Default,
        } => {}
        other => panic!("expected a default validation, got {other:?}"),
    }
    assert!(matches!(kinds[2], DecisionRecord::Applied(_)));
    Ok(())
}

#[test]
fn a_request_whose_default_is_not_offered_is_refused() -> Fallible {
    // A default nobody was allowed to choose is a fallback that could not have
    // been applied, which is a request that deadlocks in disguise.
    let Err(veto) = Request::new(
        item(1),
        vec![Decision::Retry],
        Decision::Split,
        "a bad request",
    ) else {
        panic!("a request with an unoffered default was built");
    };
    assert_eq!(veto.code(), "default-not-offered");
    assert!(veto.to_string().contains("no determined outcome"));

    let Err(veto) = Request::new(item(1), Vec::new(), Decision::Escalate, "an empty request")
    else {
        panic!("a request offering nothing was built");
    };
    assert_eq!(veto.code(), "no-decision-offered");
    Ok(())
}

#[test]
fn the_question_for_a_stuck_item_offers_what_fits_and_escalates_by_default() -> Fallible {
    // The two halves meet here: the stuck report raises the question, and the
    // question's default is what happens when no model answers.
    let (plan, id) = plan_with_exhausted_attempts();
    let item = item_of(&plan, id);
    let situation = Situation::open(Readiness::Ready);
    let Progress::Stuck(stuck) = assess(&plan, &Capacity::new(1)) else {
        panic!("a plan with exhausted attempts and one lane is not stuck");
    };
    let Some(why) = stuck.of(id).cloned() else {
        panic!("the stuck report did not name {id}");
    };
    assert!(matches!(why, Why::AttemptsExhausted { .. }));

    let request = Request::for_stuck(item, &situation, why.to_string())?;
    assert_eq!(request.default_decision(), Decision::Escalate);
    assert!(request.offers(Decision::Escalate));
    assert!(
        !request.offers(Decision::Retry),
        "a retry was offered to an item that has no attempts left"
    );
    assert!(!request.offers(Decision::AcceptRisk));

    // And with no model, the default is applied rather than waited on.
    let ruling = decide(&request, None, item, &situation);
    assert!(ruling.action().is_some());
    Ok(())
}

#[test]
fn every_decision_is_recorded_as_request_proposal_validation_action() -> Fallible {
    // Every decision is an event: request, proposal, validation, action. A
    // decision that is not in the record did not happen.
    let (plan, id) = plan_with(ItemState::InProgress, VerdictState::Missing);
    let item = item_of(&plan, id);
    let answer = Answer {
        decision: Decision::Retry,
        item: id,
    };
    let ruling = decide(
        &request_for(id),
        Some(&answer),
        item,
        &Situation::open(Readiness::Ready),
    );
    let records = ruling.records();
    assert_eq!(records.len(), 4);
    assert!(matches!(records[0], DecisionRecord::Requested(_)));
    assert!(matches!(records[1], DecisionRecord::Proposed(_)));
    match &records[2] {
        DecisionRecord::Validated {
            answer: Some(read),
            verdict: Judgement::Accepted,
        } => assert_eq!(read, &answer),
        other => panic!("expected an accepted validation, got {other:?}"),
    }
    assert!(matches!(records[3], DecisionRecord::Applied(_)));
    assert!(ruling.asked_model());
    Ok(())
}

#[test]
fn a_refused_decision_records_no_action() -> Fallible {
    let (plan, id) = plan_with(ItemState::InReview, VerdictState::Missing);
    let item = item_of(&plan, id);
    let answer = Answer {
        decision: Decision::Retry,
        item: id,
    };
    let ruling = decide(
        &request_for(id),
        Some(&answer),
        item,
        &Situation::open(Readiness::Ready),
    );
    assert!(ruling.refusal().is_some());
    assert!(
        !ruling
            .records()
            .iter()
            .any(|record| matches!(record, DecisionRecord::Applied(_))),
        "a refused decision recorded an action"
    );
    match ruling.records().last() {
        Some(DecisionRecord::Validated {
            verdict: Judgement::Refused(veto),
            ..
        }) => assert_eq!(veto.code(), "not-applicable"),
        other => panic!("expected a refusal record, got {other:?}"),
    }
    Ok(())
}

#[test]
fn a_malformed_answer_is_refused() -> Fallible {
    // The parse is `replen-decide`'s: strict, no unknown members, every name
    // validated by its own type. This crate reads the result, it does not
    // re-parse the text.
    let veto = match Answer::from_json("not json at all") {
        Ok(answer) => panic!("a non-document was read as {answer:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "malformed");

    let veto = match Answer::from_json(r#"{"action":"retry","target":"x"}"#) {
        Ok(answer) => panic!("an answer with no confidence was read as {answer:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "malformed");
    Ok(())
}

#[test]
fn an_answer_outside_the_decision_set_is_refused_by_name() -> Fallible {
    // `pray` is a well-formed action name and not one of the six, so it is
    // refused for its meaning rather than for its spelling.
    let veto = match Answer::from_json(
        r#"{"action":"pray","target":"item_00000000000000000000000001","rationale":"why not","confidence":0.5}"#,
    ) {
        Ok(answer) => panic!("`pray` was read as {answer:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "unknown-decision");

    // `Pray` is refused earlier, by the name type, as a malformed proposal.
    let veto = match Answer::from_json(
        r#"{"action":"Pray","target":"item_00000000000000000000000001","rationale":"why not","confidence":0.5}"#,
    ) {
        Ok(answer) => panic!("`Pray` was read as {answer:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "malformed");
    Ok(())
}

#[test]
fn an_answer_whose_target_is_not_an_item_is_refused() -> Fallible {
    let veto = match Answer::from_json(
        r#"{"action":"escalate","target":"the item about the thing","rationale":"why not","confidence":0.5}"#,
    ) {
        Ok(answer) => panic!("a prose target was read as {answer:?}"),
        Err(veto) => veto,
    };
    assert_eq!(veto.code(), "unknown-target");
    Ok(())
}

#[test]
fn a_well_formed_answer_is_read_into_the_set() -> Fallible {
    let answer = Answer::from_json(
        r#"{"action":"accept_risk","target":"item_00000000000000000000000001","rationale":"the gate is red but the failure is a flake","confidence":0.6}"#,
    )?;
    assert_eq!(answer.decision, Decision::AcceptRisk);
    assert_eq!(answer.item, item(1));
    Ok(())
}

#[test]
fn cancelling_a_user_created_item_waits_for_the_owner() -> Fallible {
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id);
    let answer = Answer {
        decision: Decision::Cancel,
        item: id,
    };
    let refused_situation = Situation {
        creator: Creator::User,
        ..Situation::open(Readiness::Ready)
    };
    let ruling = decide(&request_for(id), Some(&answer), item, &refused_situation);
    let Some(veto) = ruling.refusal() else {
        panic!("a user-created item was cancelled without the owner");
    };
    assert_eq!(veto.code(), "needs-human");
    assert_eq!(
        *veto,
        Veto::NeedsHuman {
            gate: HumanGate::CancelUserCreated { item: id }
        }
    );

    // The same decision, with the owner's answer for this gate.
    let allowed_situation = Situation {
        creator: Creator::User,
        approval: Approval::granted(HumanGate::CancelUserCreated { item: id }),
        ..Situation::open(Readiness::Ready)
    };
    let ruling = decide(&request_for(id), Some(&answer), item, &allowed_situation);
    match ruling.action() {
        Some(Action::Apply(command)) => {
            assert_eq!(command.item(), id);
            assert!(matches!(
                command.as_ref(),
                replen_base::replen_plan::Command::Close { .. }
            ));
        }
        other => panic!("expected a close command, got {other:?}"),
    }

    // And an approval for a different gate does not cover it.
    let wrong_situation = Situation {
        creator: Creator::User,
        approval: Approval::granted(HumanGate::AcceptRisk { item: id }),
        ..Situation::open(Readiness::Ready)
    };
    let ruling = decide(&request_for(id), Some(&answer), item, &wrong_situation);
    assert_eq!(ruling.refusal().map(Veto::code), Some("needs-human"));
    Ok(())
}

#[test]
fn a_plan_agent_may_not_apply_a_decision() -> Fallible {
    // A decision is the orchestrator's act. A caller that names another role
    // is refused here rather than by the store after the fact.
    let (plan, id) = plan_with(ItemState::InProgress, VerdictState::Missing);
    let item = item_of(&plan, id);
    let answer = Answer {
        decision: Decision::Retry,
        item: id,
    };
    let situation = Situation {
        actor: replen_base::replen_plan::Role::Plan,
        ..Situation::open(Readiness::Ready)
    };
    let ruling = decide(&request_for(id), Some(&answer), item, &situation);
    assert_eq!(
        ruling.refusal().map(Veto::code),
        Some("actor-not-permitted")
    );
    Ok(())
}

#[test]
fn a_split_asks_the_plan_agent_and_a_reassign_asks_the_delegate_layer() -> Fallible {
    // Neither moves the item: a split is a content change and a reassignment is
    // delegation. A decision that produced a store command here would be a
    // command the store refuses.
    let (plan, id) = plan_with(ItemState::Open, VerdictState::Missing);
    let item = item_of(&plan, id);
    let situation = Situation::open(Readiness::Ready);

    for (decision, want) in [
        (Decision::Split, Action::Split { item: id }),
        (Decision::Reassign, Action::Reassign { item: id }),
    ] {
        let answer = Answer { decision, item: id };
        let ruling: Ruling = decide(&request_for(id), Some(&answer), item, &situation);
        let Some(action) = ruling.action() else {
            panic!("`{decision}` was refused: {:?}", ruling.refusal());
        };
        assert_eq!(action, &want);
        assert!(
            action.command().is_none(),
            "`{decision}` produced a command"
        );
        assert_eq!(action.item(), Some(id));
    }
    Ok(())
}
