//! The schema, and the migrations that produce it.
//!
//! The schema is versioned with SQLite's own `PRAGMA user_version`, which is an
//! integer in the database header: it costs no table and it cannot be lost by
//! a `DROP`. A migration is a version, a one-line description and a batch of
//! statements, applied in order inside a transaction, and the batch is written
//! once and never edited. A migration that needs changing is a new migration.
//!
//! Three properties of the table are the point of the design, and each one is
//! held by a trigger or a constraint rather than by a convention:
//!
//! - **Append-only.** `UPDATE` and `DELETE` on `events` are refused by
//!   triggers. The log is a record of what happened; a record that can be
//!   edited is not one.
//! - **Idempotent.** A partial unique index on `idempotency_key` makes a
//!   retried append impossible to duplicate even if the check before the
//!   insert were wrong.
//! - **Causally closed.** `causation` is a foreign key into the same table, so
//!   a cause that is not in the log cannot be referenced.
//!
//! `STRICT` is on for both tables: a column that is declared `INTEGER` refuses
//! a string, so a bad write fails at the boundary instead of producing a row
//! that only fails when it is read.

use rusqlite::{Connection, TransactionBehavior};

use crate::replen_store::error::StoreError;

/// One forward-only migration.
pub struct Migration {
    /// The version this migration brings the database to. Versions start at 1
    /// and never repeat.
    pub version: u32,
    /// What it does, in one line, for the operator reading a log.
    pub description: &'static str,
    /// The statements. Applied in one transaction, in order.
    pub sql: &'static str,
}

const V1: &str = "
CREATE TABLE events (
    seq             INTEGER PRIMARY KEY,
    ts              INTEGER NOT NULL,
    actor           TEXT    NOT NULL,
    kind            TEXT    NOT NULL,
    payload         TEXT    NOT NULL,
    correlation     TEXT,
    causation       INTEGER REFERENCES events (seq),
    idempotency_key TEXT
) STRICT;

-- A retried append must be a no-op. The index is what makes that true even
-- if the check before the insert is wrong: the second row cannot exist.
CREATE UNIQUE INDEX events_idempotency_key
    ON events (idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE INDEX events_kind ON events (kind);

-- The audit asks 'what happened under this command' more often than any other
-- question, and the correlation column is the only answer.
CREATE INDEX events_correlation
    ON events (correlation)
    WHERE correlation IS NOT NULL;

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

-- The log is append-only. A trigger is the only enforcement SQLite offers that
-- a client cannot forget to use.
CREATE TRIGGER events_are_append_only_on_update
BEFORE UPDATE ON events
BEGIN
    SELECT RAISE(ABORT, 'the event log is append-only: UPDATE is refused');
END;

CREATE TRIGGER events_are_append_only_on_delete
BEFORE DELETE ON events
BEGIN
    SELECT RAISE(ABORT, 'the event log is append-only: DELETE is refused');
END;
";

/// Every migration, in order.
pub const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    description: "the append-only event log",
    sql: V1,
}];

/// The key the event wire schema is recorded under in `meta`.
pub const EVENT_SCHEMA_KEY: &str = "event_schema";

/// The schema version this build produces.
#[must_use]
pub fn supported_version() -> u32 {
    MIGRATIONS.last().map_or(0, |migration| migration.version)
}

/// Bring the database to the newest schema this build knows.
///
/// A database written by a newer build is refused, not opened: writing to a log
/// whose schema this build cannot read is how a log gets corrupted.
///
/// # Errors
///
/// Returns [`StoreError::SchemaTooNew`] when the database records a newer
/// version, and [`StoreError::Sqlite`] when reading the version or applying a
/// migration fails.
pub fn apply(conn: &mut Connection) -> Result<u32, StoreError> {
    let found = read_version(conn)?;
    let supported = supported_version();
    if found > supported {
        return Err(StoreError::SchemaTooNew { found, supported });
    }
    for migration in MIGRATIONS.iter().filter(|m| m.version > found) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(migration.sql)?;
        tx.pragma_update(None, "user_version", migration.version)?;
        tx.commit()?;
    }
    Ok(supported)
}

/// The version recorded in the database, `0` for a database with no schema.
///
/// # Errors
///
/// Returns [`StoreError::Sqlite`] when the pragma cannot be read.
pub fn read_version(conn: &Connection) -> Result<u32, StoreError> {
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(version)
}

/// Read one `meta` value.
///
/// # Errors
///
/// Returns [`StoreError::Sqlite`] when the statement cannot be prepared, run or
/// read.
pub fn read_meta(conn: &Connection, key: &str) -> Result<Option<String>, StoreError> {
    let mut statement = conn.prepare("SELECT value FROM meta WHERE key = ?1")?;
    let mut rows = statement.query([key])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get(0)?)),
        None => Ok(None),
    }
}

/// Write one `meta` value, replacing any previous one.
///
/// # Errors
///
/// Returns [`StoreError::Sqlite`] when the statement cannot be executed.
pub fn write_meta(conn: &Connection, key: &str, value: &str) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_numbered_from_one_without_gaps() {
        for (index, migration) in MIGRATIONS.iter().enumerate() {
            let expected = u32::try_from(index).unwrap_or(0) + 1;
            assert_eq!(
                migration.version, expected,
                "migration {} is out of order",
                migration.description
            );
            assert_ne!(migration.sql.trim(), "");
            assert_ne!(migration.description, "");
        }
        assert_eq!(supported_version(), 1);
    }

    #[test]
    fn applying_twice_is_a_no_op() -> Result<(), StoreError> {
        let mut conn = Connection::open_in_memory()?;
        assert_eq!(read_version(&conn)?, 0);
        assert_eq!(apply(&mut conn)?, 1);
        assert_eq!(read_version(&conn)?, 1);
        assert_eq!(apply(&mut conn)?, 1);
        Ok(())
    }

    #[test]
    fn a_newer_database_is_refused() -> Result<(), StoreError> {
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        conn.pragma_update(None, "user_version", supported_version() + 1)?;
        let error = apply(&mut conn);
        assert!(
            matches!(
                error,
                Err(StoreError::SchemaTooNew {
                    found,
                    supported
                }) if found == supported + 1
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn the_meta_table_round_trips() -> Result<(), StoreError> {
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        assert_eq!(read_meta(&conn, "nothing")?, None);
        write_meta(&conn, "k", "1")?;
        write_meta(&conn, "k", "2")?;
        assert_eq!(read_meta(&conn, "k")?, Some(String::from("2")));
        Ok(())
    }
}
