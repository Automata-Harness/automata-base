//! The schema, and the migrations that produce it.
//!
//! # Versioning
//!
//! The graph database is **not** the event store. `replen-store` owns the log,
//! its schema and its `user_version`; this crate owns `index/graph.db` under the marker and
//! a version of its own. The two never share a file, so a migration here can
//! never strand a log and a migration there can never strand a graph. The
//! graph is derived and disposable, so it is also allowed to be migrated more
//! freely: the worst outcome of a bad graph migration is a rebuild.
//!
//! Two records of the version, and they answer different questions:
//!
//! - `PRAGMA user_version`, an integer in the database header, is the
//!   authority. It costs no table and a `DROP` cannot lose it.
//! - the `migrations` table is the record: which versions were applied, what
//!   they claimed to do, and a digest of the text that was applied.
//!
//! The digest is what makes "written once and never edited" checkable. A
//! migration whose text changes after it was applied is refused on the next
//! open with [`GraphError::MigrationEdited`], because a database migrated by
//! the old text and a build carrying the new text disagree about the schema
//! and neither of them knows it.
//!
//! # Forward only
//!
//! A migration brings the database from version `n` to `n + 1`; there is no
//! down. A database at a newer version than this build understands is refused
//! rather than opened, for the same reason a newer log is: writing a schema
//! this build cannot read is how the file gets corrupted.
//!
//! # Whose file is this
//!
//! A path is a claim, not a fact, and `index/graph.db` under the marker is a name any other
//! program could have chosen. So the file is identified before it is written
//! to: [`refuse_foreign`] runs before the first migration and refuses a file
//! holding anything the migrations did not create. The format tag in `meta`
//! cannot do that work alone - a foreign database has no `meta` table to keep a
//! tag in - which is why the tables are read first and the tag second. An empty
//! file is the third answer: nothing identifies it, so it is ours to initialise,
//! and a guard that could not tell empty from foreign would break every first
//! run.
//!
//! # Full text
//!
//! `fts_symbols` and `fts_notes` are FTS5 tables over the `symbols` and `notes`
//! content tables, kept in sync by triggers, tokenized with `unicode61
//! remove_diacritics 2` and indexed for two- and three-character prefixes -
//! symbol search is prefix search (`open` finds `Store::open`) and a prefix
//! index is what keeps it from being a scan. FTS5 is compiled into the bundled
//! SQLite, so [`probe_fts5`] exists to turn a build defect into a typed refusal
//! instead of a panic inside a migration.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::replen_graph::error::GraphError;

/// The format tag written into `meta`, so a file of another kind is refused
/// with a name rather than read as a corrupt graph.
///
/// The tag is the record of which program the file belongs to; the tables are
/// the evidence. [`refuse_foreign`] reads both, because a file with no `meta`
/// table has no tag to disagree with.
pub const FORMAT: &str = "replen-graph";

/// The `meta` key the format is recorded under.
pub const FORMAT_KEY: &str = "format";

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

/// Version 1: the code graph.
const V1: &str = "
-- The record of what was applied. Written once per migration, read on every
-- open, and the reason a changed migration is detectable.
CREATE TABLE migrations (
    version     INTEGER PRIMARY KEY,
    description TEXT    NOT NULL,
    digest      TEXT    NOT NULL
) STRICT;

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

-- A project is the slug the workspace registry declared (K3.1). The graph does
-- not derive one from a path: a symbol identity must survive the directory
-- moving, and a hash of a path does not.
CREATE TABLE projects (
    id   TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root TEXT NOT NULL
) STRICT;

CREATE TABLE files (
    id         INTEGER PRIMARY KEY,
    project_id TEXT    NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    path       TEXT    NOT NULL,
    language   TEXT    NOT NULL,
    hash       TEXT    NOT NULL,
    size       INTEGER NOT NULL
) STRICT;

-- Mandatory: every symbol lookup goes through the path a human knows.
CREATE UNIQUE INDEX files_project_path ON files (project_id, path);

CREATE TABLE symbols (
    id         INTEGER PRIMARY KEY,
    project_id TEXT    NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    -- The project-local identity, stable across tiers.
    key        TEXT    NOT NULL,
    -- The precise identity, present exactly when a SCIP index saw the
    -- definition. A SCIP symbol names one definition in the universe, so two
    -- rows sharing one is a bug, not a duplicate.
    scip_id    TEXT,
    -- What a human calls it, and what the full-text index holds.
    human_key  TEXT    NOT NULL,
    kind       TEXT    NOT NULL,
    signature  TEXT,
    file_id    INTEGER NOT NULL REFERENCES files (id) ON DELETE CASCADE,
    start_line INTEGER NOT NULL,
    start_col  INTEGER NOT NULL,
    end_line   INTEGER NOT NULL,
    end_col    INTEGER NOT NULL,
    container  INTEGER REFERENCES symbols (id) ON DELETE SET NULL,
    visibility TEXT    NOT NULL,
    CHECK (end_line > start_line OR (end_line = start_line AND end_col >= start_col))
) STRICT;

-- Mandatory: the identity a producer hands the graph.
CREATE UNIQUE INDEX symbols_project_key ON symbols (project_id, key);
-- Mandatory: the precise identity, when there is one. Unique because one SCIP
-- symbol is one definition.
CREATE UNIQUE INDEX symbols_scip_id ON symbols (scip_id) WHERE scip_id IS NOT NULL;
CREATE INDEX symbols_file ON symbols (file_id);
CREATE INDEX symbols_container ON symbols (container) WHERE container IS NOT NULL;

CREATE TABLE occurrences (
    id         INTEGER PRIMARY KEY,
    file_id    INTEGER NOT NULL REFERENCES files (id) ON DELETE CASCADE,
    symbol_id  INTEGER NOT NULL REFERENCES symbols (id) ON DELETE CASCADE,
    role       TEXT    NOT NULL,
    start_line INTEGER NOT NULL,
    start_col  INTEGER NOT NULL,
    end_line   INTEGER NOT NULL,
    end_col    INTEGER NOT NULL,
    source     TEXT    NOT NULL
) STRICT;

CREATE UNIQUE INDEX occurrences_identity
    ON occurrences (file_id, symbol_id, role, start_line, start_col, end_line, end_col);
CREATE INDEX occurrences_symbol ON occurrences (symbol_id);

CREATE TABLE edges (
    id         INTEGER PRIMARY KEY,
    src        INTEGER NOT NULL REFERENCES symbols (id) ON DELETE CASCADE,
    dst        INTEGER NOT NULL REFERENCES symbols (id) ON DELETE CASCADE,
    kind       TEXT    NOT NULL,
    confidence TEXT    NOT NULL
        CHECK (confidence IN ('exact', 'resolved', 'heuristic', 'unresolved')),
    provenance TEXT    NOT NULL
        CHECK (provenance IN ('scip', 'tree-sitter', 'resolver', 'import',
                              'vault', 'manual')),
    file_id    INTEGER REFERENCES files (id) ON DELETE CASCADE,
    line       INTEGER,
    -- The schema's copy of the edge rule: an exact edge comes from the precise
    -- tier and from nothing else. A migration, a debug script or a future
    -- writer that reaches this table without going through `model::Edge` fails
    -- here instead of writing a claim nobody can defend.
    CHECK (confidence <> 'exact' OR provenance = 'scip')
) STRICT;

-- Mandatory: forward traversal, and the index that keeps it off a scan.
CREATE INDEX edges_src_kind ON edges (src, kind);
-- Mandatory: reverse traversal. Without this, `callers` is a full scan of
-- every edge in the graph, which is unusable the moment the graph is real.
CREATE INDEX edges_dst_kind ON edges (dst, kind);
-- The same fact is stored once: a re-indexed file re-emits its edges, and an
-- incremental build must not double them.
CREATE UNIQUE INDEX edges_identity
    ON edges (src, dst, kind, provenance, IFNULL(file_id, -1), IFNULL(line, -1));
";

/// Version 2: notes, labels, coverage, and full text over both halves.
///
/// # A `note_links` row is a link target
///
/// `note_links_identity` is `(note_id, kind, target)`: one row says "this note
/// refers to that target", however many times the note writes the link. A note
/// that repeats `[[b]]` in its introduction and again in its conclusion writes
/// one fact twice, and the identity is what says so. The agreed reading is the
/// target, not the occurrence.
///
/// The line is deliberately not part of the row. The written form and its line
/// stay in the vault's link graph, which recomputes them from the note, and a
/// backlink carries the line for a reader. A `line` column would put an editing
/// detail into a derived table - and into the identity - so adding a paragraph
/// above a link would move the row that says the note refers to `b`.
///
/// The writer deduplicates before inserting (`crate::replen_vault::NoteIndex::batch`),
/// and the `ON CONFLICT DO NOTHING` on the insert is the backstop rather than
/// the rule: a table cannot report which note it refused, and a note missing
/// from the graph because it linked twice is how a duplicate used to cost a
/// whole document.
const V2: &str = "
-- Notes are workspace-scoped: there is one vault per workspace (SPEC section
-- 3), and a note describing two projects must not be stored twice.
CREATE TABLE notes (
    id    INTEGER PRIMARY KEY,
    path  TEXT NOT NULL,
    title TEXT NOT NULL,
    body  TEXT NOT NULL,
    hash  TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX notes_path ON notes (path);

CREATE TABLE note_links (
    id        INTEGER PRIMARY KEY,
    note_id   INTEGER NOT NULL REFERENCES notes (id) ON DELETE CASCADE,
    kind      TEXT    NOT NULL CHECK (kind IN ('symbol', 'note')),
    target    TEXT    NOT NULL,
    symbol_id INTEGER REFERENCES symbols (id) ON DELETE SET NULL
) STRICT;

CREATE UNIQUE INDEX note_links_identity ON note_links (note_id, kind, target);
CREATE INDEX note_links_symbol ON note_links (symbol_id) WHERE symbol_id IS NOT NULL;

CREATE TABLE labels (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    description TEXT
) STRICT;

CREATE UNIQUE INDEX labels_name ON labels (name);

-- A label applies to a symbol, a file or a note. SQLite has no union type, so
-- the row carries the kind and the writer resolves the id from a typed
-- `NodeRef`: the CHECK is what keeps a fourth kind out.
CREATE TABLE node_labels (
    label_id  INTEGER NOT NULL REFERENCES labels (id) ON DELETE CASCADE,
    node_kind TEXT    NOT NULL CHECK (node_kind IN ('symbol', 'file', 'note')),
    node_id   INTEGER NOT NULL,
    origin    TEXT    NOT NULL CHECK (origin IN ('human', 'rule', 'model')),
    PRIMARY KEY (label_id, node_kind, node_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX node_labels_node ON node_labels (node_kind, node_id);

CREATE TABLE coverage_claims (
    id        INTEGER PRIMARY KEY,
    note_id   INTEGER NOT NULL REFERENCES notes (id) ON DELETE CASCADE,
    kind      TEXT    NOT NULL CHECK (kind IN ('symbol', 'path', 'glob')),
    target    TEXT    NOT NULL,
    symbol_id INTEGER REFERENCES symbols (id) ON DELETE SET NULL,
    anchor    TEXT    NOT NULL
) STRICT;

CREATE UNIQUE INDEX coverage_claims_identity ON coverage_claims (note_id, anchor);
CREATE INDEX coverage_claims_symbol
    ON coverage_claims (symbol_id) WHERE symbol_id IS NOT NULL;

CREATE TABLE coverage_state (
    claim_id      INTEGER PRIMARY KEY REFERENCES coverage_claims (id) ON DELETE CASCADE,
    status        TEXT NOT NULL
        CHECK (status IN ('fresh', 'stale', 'orphaned', 'unknown')),
    computed_hash TEXT,
    locked_hash   TEXT
) STRICT;

-- Full text over the two content tables. External content keeps one copy of
-- the text: the index holds tokens, `symbols` and `notes` hold the values.
CREATE VIRTUAL TABLE fts_symbols USING fts5(
    human_key,
    signature,
    content = 'symbols',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);

CREATE TRIGGER fts_symbols_insert AFTER INSERT ON symbols BEGIN
    INSERT INTO fts_symbols (rowid, human_key, signature)
    VALUES (new.id, new.human_key, COALESCE(new.signature, ''));
END;

CREATE TRIGGER fts_symbols_delete AFTER DELETE ON symbols BEGIN
    INSERT INTO fts_symbols (fts_symbols, rowid, human_key, signature)
    VALUES ('delete', old.id, old.human_key, COALESCE(old.signature, ''));
END;

CREATE TRIGGER fts_symbols_update AFTER UPDATE ON symbols BEGIN
    INSERT INTO fts_symbols (fts_symbols, rowid, human_key, signature)
    VALUES ('delete', old.id, old.human_key, COALESCE(old.signature, ''));
    INSERT INTO fts_symbols (rowid, human_key, signature)
    VALUES (new.id, new.human_key, COALESCE(new.signature, ''));
END;

-- A database that was at version 1 already holds symbols. An index that only
-- covers rows written after the upgrade would answer 'no such symbol' for
-- every symbol the graph already had, which is a silent lie rather than a
-- missing feature.
INSERT INTO fts_symbols (rowid, human_key, signature)
    SELECT id, human_key, COALESCE(signature, '') FROM symbols;

CREATE VIRTUAL TABLE fts_notes USING fts5(
    title,
    body,
    content = 'notes',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);

CREATE TRIGGER fts_notes_insert AFTER INSERT ON notes BEGIN
    INSERT INTO fts_notes (rowid, title, body) VALUES (new.id, new.title, new.body);
END;

CREATE TRIGGER fts_notes_delete AFTER DELETE ON notes BEGIN
    INSERT INTO fts_notes (fts_notes, rowid, title, body)
    VALUES ('delete', old.id, old.title, old.body);
END;

CREATE TRIGGER fts_notes_update AFTER UPDATE ON notes BEGIN
    INSERT INTO fts_notes (fts_notes, rowid, title, body)
    VALUES ('delete', old.id, old.title, old.body);
    INSERT INTO fts_notes (rowid, title, body) VALUES (new.id, new.title, new.body);
END;
";

/// Every migration, in order.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        description: "the code graph: projects, files, symbols, occurrences, edges",
        sql: V1,
    },
    Migration {
        version: 2,
        description: "notes, labels, coverage, and full text over symbols and notes",
        sql: V2,
    },
];

/// The schema version this build produces.
#[must_use]
pub fn supported_version() -> u32 {
    MIGRATIONS.last().map_or(0, |migration| migration.version)
}

/// Every table a graph database holds.
///
/// The migrations create all of these but the FTS5 shadow tables, which the
/// virtual tables create behind themselves and no migration names. The list is
/// what tells a graph from another program's database, so it is pinned against
/// the schema by `the_owned_tables_are_what_the_migrations_create`: a table a
/// migration gains and this list does not is caught there, rather than at the
/// next `open`, where it would refuse a real graph.
pub const OWNED_TABLES: &[&str] = &[
    "coverage_claims",
    "coverage_state",
    "edges",
    "files",
    "fts_notes",
    "fts_notes_config",
    "fts_notes_data",
    "fts_notes_docsize",
    "fts_notes_idx",
    "fts_symbols",
    "fts_symbols_config",
    "fts_symbols_data",
    "fts_symbols_docsize",
    "fts_symbols_idx",
    "labels",
    "meta",
    "migrations",
    "node_labels",
    "note_links",
    "notes",
    "occurrences",
    "projects",
    "symbols",
];

/// Refuse a file this build did not write, before anything is written to it.
///
/// This runs before the first migration, and the order is the whole point: a
/// guard that ran afterwards would find its own tag freshly written into
/// another program's database, with twenty-three graph tables beside it, and
/// conclude that the file was ours.
///
/// Three answers, and the first two are different questions:
///
/// - **Nothing at all.** A new file, or one whose writer never committed. No
///   table identifies it as anything, so it is ours to initialise. This is the
///   first run of every workspace, and refusing it would break all of them.
/// - **A table the schema does not create.** The file belongs to something
///   else, whatever its `meta` table claims. The refusal names the tables:
///   "not a graph" without them leaves an operator with nothing to look at.
/// - **The schema's tables and no evidence that a graph wrote them.** No
///   `format` tag, and no migration recorded with a digest this build carries.
///   An older build wrote the schema before the tag existed and left the
///   record, so the record is what distinguishes it from a file someone built
///   by hand to look like a graph.
///
/// # Errors
///
/// [`GraphError::ForeignTables`] when the file holds a table no migration
/// creates, [`GraphError::WrongFormat`] when the format tag names another
/// program, [`GraphError::Unrecorded`] when the schema's tables carry neither
/// a tag nor a migration digest this build carries, and [`GraphError::Sqlite`]
/// when a read fails.
pub fn refuse_foreign(conn: &Connection) -> Result<(), GraphError> {
    let present = objects(conn)?;
    if present.is_empty() {
        return Ok(());
    }
    let foreign: Vec<String> = present
        .iter()
        .filter(|name| !OWNED_TABLES.contains(&name.as_str()))
        .cloned()
        .collect();
    if !foreign.is_empty() {
        return Err(GraphError::ForeignTables { tables: foreign });
    }
    if !present.iter().any(|name| name == "meta") {
        return Err(GraphError::Unrecorded);
    }
    match read_meta(conn, FORMAT_KEY)? {
        Some(found) if found != FORMAT => Err(GraphError::WrongFormat { found }),
        Some(_) => Ok(()),
        None if records_a_migration(conn)? => Ok(()),
        None => Err(GraphError::Unrecorded),
    }
}

/// Record the format tag, for a file that has not got one yet.
///
/// Only a database [`refuse_foreign`] accepted reaches this: a new file, or one
/// an older build wrote before the tag existed. A tag that is already there and
/// names another format was refused earlier, so this can never overwrite one.
///
/// # Errors
///
/// [`GraphError::Sqlite`] when the tag cannot be read or written.
pub fn stamp_format(conn: &Connection) -> Result<(), GraphError> {
    if read_meta(conn, FORMAT_KEY)?.is_none() {
        write_meta(conn, FORMAT_KEY, FORMAT)?;
    }
    Ok(())
}

/// The tables and views the file holds, oldest first, minus SQLite's own.
///
/// `sqlite_%` is excluded because it is the library's, not a program's:
/// `sqlite_stat1` appears after an `ANALYZE` of our own database, and a guard
/// that counted it as foreign would refuse the graph it had just been told to
/// analyse.
fn objects(conn: &Connection) -> Result<Vec<String>, GraphError> {
    let mut statement = conn.prepare(
        "SELECT name FROM sqlite_master
         WHERE type IN ('table', 'view') AND name NOT GLOB 'sqlite_*'
         ORDER BY rowid",
    )?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut found = Vec::new();
    for row in rows {
        found.push(row?);
    }
    Ok(found)
}

/// Whether the database holds a table of that name.
fn has_table(conn: &Connection, name: &str) -> Result<bool, GraphError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Whether the file records a migration this build carries, with the digest it
/// carries.
///
/// This stands in for the format tag in a database an older build wrote: the
/// schema predates the tag, the `migrations` record does not, and a digest that
/// matches is a signature the file could only have got by running this code.
fn records_a_migration(conn: &Connection) -> Result<bool, GraphError> {
    if !has_table(conn, "migrations")? {
        return Ok(false);
    }
    for (version, _, recorded) in applied(conn)? {
        let matches = MIGRATIONS
            .iter()
            .any(|migration| migration.version == version && digest(migration.sql) == recorded);
        if matches {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Bring the database to the newest schema this build knows.
///
/// # Errors
///
/// As [`apply_to`]: [`GraphError::SchemaTooNew`] when the file is newer than
/// this build, [`GraphError::MigrationEdited`] when an applied migration's
/// text changed, and [`GraphError::Sqlite`] when a statement fails.
pub fn apply(conn: &mut Connection) -> Result<u32, GraphError> {
    apply_to(conn, supported_version())
}

/// Bring the database to `target`, refusing to go backwards or past this
/// build.
///
/// Public because an upgrade test has to build a database the previous version
/// would have built, and the honest way to do that is to run the same code the
/// previous version ran.
///
/// # Errors
///
/// [`GraphError::SchemaTooNew`] when the file or `target` is past what this
/// build understands, [`GraphError::MigrationEdited`] when an applied
/// migration's text changed, and [`GraphError::Sqlite`] when a statement
/// fails.
pub fn apply_to(conn: &mut Connection, target: u32) -> Result<u32, GraphError> {
    let found = read_version(conn)?;
    let supported = supported_version();
    if target > supported {
        return Err(GraphError::SchemaTooNew { found, supported });
    }
    if found > supported {
        return Err(GraphError::SchemaTooNew { found, supported });
    }
    if found > target {
        return Err(GraphError::SchemaTooNew {
            found,
            supported: target,
        });
    }
    // A database at version 0 has no `migrations` table yet - version 1
    // creates it - so there is nothing to verify before the first migration.
    if found > 0 {
        verify_applied(conn, found)?;
    }
    for migration in MIGRATIONS
        .iter()
        .filter(|migration| migration.version > found && migration.version <= target)
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(migration.sql)?;
        record(&tx, migration)?;
        tx.pragma_update(None, "user_version", migration.version)?;
        tx.commit()?;
    }
    read_version(conn)
}

/// The version recorded in the database, `0` for a database with no schema.
///
/// # Errors
///
/// [`GraphError::Sqlite`] when the pragma read fails.
pub fn read_version(conn: &Connection) -> Result<u32, GraphError> {
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(version)
}

/// Read one `meta` value.
///
/// # Errors
///
/// [`GraphError::Sqlite`] when the statement fails; a file with no `meta`
/// table is that failure, not `None`.
pub fn read_meta(conn: &Connection, key: &str) -> Result<Option<String>, GraphError> {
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
/// [`GraphError::Sqlite`] when the write fails.
pub fn write_meta(conn: &Connection, key: &str, value: &str) -> Result<(), GraphError> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

/// The migrations the database records as applied, oldest first.
///
/// # Errors
///
/// [`GraphError::Sqlite`] when the statement fails; a file with no
/// `migrations` table is that failure.
pub fn applied(conn: &Connection) -> Result<Vec<(u32, String, String)>, GraphError> {
    let mut statement =
        conn.prepare("SELECT version, description, digest FROM migrations ORDER BY version")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, u32>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut found = Vec::new();
    for row in rows {
        found.push(row?);
    }
    Ok(found)
}

/// Whether this SQLite has FTS5.
///
/// Probed by creating a table in `temp` and dropping it, because the
/// alternative is asking the C library through the one keyword this workspace
/// allows in exactly one crate, and that crate is not this one. The probe runs
/// before any migration, so a build without FTS5 refuses at open instead of
/// failing halfway through version 2.
///
/// # Errors
///
/// [`GraphError::Fts5Unavailable`] when this build of SQLite has no FTS5
/// module, and [`GraphError::Sqlite`] for any other failure of the probe.
pub fn probe_fts5(conn: &Connection) -> Result<(), GraphError> {
    let outcome = conn.execute_batch(
        "CREATE VIRTUAL TABLE temp.fts5_probe USING fts5(probe);
         DROP TABLE temp.fts5_probe;",
    );
    match outcome {
        Ok(()) => Ok(()),
        Err(error) if is_missing_module(&error) => Err(GraphError::Fts5Unavailable),
        Err(error) => Err(GraphError::Sqlite(error)),
    }
}

/// Whether a SQLite error is "this build has no such module".
fn is_missing_module(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(_, Some(message))
        if message.contains("no such module"))
}

/// Refuse a migration whose text changed after it was applied.
///
/// A database that records a version but no `migrations` table predates the
/// record; there is nothing to compare, so nothing is refused. The record is a
/// record, not the authority - `PRAGMA user_version` is.
fn verify_applied(conn: &Connection, found: u32) -> Result<(), GraphError> {
    if !has_table(conn, "migrations")? {
        return Ok(());
    }
    for (version, _, recorded) in applied(conn)? {
        if version > found {
            continue;
        }
        let Some(migration) = MIGRATIONS.iter().find(|m| m.version == version) else {
            return Err(GraphError::MigrationEdited {
                version,
                recorded,
                actual: String::from("this build carries no such migration"),
            });
        };
        let actual = digest(migration.sql);
        if actual != recorded {
            return Err(GraphError::MigrationEdited {
                version,
                recorded,
                actual,
            });
        }
    }
    Ok(())
}

/// Record a migration that has just been applied.
fn record(conn: &Connection, migration: &Migration) -> Result<(), GraphError> {
    conn.execute(
        "INSERT INTO migrations (version, description, digest) VALUES (?1, ?2, ?3)",
        rusqlite::params![
            migration.version,
            migration.description,
            digest(migration.sql)
        ],
    )?;
    Ok(())
}

/// A digest of a migration's text.
///
/// FNV-1a 64, because the property wanted is "this text changed", not
/// "this text is unforgeable", and a hash crate is a dependency no item owns.
/// Sixteen hex characters are enough to notice an edit and short enough to
/// read in a log.
#[must_use]
pub fn digest(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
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
        assert_eq!(supported_version(), 2);
    }

    #[test]
    fn applying_twice_is_a_no_op() -> Result<(), GraphError> {
        let mut conn = Connection::open_in_memory()?;
        assert_eq!(read_version(&conn)?, 0);
        assert_eq!(apply(&mut conn)?, supported_version());
        assert_eq!(read_version(&conn)?, supported_version());
        assert_eq!(apply(&mut conn)?, supported_version());
        assert_eq!(applied(&conn)?.len(), MIGRATIONS.len());
        Ok(())
    }

    #[test]
    fn every_applied_migration_is_recorded_with_its_digest() -> Result<(), GraphError> {
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        let recorded = applied(&conn)?;
        for (row, migration) in recorded.iter().zip(MIGRATIONS) {
            assert_eq!(row.0, migration.version);
            assert_eq!(row.1, migration.description);
            assert_eq!(row.2, digest(migration.sql));
        }
        Ok(())
    }

    #[test]
    fn a_newer_database_is_refused() -> Result<(), GraphError> {
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        conn.pragma_update(None, "user_version", supported_version() + 1)?;
        let error = apply(&mut conn);
        assert!(
            matches!(
                error,
                Err(GraphError::SchemaTooNew { found, supported })
                    if found == supported + 1
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn an_edited_migration_is_refused() -> Result<(), GraphError> {
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        // The record says one thing and the build carries another: exactly the
        // state a rewritten migration leaves behind.
        conn.execute(
            "UPDATE migrations SET digest = 'dead' WHERE version = 1",
            [],
        )?;
        let error = apply(&mut conn);
        assert!(
            matches!(error, Err(GraphError::MigrationEdited { version: 1, .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn the_meta_table_round_trips() -> Result<(), GraphError> {
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        assert_eq!(read_meta(&conn, "nothing")?, None);
        write_meta(&conn, "k", "1")?;
        write_meta(&conn, "k", "2")?;
        assert_eq!(read_meta(&conn, "k")?, Some(String::from("2")));
        Ok(())
    }

    #[test]
    fn the_bundled_sqlite_has_fts5() -> Result<(), GraphError> {
        let conn = Connection::open_in_memory()?;
        probe_fts5(&conn)
    }

    #[test]
    fn the_owned_tables_are_what_the_migrations_create() -> Result<(), GraphError> {
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        let mut created = objects(&conn)?;
        created.sort();
        let mut owned: Vec<String> = OWNED_TABLES.iter().map(|name| (*name).to_owned()).collect();
        owned.sort();
        // Both directions: a table the schema gained and this list misses would
        // make `open` refuse a real graph, and a name in this list that the
        // schema never creates would let a foreign table through.
        assert_eq!(
            created, owned,
            "OWNED_TABLES has drifted from the schema the migrations create"
        );
        Ok(())
    }

    #[test]
    fn an_empty_database_is_not_foreign() -> Result<(), GraphError> {
        let conn = Connection::open_in_memory()?;
        refuse_foreign(&conn)
    }

    #[test]
    fn a_foreign_table_is_refused_by_name() -> Result<(), GraphError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("CREATE TABLE widgets (id INTEGER PRIMARY KEY)")?;
        let error = refuse_foreign(&conn);
        assert!(
            matches!(error, Err(GraphError::ForeignTables { ref tables })
                if tables == &[String::from("widgets")]),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_graph_that_was_analysed_is_still_ours() -> Result<(), GraphError> {
        // `sqlite_stat1` and its siblings are SQLite's, not a program's: they
        // appear the first time anyone runs `ANALYZE`, and a guard that counted
        // them as foreign would refuse the graph it had just been asked to
        // analyse.
        let mut conn = Connection::open_in_memory()?;
        apply(&mut conn)?;
        stamp_format(&conn)?;
        conn.execute_batch("ANALYZE")?;
        assert!(
            has_table(&conn, "sqlite_stat1")?,
            "ANALYZE wrote no statistics, so this test proves nothing"
        );
        refuse_foreign(&conn)
    }

    #[test]
    fn a_digest_changes_when_the_text_does() {
        assert_eq!(digest("abc"), digest("abc"));
        assert_ne!(digest("abc"), digest("abd"));
        assert_eq!(digest("").len(), 16);
    }
}
