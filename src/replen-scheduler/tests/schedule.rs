//! The scheduler's contracts: readiness, conflicts, slots, reservations.
//!
//! Every test is a function of values handed in: no clock, no file and no
//! graph database. The graph fixture is a `Subgraph`, which is exactly what the
//! crate consumes; the plan fixture is TOML, which is exactly what a human
//! writes. The two together keep the tests on the same seam the runtime uses.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::Display;
use std::str::FromStr;

use replen_base::replen_budget::{Attribution, Ledger, PoolConfig, Usage};
use replen_base::replen_core::{ItemId, PlanId, SessionId, WORKSPACE_MARKER};
use replen_base::replen_graph::api::{EdgeRow, NodeKind, NodeRow, Subgraph, Summary};
use replen_base::replen_graph::{CoverageStatus, NodeId, ProjectKey};
use replen_base::replen_plan::{
    Block, Effort, ExclusiveKey, Glob, Plan, Readiness, Size, WorktreePath,
};
use replen_base::replen_scheduler::{
    Assignment, Conflict, DeferralReason, ImpactIndex, ImpactOverlap, ImpactSet, Job, Limits,
    ModelKey, Priority, Refusal, Scheduler, Submission,
};

type Fallible = Result<(), Box<dyn Error>>;

#[test]
fn twenty_items_no_overspend_and_no_deadlock() -> Fallible {
    let limits = Limits {
        max_subagents: 3,
        cores: 3,
        queue_capacity: 64,
        ..Limits::default()
    };
    // Twenty one-credit jobs against two credits. The pool is smaller than the
    // total on purpose: the admission control, not the ledger's own
    // `committed <= capacity` invariant, is what has to defer a dispatch.
    let ledger = Ledger::new(PoolConfig::new(2, 1_000)?);
    let mut scheduler = Scheduler::new(limits, ledger)?;
    for n in 1..=20 {
        assert!(matches!(scheduler.enqueue(job(n)?, 0)?, Submission::Queued));
    }

    let mut seen: BTreeSet<ItemId> = BTreeSet::new();
    let mut budget_deferred = false;
    let mut admitted_after_budget = false;
    let mut round = 0;
    while seen.len() < 20 {
        round += 1;
        assert!(round <= 20, "the scheduler stopped making progress");
        let schedule = scheduler.schedule(round)?;
        assert!(
            !schedule.dispatched.is_empty(),
            "round {round} admitted nothing while items remained"
        );
        let saw_budget = schedule
            .deferred
            .iter()
            .any(|deferral| deferral.reason.code() == "budget");
        if budget_deferred && !schedule.dispatched.is_empty() {
            admitted_after_budget = true;
        }
        budget_deferred |= saw_budget;
        for dispatch in &schedule.dispatched {
            assert!(seen.insert(dispatch.item), "{} ran twice", dispatch.item);
            assert_eq!(dispatch.reason.reserved, 1_000);
            assert!(dispatch.reason.waited > 0);
            let snapshot = scheduler.snapshot();
            assert!(
                snapshot.committed() <= snapshot.capacity,
                "committed {} exceeds capacity {}",
                snapshot.committed(),
                snapshot.capacity
            );
            // No spend, so the two-credit pool can afford all twenty runs in
            // sequence. The budget boundary is exercised by the deferral above.
            scheduler.finish(dispatch.item, Usage::default())?;
        }
        assert_eq!(scheduler.snapshot().deficit, 0);
    }
    assert!(
        budget_deferred,
        "the pool never deferred a dispatch on budget"
    );
    assert!(
        admitted_after_budget,
        "nothing was admitted after a budget deferral"
    );
    assert_eq!(scheduler.pending_len(), 0);
    assert_eq!(scheduler.running_len(), 0);
    assert_eq!(seen.len(), 20);
    Ok(())
}

#[test]
fn abandoning_a_run_returns_its_plan_reservation() -> Fallible {
    let limits = Limits {
        max_subagents: 1,
        cores: 1,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::new(limits, Ledger::new(PoolConfig::new(100, 1_000)?))?;
    let mut first = job(1)?;
    first.plan_ceiling = 1;
    assert!(matches!(scheduler.enqueue(first, 0)?, Submission::Queued));
    assert_eq!(scheduler.schedule(0)?.dispatched.len(), 1);
    scheduler.abandon(item(1))?;

    // With a ceiling of one credit, the second dispatch fits only if the
    // abandon took the first reservation out of the plan's accounting.
    let mut second = job(2)?;
    second.plan_ceiling = 1;
    assert!(matches!(scheduler.enqueue(second, 0)?, Submission::Queued));
    let schedule = scheduler.schedule(1)?;
    assert_eq!(schedule.dispatched.len(), 1);
    assert_eq!(schedule.dispatched[0].item, item(2));
    Ok(())
}

#[test]
fn a_finish_charges_the_plan_its_spent_credits() -> Fallible {
    let limits = Limits {
        max_subagents: 1,
        cores: 1,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::new(limits, Ledger::new(PoolConfig::new(100, 1_000)?))?;
    let mut first = job(1)?;
    first.plan_ceiling = 1;
    assert!(matches!(scheduler.enqueue(first, 0)?, Submission::Queued));
    assert_eq!(scheduler.schedule(0)?.dispatched.len(), 1);
    let settlement = scheduler.finish(
        item(1),
        Usage {
            input: 250,
            ..Usage::default()
        },
    )?;
    assert_eq!(settlement.actual, 1_000);

    // The run spent one credit. The plan's ceiling of one is therefore full,
    // even though nothing is reserved any more.
    let mut second = job(2)?;
    second.plan_ceiling = 1;
    assert!(matches!(scheduler.enqueue(second, 0)?, Submission::Queued));
    let schedule = scheduler.schedule(1)?;
    assert_eq!(schedule.dispatched.len(), 0);
    match scheduler_deferral(&schedule, item(2)) {
        DeferralReason::PlanCeiling {
            requested,
            committed,
            ceiling,
        } => {
            assert_eq!(*requested, 1);
            assert_eq!(*committed, 1);
            assert_eq!(*ceiling, 1);
        }
        other => panic!("unexpected deferral: {other:?}"),
    }
    Ok(())
}

#[test]
fn a_zero_reserve_is_refused() -> Fallible {
    let mut scheduler = scheduler_with(1, 1, 8)?;
    let mut zero = job(1)?;
    zero.reserve_credits = 0;
    assert_eq!(
        scheduler
            .enqueue(zero, 0)
            .err()
            .map(|refusal| refusal.code()),
        Some("zero-reserve")
    );
    Ok(())
}

#[test]
fn a_duplicate_is_refused_while_queued_and_while_running() -> Fallible {
    let mut scheduler = scheduler_with(1, 1, 8)?;
    assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
    assert_eq!(
        scheduler
            .enqueue(job(1)?, 0)
            .err()
            .map(|refusal| refusal.code()),
        Some("duplicate")
    );
    assert_eq!(scheduler.schedule(0)?.dispatched.len(), 1);
    assert_eq!(
        scheduler
            .enqueue(job(1)?, 0)
            .err()
            .map(|refusal| refusal.code()),
        Some("duplicate")
    );
    Ok(())
}

#[test]
fn a_plan_ceiling_mismatch_is_refused() -> Fallible {
    let mut scheduler = scheduler_with(1, 1, 8)?;
    let mut first = job(1)?;
    first.plan_ceiling = 2;
    assert!(matches!(scheduler.enqueue(first, 0)?, Submission::Queued));
    let mut second = job(2)?;
    second.plan_ceiling = 3;
    assert_eq!(
        scheduler
            .enqueue(second, 0)
            .err()
            .map(|refusal| refusal.code()),
        Some("plan-ceiling-mismatch")
    );
    Ok(())
}

#[test]
fn a_reserve_overflow_is_refused() -> Fallible {
    let mut scheduler = scheduler_with(1, 1, 8)?;
    let mut huge = job(1)?;
    huge.reserve_credits = u64::MAX;
    assert_eq!(
        scheduler
            .enqueue(huge, 0)
            .err()
            .map(|refusal| refusal.code()),
        Some("reserve-overflow")
    );
    Ok(())
}

#[test]
fn the_order_prefers_the_effort_class_before_size() -> Fallible {
    let mut scheduler = scheduler_with(1, 1, 8)?;
    let mut class_first = job(1)?;
    class_first.effort = Effort::Low;
    class_first.size = Size::L;
    let mut size_first = job(2)?;
    size_first.effort = Effort::High;
    size_first.size = Size::S;
    assert!(matches!(
        scheduler.enqueue(class_first, 0)?,
        Submission::Queued
    ));
    assert!(matches!(
        scheduler.enqueue(size_first, 0)?,
        Submission::Queued
    ));

    // Same priority and same age. The low-effort item runs first even though
    // the high-effort item is smaller: effort is the class, size the tie-break
    // inside it.
    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    assert_eq!(schedule.dispatched[0].item, item(1));
    scheduler.finish(item(1), Usage::default())?;
    let next = scheduler.schedule(1)?;
    assert_eq!(next.dispatched[0].item, item(2));
    Ok(())
}

#[test]
fn impact_conflict_serialized_even_when_paths_are_disjoint() -> Fallible {
    let plan = two_scope_plan()?;
    let index = ImpactIndex::from_subgraph(&registry_fixture());
    let first = Job::from_plan(&plan, item(1), assignment(1)?, &index)?;
    let second = Job::from_plan(&plan, item(2), assignment(2)?, &index)?;
    assert!(
        first
            .scope
            .iter()
            .all(|scope| !second.scope.contains(scope)),
        "the fixture's scopes must be disjoint"
    );

    let mut scheduler = scheduler_with(2, 2, 8)?;
    assert!(matches!(scheduler.enqueue(first, 0)?, Submission::Queued));
    assert!(matches!(scheduler.enqueue(second, 0)?, Submission::Queued));

    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    assert_eq!(schedule.dispatched[0].item, item(1));
    match scheduler_deferral(&schedule, item(2)) {
        DeferralReason::Conflict {
            item: with,
            conflict: Conflict::Impact { overlap },
        } => {
            assert_eq!(*with, item(1));
            assert_eq!(*overlap, ImpactOverlap::At(registry()));
        }
        other => panic!("unexpected deferral: {other:?}"),
    }
    assert_eq!(scheduler.running_len(), 1);

    scheduler.finish(item(1), Usage::default())?;
    let next = scheduler.schedule(1)?;
    assert_eq!(next.dispatched.len(), 1);
    assert_eq!(next.dispatched[0].item, item(2));
    assert_eq!(scheduler.running_len(), 1);
    Ok(())
}

#[test]
fn ready_set_uses_dependencies_blocks_and_outcomes() -> Fallible {
    let plan = ready_plan()?;
    let index = ImpactIndex::empty();
    assert!(Job::from_plan(&plan, item(2), assignment(2)?, &index).is_ok());

    assert!(matches!(
        Job::from_plan(&plan, item(1), assignment(1)?, &index),
        Err(Refusal::NotReady {
            readiness: Readiness::NotOpen { .. },
            ..
        })
    ));
    assert!(matches!(
        Job::from_plan(&plan, item(3), assignment(3)?, &index),
        Err(Refusal::NotReady {
            readiness: Readiness::Blocked {
                reason: Block::Declared { .. }
            },
            ..
        })
    ));
    assert!(matches!(
        Job::from_plan(&plan, item(4), assignment(4)?, &index),
        Err(Refusal::NotReady {
            readiness: Readiness::Blocked {
                reason: Block::WithdrawnDependency { .. }
            },
            ..
        })
    ));
    assert!(matches!(
        Job::from_plan(&plan, item(6), assignment(6)?, &index),
        Err(Refusal::NotReady {
            readiness: Readiness::Blocked {
                reason: Block::OpenDependency { .. }
            },
            ..
        })
    ));
    let exhausted = Job::from_plan(&plan, item(7), assignment(7)?, &index);
    assert_eq!(
        exhausted.err().map(|refusal| refusal.code()),
        Some("attempts-exhausted")
    );
    Ok(())
}

#[test]
fn a_declared_scope_conflict_is_serialized() -> Fallible {
    let mut first = job(1)?;
    first.scope = vec![glob("crates/a/**")];
    let mut second = job(2)?;
    second.scope = vec![glob("crates/a/src/lib.rs")];

    let mut scheduler = scheduler_with(2, 2, 8)?;
    assert!(matches!(scheduler.enqueue(first, 0)?, Submission::Queued));
    assert!(matches!(scheduler.enqueue(second, 0)?, Submission::Queued));
    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    match scheduler_deferral(&schedule, item(2)) {
        DeferralReason::Conflict {
            item: with,
            conflict,
        } => {
            assert_eq!(*with, item(1));
            assert_eq!(conflict.code(), "scope");
        }
        other => panic!("unexpected deferral: {other:?}"),
    }
    Ok(())
}

#[test]
fn an_exclusive_key_conflict_is_serialized() -> Fallible {
    let mut first = job(1)?;
    first.exclusive = vec![exclusive("Cargo.lock")];
    let mut second = job(2)?;
    second.exclusive = vec![exclusive("Cargo.lock")];

    let mut scheduler = scheduler_with(2, 2, 8)?;
    assert!(matches!(scheduler.enqueue(first, 0)?, Submission::Queued));
    assert!(matches!(scheduler.enqueue(second, 0)?, Submission::Queued));
    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    match scheduler_deferral(&schedule, item(2)) {
        DeferralReason::Conflict {
            item: with,
            conflict,
        } => {
            assert_eq!(*with, item(1));
            assert_eq!(conflict.code(), "exclusive");
        }
        other => panic!("unexpected deferral: {other:?}"),
    }
    Ok(())
}

#[test]
fn every_dispatch_carries_a_live_reservation() -> Fallible {
    let mut scheduler = scheduler_with(2, 2, 16)?;
    for n in 1..=2 {
        assert!(matches!(scheduler.enqueue(job(n)?, 0)?, Submission::Queued));
    }
    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 2);
    let snapshot = scheduler.snapshot();
    assert_eq!(snapshot.live, 2);
    assert_eq!(snapshot.reserved, 2_000);
    let ids: BTreeSet<_> = schedule
        .dispatched
        .iter()
        .map(|dispatch| dispatch.reservation)
        .collect();
    assert_eq!(ids.len(), 2, "two dispatches shared one reservation");
    for dispatch in &schedule.dispatched {
        let text = dispatch.reason.to_string();
        assert!(text.contains("ready"), "{text}");
        assert!(text.contains("weighted tokens reserved"), "{text}");
        assert!(text.contains("priority"), "{text}");
    }
    for dispatch in &schedule.dispatched {
        scheduler.finish(dispatch.item, Usage::default())?;
    }
    assert_eq!(scheduler.snapshot().live, 0);
    Ok(())
}

#[test]
fn a_full_queue_defers_and_hands_the_job_back() -> Fallible {
    let limits = Limits {
        max_subagents: 1,
        cores: 1,
        queue_capacity: 1,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::with_default_budget(limits)?;
    assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
    match scheduler.enqueue(job(2)?, 0)? {
        Submission::Deferred { job: held, reason } => {
            assert_eq!(held.id, item(2));
            assert_eq!(reason, DeferralReason::QueueFull);
        }
        Submission::Queued => panic!("a full queue admitted a second job"),
    }
    assert_eq!(scheduler.pending_len(), 1);

    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    scheduler.finish(item(1), Usage::default())?;
    assert!(matches!(scheduler.enqueue(job(2)?, 1)?, Submission::Queued));
    let next = scheduler.schedule(1)?;
    assert_eq!(next.dispatched.len(), 1);
    Ok(())
}

#[test]
fn a_reservation_that_does_not_fit_is_deferred_then_admitted() -> Fallible {
    let ledger = Ledger::new(PoolConfig::new(2, 1_000)?);
    let limits = Limits {
        max_subagents: 2,
        cores: 2,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::new(limits, ledger)?;
    let mut first = job(1)?;
    first.reserve_credits = 2;
    let mut second = job(2)?;
    second.reserve_credits = 2;
    assert!(matches!(scheduler.enqueue(first, 0)?, Submission::Queued));
    assert!(matches!(scheduler.enqueue(second, 0)?, Submission::Queued));

    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    assert_eq!(schedule.dispatched[0].reason.reserved, 2_000);
    match scheduler_deferral(&schedule, item(2)) {
        DeferralReason::Budget {
            requested,
            available,
        } => {
            assert_eq!(*requested, 2_000);
            assert_eq!(*available, 0);
        }
        other => panic!("unexpected deferral: {other:?}"),
    }
    assert_eq!(scheduler.snapshot().reserved, 2_000);

    scheduler.finish(item(1), Usage::default())?;
    assert_eq!(scheduler.snapshot().available, 2_000);
    let next = scheduler.schedule(1)?;
    assert_eq!(next.dispatched.len(), 1);
    assert_eq!(next.dispatched[0].item, item(2));
    Ok(())
}

#[test]
fn finishing_returns_the_unspent_remainder() -> Fallible {
    let mut scheduler = scheduler_with(1, 1, 8)?;
    assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    let settlement = scheduler.finish(
        item(1),
        Usage {
            input: 100,
            ..Usage::default()
        },
    )?;
    assert_eq!(settlement.reserved, 1_000);
    assert_eq!(settlement.actual, 400);
    assert_eq!(settlement.returned, 600);
    assert_eq!(scheduler.snapshot().spent, 400);
    assert_eq!(scheduler.snapshot().reserved, 0);
    Ok(())
}

#[test]
fn abandoning_a_run_refunds_the_whole_reservation() -> Fallible {
    let mut scheduler = scheduler_with(1, 1, 8)?;
    assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
    assert!(matches!(scheduler.schedule(0)?.dispatched.len(), 1));
    assert_eq!(scheduler.snapshot().reserved, 1_000);
    let refund = scheduler.abandon(item(1))?;
    assert_eq!(refund.returned, 1_000);
    assert_eq!(scheduler.snapshot().reserved, 0);
    assert_eq!(scheduler.running_len(), 0);
    Ok(())
}

#[test]
fn lanes_never_exceed_useful_cores() -> Fallible {
    let limits = Limits {
        max_subagents: 8,
        cores: 2,
        queue_capacity: 16,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::with_default_budget(limits)?;
    for n in 1..=4 {
        assert!(matches!(scheduler.enqueue(job(n)?, 0)?, Submission::Queued));
    }
    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 2);
    assert_eq!(schedule.deferred.len(), 2);
    for deferral in &schedule.deferred {
        assert_eq!(deferral.reason.code(), "no-lane");
    }
    Ok(())
}

#[test]
fn a_job_past_the_depth_ceiling_is_refused() -> Fallible {
    let limits = Limits {
        max_depth: 2,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::with_default_budget(limits)?;
    let mut deep = job(1)?;
    deep.depth = 3;
    assert_eq!(
        scheduler
            .enqueue(deep, 0)
            .err()
            .map(|refusal| refusal.code()),
        Some("too-deep")
    );
    let mut at_the_limit = job(2)?;
    at_the_limit.depth = 2;
    assert!(matches!(
        scheduler.enqueue(at_the_limit, 0)?,
        Submission::Queued
    ));
    Ok(())
}

#[test]
fn a_rate_limited_model_defers_then_admits_at_the_retry_tick() -> Fallible {
    let limits = Limits {
        max_subagents: 2,
        cores: 2,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::new(limits, Ledger::new(PoolConfig::new(100, 1_000)?))?;
    let bucket = replen_base::replen_scheduler::TokenBucket::new(1, 1, 10)?;
    scheduler.rate_mut().insert(model(), bucket);
    assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
    assert!(matches!(scheduler.enqueue(job(2)?, 0)?, Submission::Queued));

    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 1);
    match scheduler_deferral(&schedule, item(2)) {
        DeferralReason::RateLimited { retry_after } => assert_eq!(*retry_after, 10),
        other => panic!("unexpected deferral: {other:?}"),
    }
    assert_eq!(scheduler.snapshot().reserved, 1_000);
    scheduler.finish(item(1), Usage::default())?;

    let early = scheduler.schedule(5)?;
    assert_eq!(early.dispatched.len(), 0);
    let due = scheduler.schedule(10)?;
    assert_eq!(due.dispatched.len(), 1);
    assert_eq!(due.dispatched[0].item, item(2));
    Ok(())
}

#[test]
fn starvation_promotes_an_older_waiting_item() -> Fallible {
    let limits = Limits {
        max_subagents: 1,
        cores: 1,
        queue_capacity: 8,
        starvation_after: 20,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::with_default_budget(limits)?;
    assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
    let mut urgent = job(2)?;
    urgent.priority = Priority::new(1);
    assert!(matches!(scheduler.enqueue(urgent, 10)?, Submission::Queued));

    let schedule = scheduler.schedule(25)?;
    assert_eq!(schedule.dispatched.len(), 1);
    assert_eq!(schedule.dispatched[0].item, item(1));
    assert!(schedule.dispatched[0].reason.promoted);
    assert_eq!(schedule.dispatched[0].reason.priority, Priority::new(1));
    assert_eq!(schedule.dispatched[0].reason.waited, 25);
    assert_eq!(scheduler_deferral(&schedule, item(2)).code(), "no-lane");
    Ok(())
}

#[test]
fn a_passed_deadline_admits_nothing() -> Fallible {
    let limits = Limits {
        deadline: Some(10),
        ..Limits::default()
    };
    let mut scheduler = Scheduler::with_default_budget(limits)?;
    assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
    let schedule = scheduler.schedule(10)?;
    assert_eq!(schedule.dispatched.len(), 0);
    match scheduler_deferral(&schedule, item(1)) {
        DeferralReason::Deadline { at } => assert_eq!(*at, 10),
        other => panic!("unexpected deferral: {other:?}"),
    }
    assert_eq!(scheduler.snapshot().live, 0);
    Ok(())
}

#[test]
fn a_plan_ceiling_stops_one_dispatch_before_the_pool_would() -> Fallible {
    let limits = Limits {
        max_subagents: 3,
        cores: 3,
        ..Limits::default()
    };
    let mut scheduler = Scheduler::with_default_budget(limits)?;
    for n in 1..=3 {
        let mut item_job = job(n)?;
        item_job.plan_ceiling = 2;
        assert!(matches!(
            scheduler.enqueue(item_job, 0)?,
            Submission::Queued
        ));
    }
    let schedule = scheduler.schedule(0)?;
    assert_eq!(schedule.dispatched.len(), 2);
    match scheduler_deferral(&schedule, item(3)) {
        DeferralReason::PlanCeiling {
            requested,
            committed,
            ceiling,
        } => {
            assert_eq!(*requested, 1);
            assert_eq!(*committed, 2);
            assert_eq!(*ceiling, 2);
        }
        other => panic!("unexpected deferral: {other:?}"),
    }
    scheduler.finish(item(1), Usage::default())?;
    assert_eq!(scheduler.schedule(1)?.dispatched.len(), 1);
    Ok(())
}

fn scheduler_with(subagents: u32, cores: u32, queue: usize) -> Result<Scheduler, Box<dyn Error>> {
    let limits = Limits {
        max_subagents: subagents,
        cores,
        queue_capacity: queue,
        ..Limits::default()
    };
    Ok(Scheduler::new(
        limits,
        Ledger::new(PoolConfig::new(100, 1_000)?),
    )?)
}

fn scheduler_deferral(
    schedule: &replen_base::replen_scheduler::Schedule,
    id: ItemId,
) -> &DeferralReason {
    let Some(reason) = schedule.deferral(id) else {
        panic!("{id} was not deferred");
    };
    reason
}

fn job(n: u64) -> Result<Job, Box<dyn Error>> {
    let id = item(n);
    Ok(Job {
        id,
        plan: plan_id(),
        plan_ceiling: 1_000,
        attribution: Attribution::new(session(), "implementer")?
            .with_plan(plan_id())
            .with_item(id),
        model: model(),
        worktree: worktree(&format!("{WORKSPACE_MARKER}/worktrees/A6.8-test-{n}"))?,
        deps: Vec::new(),
        scope: Vec::new(),
        exclusive: Vec::new(),
        impact: ImpactSet::empty(),
        size: Size::M,
        effort: Effort::Medium,
        reserve_credits: 1,
        priority: Priority::NORMAL,
        depth: 1,
    })
}

fn assignment(n: u64) -> Result<Assignment, Box<dyn Error>> {
    Ok(Assignment::new(
        session(),
        "implementer",
        model(),
        worktree(&format!("{WORKSPACE_MARKER}/worktrees/A6.8-test-{n}"))?,
    ))
}

fn two_scope_plan() -> Result<Plan, Box<dyn Error>> {
    Ok(Plan::from_toml_str(TWO_SCOPE_PLAN)?)
}

fn ready_plan() -> Result<Plan, Box<dyn Error>> {
    Ok(Plan::from_toml_str(READY_PLAN)?)
}

const TWO_SCOPE_PLAN: &str = "\
version = \"1.0\"
id = \"plan_0000000000000000000000000a\"
name = \"a68\"
budget_ceiling = 100

[[item]]
id = \"item_00000000000000000000000001\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"the left file\"
acceptance = [\"true\"]
scope = [\"crates/a/**\"]
size = \"m\"
effort = \"medium\"
state = \"open\"

[[item]]
id = \"item_00000000000000000000000002\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"the right file\"
acceptance = [\"true\"]
scope = [\"crates/b/**\"]
size = \"m\"
effort = \"medium\"
state = \"open\"
";

const READY_PLAN: &str = "\
version = \"1.0\"
id = \"plan_0000000000000000000000000a\"
name = \"a68\"
budget_ceiling = 100

[[item]]
id = \"item_00000000000000000000000001\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"already done\"
acceptance = [\"true\"]
scope = [\"crates/a/**\"]
size = \"m\"
effort = \"medium\"
state = \"closed\"
outcome = \"done\"

[[item]]
id = \"item_00000000000000000000000002\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"ready\"
acceptance = [\"true\"]
scope = [\"crates/b/**\"]
deps = [\"item_00000000000000000000000001\"]
size = \"m\"
effort = \"medium\"
state = \"open\"

[[item]]
id = \"item_00000000000000000000000003\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"blocked by a decision\"
acceptance = [\"true\"]
scope = [\"crates/c/**\"]
blocked_by = \"waiting on the owner\"
size = \"m\"
effort = \"medium\"
state = \"open\"

[[item]]
id = \"item_00000000000000000000000004\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"depends on a cancellation\"
acceptance = [\"true\"]
scope = [\"crates/d/**\"]
deps = [\"item_00000000000000000000000005\"]
size = \"m\"
effort = \"medium\"
state = \"open\"

[[item]]
id = \"item_00000000000000000000000005\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"cancelled\"
acceptance = [\"true\"]
scope = [\"crates/e/**\"]
size = \"m\"
effort = \"medium\"
state = \"closed\"
outcome = \"cancelled\"

[[item]]
id = \"item_00000000000000000000000006\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"waits on another open item\"
acceptance = [\"true\"]
scope = [\"crates/f/**\"]
deps = [\"item_00000000000000000000000002\"]
size = \"m\"
effort = \"medium\"
state = \"open\"

[[item]]
id = \"item_00000000000000000000000007\"
plan = \"plan_0000000000000000000000000a\"
creator = \"plan\"
title = \"out of attempts\"
acceptance = [\"true\"]
scope = [\"crates/g/**\"]
attempts = 3
max_attempts = 3
size = \"m\"
effort = \"medium\"
state = \"open\"
";

fn registry_fixture() -> Subgraph {
    let a = node("crates/a/src/lib.rs");
    let b = node("crates/b/src/lib.rs");
    let registry = registry();
    Subgraph {
        nodes: vec![row(a.clone()), row(b.clone()), row(registry.clone())],
        edges: vec![edge(registry.clone(), a), edge(registry, b)],
        summary: Summary {
            matched: 3,
            returned: 3,
            edges: 2,
            edges_total: 2,
            ..Summary::default()
        },
    }
}

fn registry() -> NodeId {
    node("crates/core/src/registry.rs")
}

fn node(path: &str) -> NodeId {
    let project = match ProjectKey::parse("scheduler") {
        Ok(project) => project,
        Err(error) => panic!("the fixture project should parse: {error}"),
    };
    NodeId::file(&project, path)
}

fn row(id: NodeId) -> NodeRow {
    let path = id
        .as_str()
        .splitn(3, ':')
        .nth(2)
        .unwrap_or("unknown")
        .to_owned();
    NodeRow {
        id,
        kind: NodeKind::File,
        label: path.clone(),
        path: Some(path),
        line: None,
        span: None,
        symbols: Some(0),
        visibility: None,
        symbol_kind: None,
        labels: Vec::new(),
        coverage: CoverageStatus::Unknown,
        category: String::from("file"),
    }
}

fn edge(from: NodeId, to: NodeId) -> EdgeRow {
    EdgeRow {
        from,
        to,
        kind: String::from("imports"),
        confidence: String::from("resolved"),
        provenance: String::from("tree-sitter"),
    }
}

fn plan_id() -> PlanId {
    parse("plan_0000000000000000000000000a")
}

fn item(n: u64) -> ItemId {
    parse(&format!("item_{n:026}"))
}

fn session() -> SessionId {
    parse("sess_0000000000000000000000000a")
}

fn model() -> ModelKey {
    match ModelKey::new("synthetic", "deepseek-v4.1-flash") {
        Ok(model) => model,
        Err(error) => panic!("the fixture model should parse: {error}"),
    }
}

fn worktree(text: &str) -> Result<WorktreePath, Box<dyn Error>> {
    Ok(WorktreePath::parse(text)?)
}

fn glob(text: &str) -> Glob {
    match Glob::parse(text) {
        Ok(glob) => glob,
        Err(error) => panic!("the fixture glob `{text}` should parse: {error}"),
    }
}

fn exclusive(text: &str) -> ExclusiveKey {
    match ExclusiveKey::parse(text) {
        Ok(key) => key,
        Err(error) => panic!("the fixture key `{text}` should parse: {error}"),
    }
}

fn parse<T>(text: &str) -> T
where
    T: FromStr,
    T::Err: Display,
{
    match T::from_str(text) {
        Ok(value) => value,
        Err(error) => panic!("the fixture `{text}` should parse: {error}"),
    }
}
