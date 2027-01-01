// SPDX-License-Identifier: MIT OR Apache-2.0
use std::sync::{Arc, Mutex};

use replen_base::replen_session::terminal::{
    MAIN_TERMINAL_ID, TERMINAL_REGISTRY_SCHEMA, TerminalCreate, TerminalError, TerminalKind,
    TerminalLimits, TerminalRegistry, TerminalState, TerminalTombstone,
};

#[test]
fn default_main_id_grammar_and_duplicate_ids_are_enforced() {
    let mut registry = TerminalRegistry::new("chat_1", 1_000)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "registry"));
    let main = registry
        .terminal(MAIN_TERMINAL_ID)
        .unwrap_or_else(|| panic!("{}", "default main"));
    assert_eq!(main.id, "main");
    assert_eq!(main.chat_session_id, "chat_1");
    assert_eq!(main.owner_chat_session_id, "chat_1");
    assert_eq!(main.kind, TerminalKind::Python);
    assert_eq!(main.state, TerminalState::Idle);
    assert_eq!(main.created_at_ms, 1_000);
    assert_eq!(registry.len(), 1);

    let owner_status = registry
        .status("chat_1", "main")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "owner status"));
    assert!(!owner_status.read_only);
    let observer_status = registry
        .status("chat_observer", "main")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "observer status"));
    assert!(observer_status.read_only);

    for invalid in [
        "",
        "Main",
        "1main",
        "bad id",
        "bad/id",
        "bad.id",
        "_main",
        "-main",
        &"a".repeat(33),
    ] {
        let error = registry
            .create(
                "chat_1",
                TerminalCreate::new(invalid, TerminalKind::Python),
                1_001,
            )
            .err()
            .unwrap_or_else(|| panic!("{}", "invalid id refused"));
        assert!(
            matches!(error, TerminalError::InvalidId(_)),
            "{invalid:?}: {error:?}"
        );
        assert!(error.to_string().starts_with("terminal.invalid_id:"));
    }

    let reserved = registry
        .create(
            "chat_1",
            TerminalCreate::new("main", TerminalKind::Python),
            1_002,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "main is reserved"));
    assert!(matches!(reserved, TerminalError::InvalidId(_)));
    assert_eq!(registry.len(), 1);

    let created = registry
        .create(
            "chat_1",
            TerminalCreate::new("worker", TerminalKind::Program).with_purpose("build checks"),
            1_003,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "create worker"));
    assert_eq!(created.id, "worker");
    assert_eq!(created.kind, TerminalKind::Program);
    assert_eq!(created.purpose, "build checks");
    assert_eq!(created.state, TerminalState::Idle);
    assert_eq!(created.chat_session_id, "chat_1");
    assert_eq!(created.owner_chat_session_id, "chat_1");

    let duplicate = registry
        .create(
            "chat_1",
            TerminalCreate::new("worker", TerminalKind::Python),
            1_004,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "duplicate refused"));
    assert_eq!(duplicate, TerminalError::IdExists("worker".to_owned()));
    assert_eq!(registry.len(), 2);
}

#[test]
fn duplicate_create_race_produces_exactly_one_winner() {
    let registry = TerminalRegistry::new("chat_race", 0)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "registry"));
    let shared = Arc::new(Mutex::new(registry));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let shared = Arc::clone(&shared);
        handles.push(std::thread::spawn(move || {
            let mut registry = shared
                .lock()
                .unwrap_or_else(|error| panic!("{}: {error:?}", "lock"));
            registry.create(
                "chat_race",
                TerminalCreate::new("worker", TerminalKind::Python),
                10,
            )
        }));
    }
    let results: Vec<Result<_, _>> = handles
        .into_iter()
        .map(|handle| {
            handle
                .join()
                .unwrap_or_else(|error| panic!("{}: {error:?}", "thread join"))
        })
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(TerminalError::IdExists(id)) if id == "worker"))
            .count(),
        1
    );
    assert_eq!(
        shared
            .lock()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "lock"))
            .len(),
        2
    );
}

#[test]
fn batch_create_and_quota_failures_are_atomic() {
    let limits = TerminalLimits {
        max_terminals: 3,
        max_purpose_chars: 16,
    };
    let mut registry = TerminalRegistry::with_limits("chat_quota", limits, 100)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "registry"));
    let created = registry
        .create_many(
            "chat_quota",
            [
                TerminalCreate::new("helper", TerminalKind::Python).with_purpose("helper"),
                TerminalCreate::new("worker", TerminalKind::Program).with_purpose("worker"),
            ],
            200,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "batch create"));
    assert_eq!(
        created
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        vec!["helper", "worker"]
    );
    assert_eq!(registry.len(), 3);
    assert_eq!(registry.snapshot("chat_quota").len(), 3);

    let overflow = registry
        .create(
            "chat_quota",
            TerminalCreate::new("extra", TerminalKind::Python),
            300,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "quota refused"));
    assert_eq!(overflow, TerminalError::LimitReached { limit: 3 });
    assert!(registry.terminal("extra").is_none());
    assert_eq!(registry.len(), 3);
    assert_eq!(registry.tombstones().count(), 0);

    let tight = TerminalLimits {
        max_terminals: 2,
        max_purpose_chars: 16,
    };
    let mut atomic = TerminalRegistry::with_limits("chat_atomic", tight, 100)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "registry"));
    let refused = atomic
        .create_many(
            "chat_atomic",
            [
                TerminalCreate::new("one", TerminalKind::Python),
                TerminalCreate::new("two", TerminalKind::Python),
            ],
            200,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "batch quota refused"));
    assert_eq!(refused, TerminalError::LimitReached { limit: 2 });
    assert_eq!(atomic.len(), 1);
    assert!(atomic.terminal("one").is_none());
    assert!(atomic.terminal("two").is_none());

    let duplicate_batch = atomic
        .create_many(
            "chat_atomic",
            [
                TerminalCreate::new("dup", TerminalKind::Python),
                TerminalCreate::new("dup", TerminalKind::Python),
            ],
            300,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "batch duplicate refused"));
    assert_eq!(duplicate_batch, TerminalError::IdExists("dup".to_owned()));
    assert_eq!(atomic.len(), 1);
    assert!(atomic.terminal("dup").is_none());
}

#[test]
fn purpose_update_is_owner_only_bounded_and_visible_in_status_and_snapshot() {
    let mut registry = TerminalRegistry::new("chat_owner", 100)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "registry"));
    registry
        .create(
            "chat_owner",
            TerminalCreate::new("worker", TerminalKind::Python).with_purpose("initial"),
            200,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "create"));

    for error in [
        registry
            .create(
                "chat_other",
                TerminalCreate::new("intruder", TerminalKind::Python),
                300,
            )
            .err()
            .unwrap_or_else(|| panic!("{}", "observer create refused")),
        registry
            .update_purpose("chat_other", "worker", "hijacked")
            .err()
            .unwrap_or_else(|| panic!("{}", "observer update refused")),
        registry
            .terminate(
                "chat_other",
                "worker",
                "not owner",
                "session://chat_owner/main#1",
                300,
            )
            .err()
            .unwrap_or_else(|| panic!("{}", "observer terminate refused")),
    ] {
        assert!(matches!(error, TerminalError::ReadOnly { .. }), "{error:?}");
        assert!(error.to_string().starts_with("terminal.read_only:"));
    }

    let updated = registry
        .update_purpose("chat_owner", "worker", "review terminal")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "owner update"));
    assert_eq!(updated.terminal.purpose, "review terminal");
    assert!(!updated.read_only);
    let status = registry
        .status("chat_owner", "worker")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "status"));
    assert_eq!(status.terminal.purpose, "review terminal");
    let owner_snapshot = registry.snapshot("chat_owner");
    let worker = owner_snapshot
        .iter()
        .find(|entry| entry.terminal.id == "worker")
        .unwrap_or_else(|| panic!("{}", "worker snapshot"));
    assert_eq!(worker.terminal.purpose, "review terminal");
    assert!(!worker.read_only);
    let observer_snapshot = registry.snapshot("chat_other");
    assert!(observer_snapshot.iter().all(|entry| entry.read_only));
    assert!(
        observer_snapshot
            .iter()
            .any(|entry| entry.terminal.purpose == "review terminal")
    );

    let too_long = "x".repeat(129);
    let error = registry
        .update_purpose("chat_owner", "worker", &too_long)
        .err()
        .unwrap_or_else(|| panic!("{}", "purpose bound refused"));
    assert!(matches!(error, TerminalError::InvalidArgument(_)));
    assert_eq!(
        registry
            .status("chat_owner", "worker")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "status"))
            .terminal
            .purpose,
        "review terminal"
    );
    let control = registry
        .update_purpose("chat_owner", "worker", "line\nbreak")
        .err()
        .unwrap_or_else(|| panic!("{}", "control purpose refused"));
    assert!(matches!(control, TerminalError::InvalidArgument(_)));
}

fn terminate_worker(registry: &mut TerminalRegistry) -> TerminalTombstone {
    registry
        .create(
            "chat_persist",
            TerminalCreate::new("worker", TerminalKind::Python),
            200,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "create"));
    let tombstone = registry
        .terminate(
            "chat_persist",
            "worker",
            "user requested",
            "session://chat_persist/main#run_7",
            300,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "terminate"));
    assert_eq!(tombstone.id, "worker");
    assert_eq!(tombstone.chat_session_id, "chat_persist");
    assert_eq!(tombstone.kind, TerminalKind::Python);
    assert_eq!(tombstone.reason, "user requested");
    assert_eq!(tombstone.terminated_at_ms, 300);
    assert_eq!(
        tombstone.transcript_ref,
        "session://chat_persist/main#run_7"
    );
    assert!(registry.terminal("worker").is_none());
    assert!(registry.tombstone("worker").is_some());
    tombstone
}

#[test]
fn terminated_ids_are_tombstoned_and_survive_serialization_restart() {
    let mut registry = TerminalRegistry::new("chat_persist", 100)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "registry"));
    terminate_worker(&mut registry);

    let retired = registry
        .create(
            "chat_persist",
            TerminalCreate::new("worker", TerminalKind::Python),
            400,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "retired id refused"));
    assert_eq!(
        retired,
        TerminalError::Terminated {
            id: "worker".to_owned(),
            reason: "user requested".to_owned(),
        }
    );
    assert!(retired.to_string().starts_with("terminal.terminated:"));
    assert!(matches!(
        registry.status("chat_persist", "worker"),
        Err(TerminalError::Terminated { .. })
    ));
    assert_eq!(
        registry
            .status("chat_persist", "missing")
            .err()
            .unwrap_or_else(|| panic!("{}", "missing")),
        TerminalError::NotFound("missing".to_owned())
    );
    assert_eq!(
        registry
            .terminate(
                "chat_persist",
                "missing",
                "missing",
                "session://chat_persist/main#0",
                401,
            )
            .err()
            .unwrap_or_else(|| panic!("{}", "missing terminate")),
        TerminalError::NotFound("missing".to_owned())
    );
    assert!(matches!(
        registry.terminate(
            "chat_persist",
            "worker",
            "again",
            "session://chat_persist/main#0",
            402,
        ),
        Err(TerminalError::Terminated { .. })
    ));

    let json = registry
        .to_json()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "serialize"));
    assert!(json.contains(TERMINAL_REGISTRY_SCHEMA));
    let mut restarted = TerminalRegistry::from_json(&json)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "restart registry"));
    assert_eq!(restarted.len(), 1);
    assert_eq!(
        restarted
            .tombstone("worker")
            .unwrap_or_else(|| panic!("{}", "tombstone persists"))
            .transcript_ref,
        "session://chat_persist/main#run_7"
    );
    let after_restart = restarted
        .create(
            "chat_persist",
            TerminalCreate::new("worker", TerminalKind::Python),
            500,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "retired id stays retired"));
    assert!(matches!(after_restart, TerminalError::Terminated { .. }));
    let main_reserved = restarted
        .create(
            "chat_persist",
            TerminalCreate::new("main", TerminalKind::Python),
            501,
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "main remains reserved"));
    assert!(matches!(main_reserved, TerminalError::InvalidId(_)));

    let bad_schema = json.replace(TERMINAL_REGISTRY_SCHEMA, "replen.terminal-registry.v0");
    assert!(matches!(
        TerminalRegistry::from_json(&bad_schema),
        Err(TerminalError::Json(_))
    ));
}
