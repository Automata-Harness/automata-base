//! The log's own guarantees: append-only, idempotent, dense, and readable when
//! it was written by a build other than this one.
//!
//! These are the properties a reviewer checks one by one, so they are one test
//! each, and each asserts the property rather than that the call returned.

mod common;

use std::error::Error;

use common::{TempDir, append_fixture, fixture, run, seq, session, ts};
use replen_base::replen_events::{Actor, Correlation, EventDraft, IdempotencyKey, Payload, Seq};
use replen_base::replen_store::{ProjectionError, Store, StoreError};
use rusqlite::Connection;

#[test]
fn a_duplicate_command_is_a_no_op_with_the_original_result() -> Result<(), Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    let drafts = fixture();
    let first = store.append(&drafts[0])?;
    assert!(!first.duplicate);
    assert_eq!(store.len()?, 1);

    // The same command again, byte for byte.
    let again = store.append(&drafts[0])?;
    assert!(again.duplicate, "the second append must report a duplicate");
    assert_eq!(again.seq, first.seq, "it must return the original position");
    assert_eq!(store.len()?, 1, "no second row may exist");

    // And the stored event is the one that was written, not a new one.
    let events = store.read_all()?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].seq, first.seq);
    Ok(())
}

#[test]
fn a_duplicate_command_does_not_duplicate_its_effect() -> Result<(), Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    append_fixture(&mut store)?;
    let before = store.replay()?;

    // Re-append the whole fixture: every draft carries a key that is already in
    // the log, so the effect is the same state, not twice the state.
    append_fixture(&mut store)?;
    let after = store.replay()?;

    assert_eq!(store.len()?, 15, "the retry wrote nothing");
    assert_eq!(before, after);
    let totals = after
        .budget
        .session(session(0))
        .copied()
        .unwrap_or_default();
    assert_eq!(totals.reserved, 1_000, "the reservation was not doubled");
    assert_eq!(totals.settled_actual, 640);
    Ok(())
}

/// A compaction is a fact, and the log keeps every field of it.
///
/// `P1.19` makes the turn loop record a compaction instead of dropping turns
/// silently, and the record it produces is `replen-context`'s `Boundary`. The store
/// does not interpret the kind - no projection has a column for it - so what it
/// owes is what it owes every fact: the row is written, it keeps its position,
/// and it reads back byte for byte with every identifier the boundary named.
#[test]
fn a_compaction_is_appended_and_read_back_whole() -> Result<(), Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    let drafts = fixture();
    for draft in &drafts {
        store.append(draft)?;
    }
    let cause = seq(u64::try_from(drafts.len())?);
    let payload = Payload::ContextCompacted {
        session: session(0),
        dropped: 6,
        elided: 2,
        bytes_withheld: 8_192,
        kept: vec![
            String::from("crates/replen-context/src/compact.rs"),
            String::from("Boundary::dropped"),
        ],
        restored: vec![String::from("crates/replen-agent/src/agent.rs")],
        lost: Vec::new(),
        identifiers_withheld: 3,
        summary_lines_withheld: 1,
    };
    let draft = EventDraft::new(ts(20), Actor::Daemon, payload.clone())
        .correlated(Correlation::new("cor_compaction"))
        .caused_by(cause)
        .idempotent(IdempotencyKey::new("compaction:1"));

    let receipt = store.append(&draft)?;
    assert_eq!(store.len()?, 16);

    let events = store.read_all()?;
    let last = events.last().ok_or("the log is empty")?;
    assert_eq!(last.seq, receipt.seq);
    assert_eq!(last.kind(), "context.compacted");
    assert_eq!(last.payload, payload, "every field survived the round trip");
    // The body is what a reader decodes, and decoding it gives the record back.
    assert_eq!(
        Payload::decode(last.kind(), &last.payload.body()),
        Ok(payload)
    );
    Ok(())
}

#[test]
fn a_different_key_is_a_different_event() -> Result<(), Box<dyn Error>> {
    // The idempotency key must not collapse two events that merely look alike.
    let mut store = Store::open_in_memory()?;
    let drafts = fixture();
    store.append(&drafts[0])?;
    let mut second = drafts[1].clone();
    second.idempotency_key = Some(IdempotencyKey::new("a-different-key"));
    let receipt = store.append(&second)?;
    assert!(!receipt.duplicate);
    assert_eq!(store.len()?, 2);
    Ok(())
}

#[test]
fn positions_are_dense_and_monotonic() -> Result<(), Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    append_fixture(&mut store)?;
    let events = store.read_all()?;
    for (index, event) in events.iter().enumerate() {
        let expected = u64::try_from(index).unwrap_or(u64::MAX) + 1;
        assert_eq!(event.seq.get(), expected, "the log has a hole");
    }
    assert_eq!(store.head()?, Some(common::seq(15)));
    Ok(())
}

#[test]
fn the_log_is_append_only() -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new("append-only")?;
    let path = directory.join("events.sqlite");
    {
        let mut store = Store::open(&path)?;
        append_fixture(&mut store)?;
    }

    let connection = Connection::open(&path)?;
    let updated = connection.execute("UPDATE events SET actor = 'user' WHERE seq = 1", []);
    assert!(
        updated.is_err(),
        "an UPDATE must be refused by the trigger, got {updated:?}"
    );
    let message = updated.err().map_or_default(|error| error.to_string());
    assert!(
        message.contains("append-only"),
        "the refusal must say why: {message}"
    );

    let deleted = connection.execute("DELETE FROM events", []);
    assert!(
        deleted.is_err(),
        "a DELETE must be refused by the trigger, got {deleted:?}"
    );

    // And nothing changed.
    drop(connection);
    let store = Store::open(&path)?;
    assert_eq!(store.len()?, 15);
    Ok(())
}

#[test]
fn an_unknown_kind_survives_a_round_trip_through_the_database() -> Result<(), Box<dyn Error>> {
    // A row written by a build that knows a kind this one does not. It is
    // written with raw SQL on purpose: that is exactly what a newer daemon
    // sharing the directory would do, and the reader must not lose it.
    let directory = TempDir::new("unknown")?;
    let path = directory.join("events.sqlite");
    {
        let mut store = Store::open(&path)?;
        append_fixture(&mut store)?;
    }
    let body = "{\"note\":\"written by a newer build\"}";
    {
        let connection = Connection::open(&path)?;
        connection.execute(
            "INSERT INTO events (seq, ts, actor, kind, payload, correlation, causation, idempotency_key)
             VALUES (16, 1700000000100, 'daemon', 'addon.custom', ?1, 'cor_newer', 15, 'newer:1')",
            [body],
        )?;
    }

    let store = Store::open(&path)?;
    let events = store.read_all()?;
    assert_eq!(events.len(), 16);
    let last = events.last().ok_or("the log should have a last event")?;
    assert_eq!(last.kind(), "addon.custom");
    assert!(!last.is_known(), "the kind must be reported as unknown");
    assert_eq!(
        last.payload.body(),
        body,
        "the body must not be re-rendered"
    );

    // Replay does not drop it either: it is audited and counted.
    let projections = store.replay()?;
    assert_eq!(projections.audit.len(), 16);
    assert_eq!(
        projections.unknown_kinds().get("addon.custom").copied(),
        Some(1)
    );
    Ok(())
}

#[test]
fn a_log_written_by_a_newer_build_is_refused() -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new("newer-schema")?;
    let path = directory.join("events.sqlite");
    {
        let store = Store::open(&path)?;
        assert_eq!(store.event_schema()?, "1.0");
    }
    {
        let connection = Connection::open(&path)?;
        connection.execute(
            "UPDATE meta SET value = '1.1' WHERE key = 'event_schema'",
            [],
        )?;
    }
    let refused = Store::open(&path);
    assert!(
        matches!(refused, Err(StoreError::EventSchema { .. })),
        "unexpected: {}",
        refused.err().map_or_default(|error| error.to_string())
    );
    Ok(())
}

#[test]
fn every_event_that_is_not_a_creation_names_its_cause() -> Result<(), Box<dyn Error>> {
    // The review checklist asks for a causation chain on every mutation. The
    // store enforces it at the write gate, so the log cannot contain a root
    // that is not a session creation.
    let mut store = Store::open_in_memory()?;
    append_fixture(&mut store)?;
    let events = store.read_all()?;
    for event in &events {
        if matches!(event.payload, Payload::SessionCreated { .. }) {
            assert_eq!(event.causation, None);
        } else {
            assert!(
                event.causation.is_some(),
                "{} at {} has no cause",
                event.kind(),
                event.seq
            );
        }
    }
    Ok(())
}

#[test]
fn events_for_a_session_are_filtered_by_the_payload() -> Result<(), Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    append_fixture(&mut store)?;
    let mine = store.events_for_session(session(0))?;
    assert_eq!(mine.len(), 8, "eight fixture events name the session");
    for event in &mine {
        assert_eq!(event.payload.session(), Some(session(0)));
    }
    // A session the log never names gets nothing rather than everything.
    assert_eq!(
        store.events_for_session(session(7))?,
        [] as [replen_base::replen_events::Event; 0]
    );
    Ok(())
}

#[test]
fn a_run_that_was_never_prompted_cannot_be_advanced() -> Result<(), Box<dyn Error>> {
    let mut store = Store::open_in_memory()?;
    let drafts = fixture();
    store.append(&drafts[0])?;
    // A model call for a run nobody opened.
    let orphan = replen_base::replen_events::EventDraft::new(
        common::ts(2),
        replen_base::replen_events::Actor::System,
        Payload::ModelCallStarted {
            run: run(3),
            provider: String::from("mock"),
            model: String::from("mock-1"),
        },
    )
    .caused_by(Seq::new(1)?);
    store.append(&orphan)?;
    let refused = store.replay();
    assert!(
        matches!(
            refused,
            Err(StoreError::Projection {
                error: ProjectionError::UnknownRun { .. }
            })
        ),
        "unexpected: {}",
        refused.err().map_or_default(|error| error.to_string())
    );
    Ok(())
}

#[test]
fn a_truncated_stored_payload_is_refused_naming_the_kind() -> Result<(), Box<dyn Error>> {
    // A known tag whose body is truncated. `Payload::decode` refuses it, and
    // the store must carry that refusal out rather than silently turning the
    // row into `Payload::Unknown`: an audit that reports an unreadable fact as
    // an unknown one has lost the difference between "a newer build wrote this"
    // and "this row is corrupt".
    let directory = TempDir::new("truncated")?;
    let path = directory.join("events.sqlite");
    {
        let mut store = Store::open(&path)?;
        append_fixture(&mut store)?;
    }
    {
        let connection = Connection::open(&path)?;
        connection.execute(
            "INSERT INTO events (seq, ts, actor, kind, payload, causation, idempotency_key)
             VALUES (16, 1700000000200, 'daemon', 'session.resumed', '{', 15, 'truncated:1')",
            [],
        )?;
    }

    let store = Store::open(&path)?;
    let error = match store.read_all() {
        Err(StoreError::Payload { error }) => error,
        other => return Err(format!("a truncated body was not refused: {other:?}").into()),
    };
    assert!(
        matches!(
            &error,
            replen_base::replen_events::PayloadError::Malformed { kind, .. } if kind == "session.resumed"
        ),
        "the refusal must name the kind: {error}"
    );
    assert!(
        error.to_string().contains("session.resumed"),
        "the refusal must name the kind in its message: {error}"
    );

    // Replay reads through the same door and must refuse it too.
    let replayed = store.replay();
    assert!(
        matches!(&replayed, Err(StoreError::Payload { .. })),
        "replay swallowed a truncated body: {replayed:?}"
    );
    Ok(())
}

#[test]
fn a_second_row_with_the_same_key_is_refused_by_the_index() -> Result<(), Box<dyn Error>> {
    // The store checks for a duplicate key before it writes, so the early
    // return is the fast path. The partial unique index is the guarantee: a raw
    // second row with the same key must be refused even though no such check
    // ran. Without the index this insert succeeds and the log holds two rows
    // for one command.
    let directory = TempDir::new("unique-key")?;
    let path = directory.join("events.sqlite");
    {
        let mut store = Store::open(&path)?;
        append_fixture(&mut store)?;
    }
    let connection = Connection::open(&path)?;
    let insert = |seq: i64, key: &str| {
        connection.execute(
            "INSERT INTO events (seq, ts, actor, kind, payload, causation, idempotency_key)
             VALUES (?1, 1700000000200, 'daemon', 'session.resumed', '{}', 15, ?2)",
            rusqlite::params![seq, key],
        )
    };
    insert(16, "duplicate:1")?;
    let refused = insert(17, "duplicate:1");
    assert!(
        refused.is_err(),
        "the unique index accepted a duplicate key: {refused:?}"
    );
    let message = refused.err().map_or_default(|error| error.to_string());
    assert!(
        message.to_lowercase().contains("unique"),
        "the refusal must name the unique index: {message}"
    );
    drop(connection);
    assert_eq!(Store::open(&path)?.len()?, 16);
    Ok(())
}

#[test]
fn a_causation_that_is_not_in_the_log_is_refused_by_the_foreign_key() -> Result<(), Box<dyn Error>>
{
    // The append path checks that a cause is already in the log, so the check
    // is the fast path. The foreign key is the guarantee: a raw row that names
    // a position the log does not hold must be refused even though the append
    // check never ran. Removing `REFERENCES events (seq)` makes this succeed.
    let directory = TempDir::new("causation-fk")?;
    let path = directory.join("events.sqlite");
    {
        let mut store = Store::open(&path)?;
        append_fixture(&mut store)?;
    }
    let connection = Connection::open(&path)?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    let refused = connection.execute(
        "INSERT INTO events (seq, ts, actor, kind, payload, causation, idempotency_key)
         VALUES (16, 1700000000200, 'daemon', 'session.resumed', '{}', 999, 'fk:1')",
        [],
    );
    assert!(
        refused.is_err(),
        "the foreign key accepted a cause that is not in the log: {refused:?}"
    );
    let message = refused.err().map_or_default(|error| error.to_string());
    assert!(
        message.to_lowercase().contains("foreign key"),
        "the refusal must name the foreign key: {message}"
    );
    Ok(())
}

#[test]
fn a_wrong_typed_column_is_refused_by_strict() -> Result<(), Box<dyn Error>> {
    // `STRICT` is the boundary that refuses a row with the wrong type at the
    // write instead of storing a value that only fails when it is read. A bare
    // SQLite table with integer affinity would store this text in `ts`; the
    // STRICT table refuses it.
    let directory = TempDir::new("strict")?;
    let path = directory.join("events.sqlite");
    {
        let _store = Store::open(&path)?;
    }
    let connection = Connection::open(&path)?;
    let refused = connection.execute(
        "INSERT INTO events (seq, ts, actor, kind, payload)
         VALUES (16, 'not-a-number', 'system', 'session.created', '{}')",
        [],
    );
    assert!(
        refused.is_err(),
        "a STRICT table accepted text in an integer column: {refused:?}"
    );
    let message = refused.err().map_or_default(|error| error.to_string());
    let lower = message.to_lowercase();
    assert!(
        lower.contains("integer") || lower.contains("strict") || lower.contains("datatype"),
        "the refusal must name the type mismatch: {message}"
    );
    Ok(())
}

#[test]
fn a_file_store_commits_synchronously() -> Result<(), Box<dyn Error>> {
    // `synchronous` is per connection, so the store exposes it: opening a
    // second connection would read SQLite's default and prove nothing about
    // this store's pragma. `2` is FULL, the level the crash test's durability
    // claim depends on.
    let directory = TempDir::new("synchronous")?;
    let store = Store::open(directory.join("events.sqlite"))?;
    assert_eq!(store.journal_mode(), "wal");
    assert_eq!(
        store.synchronous()?,
        2,
        "synchronous must be FULL so a commit survives a power loss"
    );
    Ok(())
}

#[test]
fn a_zero_byte_database_opens_as_a_fresh_store() -> Result<(), Box<dyn Error>> {
    // Documented limitation. SQLite cannot tell a file cut to zero bytes from
    // one that was never written: both have `user_version = 0` and no schema,
    // so `Store::open` initializes either as a new log. This build writes no
    // sentinel that would distinguish them, and this test records the behaviour
    // so it is an accepted limit rather than a surprise. A caller that must
    // refuse a truncated log needs its own marker; that is not this design.
    let directory = TempDir::new("zero-byte")?;
    let path = directory.join("events.sqlite");
    std::fs::write(&path, b"")?;
    let store = Store::open(&path)?;
    assert!(store.is_empty()?);
    assert_eq!(store.head()?, None);
    assert_eq!(store.schema_version()?, 1);
    Ok(())
}
