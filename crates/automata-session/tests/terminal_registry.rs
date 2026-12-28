// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::items_after_statements
)]
use std::sync::{Arc, Mutex};

use automata_session::terminal::{
    MAIN_TERMINAL_ID, TERMINAL_REGISTRY_SCHEMA, TerminalCreate, TerminalError, TerminalKind,
    TerminalLimits, TerminalRegistry, TerminalState,
};

#[test]
fn default_main_id_grammar_and_duplicate_ids_are_enforced() {
    let mut registry = TerminalRegistry::new("chat_1", 1_000).expect("registry");
    let main = registry.terminal(MAIN_TERMINAL_ID).expect("default main");
    assert_eq!(main.id, "main");
    assert_eq!(main.chat_session_id, "chat_1");
    assert_eq!(main.owner_chat_session_id, "chat_1");
    assert_eq!(main.kind, TerminalKind::Python);
    assert_eq!(main.state, TerminalState::Idle);
    assert_eq!(main.created_at_ms, 1_000);
    assert_eq!(registry.len(), 1);

    let owner_status = registry.status("chat_1", "main").expect("owner status");
    assert!(!owner_status.read_only);
    let observer_status = registry
        .status("chat_observer", "main")
        .expect("observer status");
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
            .expect_err("invalid id refused");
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
        .expect_err("main is reserved");
    assert!(matches!(reserved, TerminalError::InvalidId(_)));
    assert_eq!(registry.len(), 1);

    let created = registry
        .create(
            "chat_1",
            TerminalCreate::new("worker", TerminalKind::Program).with_purpose("build checks"),
            1_003,
        )
        .expect("create worker");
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
        .expect_err("duplicate refused");
    assert_eq!(duplicate, TerminalError::IdExists("worker".to_owned()));
    assert_eq!(registry.len(), 2);
}

#[test]
fn duplicate_create_race_produces_exactly_one_winner() {
    let registry = TerminalRegistry::new("chat_race", 0).expect("registry");
    let shared = Arc::new(Mutex::new(registry));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let shared = Arc::clone(&shared);
        handles.push(std::thread::spawn(move || {
            let mut registry = shared.lock().expect("lock");
            registry.create(
                "chat_race",
                TerminalCreate::new("worker", TerminalKind::Python),
                10,
            )
        }));
    }
    let results: Vec<Result<_, _>> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread join"))
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(TerminalError::IdExists(id)) if id == "worker"))
            .count(),
        1
    );
    assert_eq!(shared.lock().expect("lock").len(), 2);
}

#[test]
fn batch_create_and_quota_failures_are_atomic() {
    let limits = TerminalLimits {
        max_terminals: 3,
        max_purpose_chars: 16,
    };
    let mut registry = TerminalRegistry::with_limits("chat_quota", limits, 100).expect("registry");
    let created = registry
        .create_many(
            "chat_quota",
            [
                TerminalCreate::new("helper", TerminalKind::Python).with_purpose("helper"),
                TerminalCreate::new("worker", TerminalKind::Program).with_purpose("worker"),
            ],
            200,
        )
        .expect("batch create");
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
        .expect_err("quota refused");
    assert_eq!(overflow, TerminalError::LimitReached { limit: 3 });
    assert!(registry.terminal("extra").is_none());
    assert_eq!(registry.len(), 3);
    assert_eq!(registry.tombstones().count(), 0);

    let tight = TerminalLimits {
        max_terminals: 2,
        max_purpose_chars: 16,
    };
    let mut atomic = TerminalRegistry::with_limits("chat_atomic", tight, 100).expect("registry");
    let refused = atomic
        .create_many(
            "chat_atomic",
            [
                TerminalCreate::new("one", TerminalKind::Python),
                TerminalCreate::new("two", TerminalKind::Python),
            ],
            200,
        )
        .expect_err("batch quota refused");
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
        .expect_err("batch duplicate refused");
    assert_eq!(duplicate_batch, TerminalError::IdExists("dup".to_owned()));
    assert_eq!(atomic.len(), 1);
    assert!(atomic.terminal("dup").is_none());
}

#[test]
fn purpose_update_is_owner_only_bounded_and_visible_in_status_and_snapshot() {
    let mut registry = TerminalRegistry::new("chat_owner", 100).expect("registry");
    registry
        .create(
            "chat_owner",
            TerminalCreate::new("worker", TerminalKind::Python).with_purpose("initial"),
            200,
        )
        .expect("create");

    for error in [
        registry
            .create(
                "chat_other",
                TerminalCreate::new("intruder", TerminalKind::Python),
                300,
            )
            .expect_err("observer create refused"),
        registry
            .update_purpose("chat_other", "worker", "hijacked")
            .expect_err("observer update refused"),
        registry
            .terminate(
                "chat_other",
                "worker",
                "not owner",
                "session://chat_owner/main#1",
                300,
            )
            .expect_err("observer terminate refused"),
    ] {
        assert!(matches!(error, TerminalError::ReadOnly { .. }), "{error:?}");
        assert!(error.to_string().starts_with("terminal.read_only:"));
    }

    let updated = registry
        .update_purpose("chat_owner", "worker", "review terminal")
        .expect("owner update");
    assert_eq!(updated.terminal.purpose, "review terminal");
    assert!(!updated.read_only);
    let status = registry.status("chat_owner", "worker").expect("status");
    assert_eq!(status.terminal.purpose, "review terminal");
    let owner_snapshot = registry.snapshot("chat_owner");
    let worker = owner_snapshot
        .iter()
        .find(|entry| entry.terminal.id == "worker")
        .expect("worker snapshot");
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
        .expect_err("purpose bound refused");
    assert!(matches!(error, TerminalError::InvalidArgument(_)));
    assert_eq!(
        registry
            .status("chat_owner", "worker")
            .expect("status")
            .terminal
            .purpose,
        "review terminal"
    );
    let control = registry
        .update_purpose("chat_owner", "worker", "line\nbreak")
        .expect_err("control purpose refused");
    assert!(matches!(control, TerminalError::InvalidArgument(_)));
}

#[test]
fn terminated_ids_are_tombstoned_and_survive_serialization_restart() {
    let mut registry = TerminalRegistry::new("chat_persist", 100).expect("registry");
    registry
        .create(
            "chat_persist",
            TerminalCreate::new("worker", TerminalKind::Python),
            200,
        )
        .expect("create");
    let tombstone = registry
        .terminate(
            "chat_persist",
            "worker",
            "user requested",
            "session://chat_persist/main#run_7",
            300,
        )
        .expect("terminate");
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

    let retired = registry
        .create(
            "chat_persist",
            TerminalCreate::new("worker", TerminalKind::Python),
            400,
        )
        .expect_err("retired id refused");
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
            .expect_err("missing"),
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
            .expect_err("missing terminate"),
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

    let json = registry.to_json().expect("serialize");
    assert!(json.contains(TERMINAL_REGISTRY_SCHEMA));
    let mut restarted = TerminalRegistry::from_json(&json).expect("restart registry");
    assert_eq!(restarted.len(), 1);
    assert_eq!(
        restarted
            .tombstone("worker")
            .expect("tombstone persists")
            .transcript_ref,
        "session://chat_persist/main#run_7"
    );
    let after_restart = restarted
        .create(
            "chat_persist",
            TerminalCreate::new("worker", TerminalKind::Python),
            500,
        )
        .expect_err("retired id stays retired");
    assert!(matches!(after_restart, TerminalError::Terminated { .. }));
    let main_reserved = restarted
        .create(
            "chat_persist",
            TerminalCreate::new("main", TerminalKind::Python),
            501,
        )
        .expect_err("main remains reserved");
    assert!(matches!(main_reserved, TerminalError::InvalidId(_)));

    let bad_schema = json.replace(TERMINAL_REGISTRY_SCHEMA, "automata.terminal-registry.v0");
    assert!(matches!(
        TerminalRegistry::from_json(&bad_schema),
        Err(TerminalError::Json(_))
    ));
}
