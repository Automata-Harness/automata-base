// SPDX-License-Identifier: MIT OR Apache-2.0

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use replen_base::replen_plugins::HostEffect;
use replen_base::replen_plugins::automation::time::{self, CronSpec, Zone};
use replen_base::replen_plugins::automation::{
    Action, AttemptOutcome, Automation, AutomationEngine, AutomationPolicy, CatchUpPolicy,
    Condition, Enablement, FailureAction, OccurrenceDecision, Trigger, validate_automation,
};
use serde_json::json;

fn temp_engine(label: &str) -> (replen_base::replen_testkit::TempDir, AutomationEngine) {
    let dir = replen_base::replen_testkit::TempDir::new(label)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let root = dir.path().join("state");
    let engine = AutomationEngine::open(&root)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "engine open"));
    (dir, engine)
}

fn automation(id: &str, trigger: Trigger, action: Action, created_ms: u64) -> Automation {
    Automation {
        id: id.to_owned(),
        name: format!("Automation {id}"),
        description: String::new(),
        enabled: true,
        trigger,
        conditions: Vec::new(),
        action,
        policy: AutomationPolicy::default(),
        catch_up: CatchUpPolicy::default(),
        created_ms,
        updated_ms: created_ms,
    }
}

fn ok_executor(
    output: &str,
) -> impl Fn(
    &Automation,
    &replen_base::replen_plugins::automation::AutomationContext,
) -> Result<AttemptOutcome, String>
+ use<> {
    let output = output.to_owned();
    move |_automation, _context| {
        Ok(AttemptOutcome {
            output: json!({"message": output}),
            tokens_used: 10,
        })
    }
}

#[test]
fn schema_validation_rejects_invalid_automations_atomically() {
    let base = automation(
        "valid",
        Trigger::Cron {
            expression: "*/5 * * * *".to_owned(),
            timezone: "UTC".to_owned(),
        },
        Action::Prompt {
            text: "daily review".to_owned(),
            session: Some("sess-1".to_owned()),
            mode: "queue".to_owned(),
        },
        1_000,
    );
    validate_automation(&base).unwrap_or_else(|error| panic!("{}: {error:?}", "valid automation"));

    let mut bad = base.clone();
    bad.id = "Bad ID".to_owned();
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.name = String::new();
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.trigger = Trigger::Cron {
        expression: "61 * * * *".to_owned(),
        timezone: "UTC".to_owned(),
    };
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.trigger = Trigger::Cron {
        expression: "0 * * * *".to_owned(),
        timezone: "Mars/Olympus".to_owned(),
    };
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.trigger = Trigger::Event {
        topic: "unknown.topic".to_owned(),
        filters: BTreeMap::new(),
    };
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.trigger = Trigger::Interval { seconds: 30 };
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.action = Action::Prompt {
        text: "x".repeat(5_000),
        session: None,
        mode: "queue".to_owned(),
    };
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.action = Action::PluginCommand {
        id: "Bad Command".to_owned(),
        context: json!({}),
    };
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.policy.timeout_ms = 10;
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.policy.max_retries = 9;
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.conditions.push(Condition::FieldEquals {
        field: "bad field".to_owned(),
        value: "x".to_owned(),
    });
    assert!(validate_automation(&bad).is_err());
    bad = base.clone();
    bad.action = Action::HostEffect {
        effect: HostEffect::Notify {
            text: "n".repeat(5_000),
        },
    };
    assert!(validate_automation(&bad).is_err());

    let unknown = serde_json::from_value::<Automation>(json!({
        "id": "x", "name": "x", "trigger": {"type": "manual"},
        "action": {"type": "host_effect", "effect": {"type": "run_script", "path": "/tmp/x"}}
    }));
    assert!(unknown.is_err());
    let (dir, mut engine) = temp_engine("automation-invalid");
    assert!(engine.upsert(bad).is_err());
    assert!(engine.upsert(base).is_ok());
    assert_eq!(engine.automations().len(), 1);
    drop(dir);
}

#[test]
fn cron_helpers_validate_fields_and_match_local_time() {
    let spec = CronSpec::parse("*/15 9-17 * * 1-5")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "cron"));
    let zone = Zone::Utc;
    let monday = time::utc_ms(2026, 3, 23, 9, 30) / 60_000;
    assert!(spec.matches(
        i64::try_from(monday).unwrap_or_else(|error| panic!("{error:?}")),
        zone
    ));
    let sunday = time::utc_ms(2026, 3, 22, 9, 30) / 60_000;
    assert!(!spec.matches(
        i64::try_from(sunday).unwrap_or_else(|error| panic!("{error:?}")),
        zone
    ));
    for bad in [
        "",
        "* * * *",
        "* * * * * *",
        "60 * * * *",
        "* 24 * * *",
        "* * 0 * *",
        "* * * 13 *",
        "* * * * 8",
        "*/0 * * * *",
        "1-2-3 * * * *",
    ] {
        assert!(CronSpec::parse(bad).is_err(), "accepted bad cron {bad}");
    }
    assert!(CronSpec::parse("0 0 1 1 0").is_ok());
    assert!(CronSpec::parse("5/15 * * * 7").is_ok());
    let next = time::next_cron_minute(
        &spec,
        zone,
        i64::try_from(monday).unwrap_or_else(|error| panic!("{error:?}")),
    );
    assert!(next.is_some());
}

#[test]
fn cron_dst_spring_forward_skips_nonexistent_and_fall_back_fires_once() {
    let (dir, mut engine) = temp_engine("automation-dst");
    let spring_start = time::utc_ms(2026, 3, 29, 0, 0);
    let spring_end = time::utc_ms(2026, 3, 29, 23, 59);
    let mut spring = automation(
        "spring",
        Trigger::Cron {
            expression: "30 2 * * *".to_owned(),
            timezone: "Europe/Berlin".to_owned(),
        },
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "spring".to_owned(),
            },
        },
        spring_start,
    );
    spring.catch_up = CatchUpPolicy::All;
    engine
        .upsert(spring)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert spring"));
    let calls = AtomicU32::new(0);
    let report = engine
        .tick(
            spring_end,
            &|_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(AttemptOutcome {
                    output: json!({"ok": true}),
                    tokens_used: 1,
                })
            },
            None,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "spring tick"));
    assert_eq!(
        report.succeeded, 0,
        "02:30 local does not exist on spring forward"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    engine
        .set_enabled("spring", Enablement::Disabled)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "disable spring"));

    let fall_start = time::utc_ms(2026, 10, 25, 0, 0);
    let fall_end = time::utc_ms(2026, 10, 25, 3, 0);
    let mut fall = automation(
        "fall",
        Trigger::Cron {
            expression: "30 2 * * *".to_owned(),
            timezone: "Europe/Berlin".to_owned(),
        },
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "fall".to_owned(),
            },
        },
        fall_start,
    );
    fall.catch_up = CatchUpPolicy::All;
    engine
        .upsert(fall)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert fall"));
    let fall_calls = AtomicU32::new(0);
    let report = engine
        .tick(
            fall_end,
            &|_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
                fall_calls.fetch_add(1, Ordering::Relaxed);
                Ok(AttemptOutcome {
                    output: json!({"ok": true}),
                    tokens_used: 1,
                })
            },
            None,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "fall tick"));
    assert_eq!(
        fall_calls.load(Ordering::Relaxed),
        1,
        "repeated local 02:30 fires only once"
    );
    assert_eq!(report.succeeded, 1);
    let fall_runs: Vec<_> = engine
        .runs()
        .into_iter()
        .filter(|run| run.automation_id == "fall")
        .collect();
    assert_eq!(fall_runs.len(), 1);
    let local = time::local_parts(
        i64::try_from(fall_runs[0].scheduled_ms / 60_000)
            .unwrap_or_else(|error| panic!("{error:?}")),
        Zone::EuropeBerlin,
    );
    assert_eq!((local.3, local.4), (2, 30));
    drop(dir);
}

#[test]
fn catch_up_policies_handle_missed_intervals_and_pause_resume() {
    let (dir, mut engine) = temp_engine("automation-catchup");
    let created = 1_000_000_u64;
    for (id, policy) in [
        ("skip", CatchUpPolicy::Skip),
        ("once", CatchUpPolicy::RunOnce),
        ("all", CatchUpPolicy::All),
    ] {
        let mut item = automation(
            id,
            Trigger::Interval { seconds: 60 },
            Action::HostEffect {
                effect: HostEffect::Notify {
                    text: id.to_owned(),
                },
            },
            created,
        );
        item.catch_up = policy;
        engine
            .upsert(item)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert interval"));
    }
    let now = created + 5 * 60_000;
    let counts = std::sync::Mutex::new(BTreeMap::<String, u32>::new());
    let report = engine
        .tick(
            now,
            &|automation: &Automation,
              _: &replen_base::replen_plugins::automation::AutomationContext| {
                *counts
                    .lock()
                    .unwrap_or_else(|error| panic!("{error:?}"))
                    .entry(automation.id.clone())
                    .or_default() += 1;
                Ok(AttemptOutcome {
                    output: json!({"fired": automation.id}),
                    tokens_used: 1,
                })
            },
            None,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "catchup tick"));
    let counts = counts
        .into_inner()
        .unwrap_or_else(|error| panic!("{error:?}"));
    assert!(!counts.contains_key("skip"), "skip discards missed backlog");
    assert_eq!(counts.get("once").copied().unwrap_or(0), 1);
    assert_eq!(counts.get("all").copied().unwrap_or(0), 5);
    assert_eq!(report.skipped_missed, 9);

    let skipped = engine
        .runs()
        .into_iter()
        .filter(|run| run.automation_id == "skip")
        .count();
    assert_eq!(skipped, 0);
    assert!(engine.next_run_ms("all", now).is_some());

    engine
        .pause()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "pause"));
    let paused = engine
        .tick(now + 60_000, &ok_executor("paused"), None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "paused tick"));
    assert!(paused.paused);
    assert_eq!(paused.queued, 0);
    assert!(
        engine
            .run_now("all", now + 60_000, &ok_executor("manual"), None)
            .is_err()
    );
    engine
        .resume()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "resume"));
    let after_resume = engine
        .tick(now + 120_000, &ok_executor("resumed"), None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "resume tick"));
    assert!(!after_resume.paused);
    assert!(after_resume.queued >= 1, "resumed schedule catches up");
    drop(dir);
}

#[test]
fn event_triggers_match_filters_conditions_and_deduplicate_event_ids() {
    let (dir, mut engine) = temp_engine("automation-events");
    let mut item = automation(
        "ci-failure",
        Trigger::Event {
            topic: "tool.completed".to_owned(),
            filters: BTreeMap::from([(String::from("status"), String::from("failed"))]),
        },
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "ci failed".to_owned(),
            },
        },
        0,
    );
    item.conditions = vec![Condition::FieldEquals {
        field: "tool.name".to_owned(),
        value: "cargo".to_owned(),
    }];
    engine
        .upsert(item)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert event automation"));
    let calls = AtomicU32::new(0);
    let executor =
        |_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(AttemptOutcome {
                output: json!({"prompt": "fix ci"}),
                tokens_used: 5,
            })
        };
    let payload = json!({"status": "failed", "tool": {"name": "cargo"}});
    let first = engine
        .fire_event(
            "evt-1",
            "tool.completed",
            payload.clone(),
            1_000,
            &executor,
            None,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "first event"));
    assert_eq!(first.queued, 1);
    assert_eq!(first.succeeded, 1);
    let duplicate = engine
        .fire_event("evt-1", "tool.completed", payload, 1_000, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "duplicate event"));
    assert_eq!(duplicate.queued, 0);
    assert_eq!(duplicate.succeeded, 0);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let filtered = engine
        .fire_event(
            "evt-2",
            "tool.completed",
            json!({"status": "failed", "tool": {"name": "python"}}),
            2_000,
            &executor,
            None,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "filtered event"));
    assert_eq!(filtered.queued, 0);
    assert!(
        engine
            .fire_event("", "tool.completed", json!({}), 3_000, &executor, None)
            .is_err()
    );
    assert!(
        engine
            .fire_event("evt-3", "unknown.topic", json!({}), 3_000, &executor, None)
            .is_err()
    );
    assert!(
        engine
            .fire_event(
                "evt-4",
                "tool.completed",
                json!({"blob": "x".repeat(20_000)}),
                3_000,
                &executor,
                None,
            )
            .is_err()
    );
    assert_eq!(engine.runs().len(), 1);
    assert_eq!(engine.runs()[0].status, "succeeded");
    drop(dir);
}

#[test]
fn approval_gate_and_denial_control_risky_occurrences() {
    let (dir, mut engine) = temp_engine("automation-approval");
    let mut item = automation(
        "risky",
        Trigger::Manual,
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "approved action".to_owned(),
            },
        },
        0,
    );
    item.policy.requires_approval = true;
    engine
        .upsert(item)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert risky"));
    let calls = AtomicU32::new(0);
    let executor =
        |_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(AttemptOutcome {
                output: json!({"approved": true}),
                tokens_used: 0,
            })
        };
    let awaiting = engine
        .run_now("risky", 1_000, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "run now awaiting"));
    assert_eq!(awaiting.awaiting_approval, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let pending = engine.pending_approvals();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "risky@manual@1000");
    assert_eq!(engine.runs()[0].status, "awaiting_approval");
    engine
        .approve_occurrence("risky@manual@1000", OccurrenceDecision::Deny)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "deny approval"));
    let denied = engine
        .tick(1_000, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "denied tick"));
    assert_eq!(denied.succeeded, 0);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        engine
            .occurrence("risky@manual@1000")
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .state,
        replen_base::replen_plugins::automation::OccurrenceState::Denied
    );

    let _ = engine
        .run_now("risky", 2_000, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "second run awaiting"));
    engine
        .approve_occurrence("risky@manual@2000", OccurrenceDecision::Approve)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "approve"));
    let ran = engine
        .tick(2_000, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "approved tick"));
    assert_eq!(ran.succeeded, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(
        engine
            .approve_occurrence("missing", OccurrenceDecision::Approve)
            .is_err()
    );
    drop(dir);
}

#[test]
fn quota_and_budget_admission_refuse_before_execution() {
    let (dir, mut engine) = temp_engine("automation-quota");
    let mut quota = automation(
        "quota",
        Trigger::Manual,
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "quota".to_owned(),
            },
        },
        0,
    );
    quota.policy.max_runs_per_hour = 1;
    engine
        .upsert(quota)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert quota"));
    let hour = 10 * 3_600_000_u64;
    let calls = AtomicU32::new(0);
    let executor =
        |_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(AttemptOutcome {
                output: json!({"ok": true}),
                tokens_used: 10,
            })
        };
    engine
        .run_now("quota", hour, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "first quota run"));
    let refused = engine
        .run_now("quota", hour + 1_000, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "quota refusal report"));
    assert_eq!(refused.refused, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        engine
            .occurrence("quota@manual@36001000")
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .state,
        replen_base::replen_plugins::automation::OccurrenceState::Denied
    );
    engine
        .run_now("quota", hour + 3_600_000, &executor, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "next hour allowed"));
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    let mut budgeted = automation(
        "budgeted",
        Trigger::Interval { seconds: 60 },
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "budgeted".to_owned(),
            },
        },
        0,
    );
    budgeted.catch_up = CatchUpPolicy::All;
    budgeted.policy.max_tokens_per_run = 100;
    engine
        .upsert(budgeted)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert budgeted"));
    let report = engine
        .tick(
            120_000,
            &|_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
                Ok(AttemptOutcome {
                    output: json!({"ok": true}),
                    tokens_used: 100,
                })
            },
            Some(100),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "budget tick"));
    assert_eq!(report.succeeded, 1);
    assert_eq!(report.refused, 1);
    assert_eq!(report.tokens_used, 100);
    assert_eq!(report.tokens_reserved, 100);
    drop(dir);
}

fn verify_retries(engine: &mut AutomationEngine) {
    let mut retry = automation(
        "retry",
        Trigger::Manual,
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "retry".to_owned(),
            },
        },
        0,
    );
    retry.policy.max_retries = 1;
    engine
        .upsert(retry)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert retry"));
    let attempts = AtomicU32::new(0);
    let flaky = |_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
        if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
            Err(String::from("transient plugin failure"))
        } else {
            Ok(AttemptOutcome {
                output: json!({"recovered": true}),
                tokens_used: 1,
            })
        }
    };
    let first = engine
        .run_now("retry", 1_000, &flaky, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "first attempt"));
    assert_eq!(first.retried, 1);
    assert_eq!(first.failed, 0);
    assert_eq!(engine.runs()[0].status, "retrying");
    let second = engine
        .tick(1_000, &flaky, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "retry tick"));
    assert_eq!(second.succeeded, 1);
    let runs: Vec<_> = engine
        .runs()
        .into_iter()
        .filter(|run| run.automation_id == "retry")
        .collect();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "succeeded");
    assert_eq!(runs[0].attempts, 2);
}

fn verify_dead_letter(engine: &mut AutomationEngine) {
    let mut dead = automation(
        "dead",
        Trigger::Manual,
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "dead".to_owned(),
            },
        },
        0,
    );
    dead.policy.max_retries = 1;
    dead.policy.on_failure = FailureAction::Disable;
    engine
        .upsert(dead)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert dead"));
    let fail = |_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
        Err(String::from("permanent failure"))
    };
    engine
        .run_now("dead", 1_000, &fail, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "dead first"));
    let failed = engine
        .tick(1_000, &fail, None)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "dead final"));
    assert_eq!(failed.failed, 1);
    assert_eq!(failed.disabled, 1);
    assert!(
        !engine
            .get("dead")
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .enabled
    );
    assert!(engine.run_now("dead", 2_000, &fail, None).is_err());
    let dead_runs: Vec<_> = engine
        .runs()
        .into_iter()
        .filter(|run| run.automation_id == "dead")
        .collect();
    assert_eq!(
        dead_runs
            .last()
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .status,
        "failed"
    );
    assert_eq!(
        dead_runs
            .last()
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .attempts,
        2
    );
}

fn verify_panic_caught(engine: &mut AutomationEngine) {
    let mut panics = automation(
        "panics",
        Trigger::Manual,
        Action::HostEffect {
            effect: HostEffect::Notify {
                text: "panic".to_owned(),
            },
        },
        0,
    );
    panics.policy.on_failure = FailureAction::Keep;
    engine
        .upsert(panics)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert panics"));
    let panicked = engine
        .run_now(
            "panics",
            1_000,
            &|_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
                panic!("executor crashed");
            },
            None,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "panic caught as failure"));
    assert_eq!(panicked.failed, 1);
    assert!(
        engine
            .get("panics")
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .enabled
    );
}

fn verify_crash_recovery() {
    let crash_dir = replen_base::replen_testkit::TempDir::new("automation-crash")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp"));
    let root = crash_dir.path().join("state");
    let state_dir = root.join("automations");
    std::fs::create_dir_all(&state_dir)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "state dir"));
    std::fs::write(
        state_dir.join("state.json"),
        json!({
            "schema_version": 1,
            "automations": {
                "crash": {
                    "id": "crash",
                    "name": "Crash recovery",
                    "enabled": true,
                    "trigger": {"type": "interval", "seconds": 60},
                    "action": {"type": "host_effect", "effect": {"type": "notify", "text": "recover"}},
                    "policy": {"max_retries": 1, "timeout_ms": 1000},
                    "catch_up": "all",
                    "created_ms": 0,
                    "updated_ms": 0
                }
            },
            "occurrences": {
                "crash@interval@60000": {
                    "id": "crash@interval@60000",
                    "automation_id": "crash",
                    "scheduled_ms": 60000,
                    "state": "running",
                    "attempts": 1,
                    "trigger": "schedule"
                }
            },
            "runs": [{
                "id": "crash@interval@60000",
                "automation_id": "crash",
                "occurrence_id": "crash@interval@60000",
                "scheduled_ms": 60000,
                "status": "running",
                "attempts": 1,
                "trigger": "schedule"
            }],
            "schedule": {"crash": {"last_check_ms": 60000}}
        })
        .to_string(),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "write crash state"));
    let mut recovered = AutomationEngine::open(&root)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "reopen recovered"));
    assert_eq!(
        recovered
            .occurrence("crash@interval@60000")
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .state,
        replen_base::replen_plugins::automation::OccurrenceState::Retry
    );
    assert_eq!(recovered.runs()[0].status, "failed");
    let calls = AtomicU32::new(0);
    let report = recovered
        .tick(
            60_000,
            &|_: &Automation, _: &replen_base::replen_plugins::automation::AutomationContext| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(AttemptOutcome {
                    output: json!({"recovered": true}),
                    tokens_used: 1,
                })
            },
            None,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "recovery tick"));
    assert_eq!(report.succeeded, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let runs = recovered.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "succeeded");
    assert_eq!(runs[0].attempts, 2);
    let again = AutomationEngine::open(&root)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "reopen settled"));
    assert_eq!(again.runs().len(), 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    drop(crash_dir);
}

#[test]
fn retries_dead_letter_panics_and_crash_recovery_are_idempotent() {
    let (dir, mut engine) = temp_engine("automation-retry");
    verify_retries(&mut engine);
    verify_dead_letter(&mut engine);
    verify_panic_caught(&mut engine);
    drop(dir);
    verify_crash_recovery();
}

#[test]
fn deterministic_fuzz_samples_reject_bad_cron_timezones_and_actions() {
    let mut seed = 0x1234_5678_u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        seed
    };
    for _ in 0..64 {
        let a = next() % 1_000;
        let b = next() % 1_000;
        let bad_cron = format!("{a} {b} * * * *");
        assert!(CronSpec::parse(&bad_cron).is_err());
        let bad_minute = format!("{} * * * *", 60 + (next() % 100));
        assert!(CronSpec::parse(&bad_minute).is_err());
        let bad_zone = format!("Invalid/{}", next());
        assert!(Zone::parse(&bad_zone).is_none());
        let mut item = automation(
            "fuzz",
            Trigger::Cron {
                expression: "0 * * * *".to_owned(),
                timezone: bad_zone,
            },
            Action::PluginCommand {
                id: format!("Bad!{}", next()),
                context: json!({}),
            },
            0,
        );
        assert!(validate_automation(&item).is_err());
        item.trigger = Trigger::Manual;
        assert!(validate_automation(&item).is_err());
        let malformed: Result<Automation, _> = serde_json::from_value(json!({
            "id": "fuzz",
            "name": "fuzz",
            "trigger": {"type": "manual", "unexpected": a},
            "action": {"type": "host_effect", "effect": {"type": "unknown_effect"}}
        }));
        assert!(malformed.is_err());
    }
}
