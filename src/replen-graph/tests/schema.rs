//! The schema version lives in the database, and an older store upgrades.
//!
//! `migration_upgrade` is the evidence the item names: a database as the
//! previous version left it, opened by this build, must come back at the new
//! version with its rows intact and with anything derived from those rows
//! rebuilt rather than left empty. The full-text backfill is the part that is
//! easy to forget and impossible to notice: an index that only covers rows
//! written after the upgrade answers "no such symbol" for every symbol the
//! graph already had.

pub mod common;

use std::error::Error;

use replen_base::replen_graph::{Graph, GraphError, ProjectKey, SymbolKind, schema};
use rusqlite::Connection;

#[test]
fn migration_upgrade_keeps_rows_and_backfills_full_text() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("migration-upgrade")?;
    let path = dir.join("graph.db");

    // A database as version 1 left it. Built by running version 1's migration,
    // not by hand: the point is that the code path an older build ran is the
    // code path this test runs.
    {
        let mut conn = Connection::open(&path)?;
        assert_eq!(schema::apply_to(&mut conn, 1)?, 1);
        conn.execute_batch(
            "INSERT INTO projects (id, name, root) VALUES ('core', 'Core', 'crates/core');
             INSERT INTO files (project_id, path, language, hash, size)
                 VALUES ('core', 'src/store.rs', 'rust', 'hash-store', 1200);
             INSERT INTO symbols
                 (project_id, key, scip_id, human_key, kind, signature, file_id,
                  start_line, start_col, end_line, end_col, container, visibility)
                 VALUES ('core', 'src/store.rs#Store::open',
                         'scip-rust cargo . . Store#open().', 'Store::open', 'function',
                         'pub fn open(path: &Path) -> Result<Self>', 1, 6, 4, 9, 5, NULL,
                         'public');
             INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
                 VALUES (1, 1, 'calls', 'exact', 'scip', 1, 8);",
        )?;
        assert_eq!(schema::read_version(&conn)?, 1);
        // The tables version 2 introduces are not there yet, which is what
        // makes the upgrade a real one.
        let before: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'fts_symbols'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(before, 0);
    }

    // This build opens it, which upgrades it in place.
    let graph = Graph::open(&path)?;
    assert_eq!(graph.schema_version()?, schema::supported_version());
    assert!(schema::supported_version() > 1);

    // The row survived, unchanged, and the precise identity came with it.
    let found = graph.search_symbols("open", 10)?;
    assert_eq!(found.len(), 1, "the upgraded symbol is not searchable");
    assert_eq!(found[0].symbol.key(), "src/store.rs#Store::open");
    assert_eq!(found[0].kind, SymbolKind::Function);
    assert_eq!(
        found[0].signature.as_deref(),
        Some("pub fn open(path: &Path) -> Result<Self>")
    );

    // Both migrations are recorded, with the digests this build carries.
    let applied = schema::applied(&Connection::open(&path)?)?;
    assert_eq!(applied.len(), schema::MIGRATIONS.len());
    for (row, migration) in applied.iter().zip(schema::MIGRATIONS) {
        assert_eq!(row.0, migration.version);
        assert_eq!(row.1, migration.description);
        assert_eq!(row.2, schema::digest(migration.sql));
    }

    // And the database is now a graph this build can write to.
    let mut graph = Graph::open(&path)?;
    let mut batch = replen_base::replen_graph::Snapshot::new();
    batch.project(replen_base::replen_graph::ProjectSpec::new(
        ProjectKey::parse("app")?,
        "App",
        "crates/app",
    )?);
    assert_eq!(graph.write(&batch)?.projects, 1);
    Ok(())
}

#[test]
fn the_schema_version_is_in_the_database() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("version")?;
    let path = dir.join("graph.db");
    drop(Graph::open(&path)?);

    // Read by a connection that knows nothing about this build's constants.
    let conn = Connection::open(&path)?;
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, schema::supported_version());
    assert!(version > 0, "a written database must record a version");

    let recorded: i64 = conn.query_row("SELECT COUNT(*) FROM migrations", [], |row| row.get(0))?;
    assert_eq!(
        usize::try_from(recorded)?,
        schema::MIGRATIONS.len(),
        "every migration must be recorded in the database"
    );
    let format = schema::read_meta(&conn, schema::FORMAT_KEY)?;
    assert_eq!(format.as_deref(), Some(schema::FORMAT));
    Ok(())
}

#[test]
fn a_newer_database_is_refused_on_open() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("newer")?;
    let path = dir.join("graph.db");
    drop(Graph::open(&path)?);
    {
        let conn = Connection::open(&path)?;
        conn.pragma_update(None, "user_version", schema::supported_version() + 1)?;
    }
    let error = Graph::open(&path);
    match error {
        Err(GraphError::SchemaTooNew { found, supported }) => {
            assert_eq!(found, supported + 1);
        }
        Err(other) => panic!("unexpected: {other:?}"),
        Ok(_) => panic!("a newer database was opened"),
    }
    Ok(())
}

#[test]
fn a_file_of_another_format_is_refused() -> Result<(), Box<dyn Error>> {
    // A database this build never wrote. Not a graph whose tag was tampered
    // with: the case the guard exists for is a path that already holds another
    // program's data, and a tag cannot refuse that one, because a foreign
    // database has no `meta` table to keep a tag in.
    let dir = common::TempDir::new("foreign")?;
    let path = dir.join("graph.db");
    {
        let conn = Connection::open(&path)?;
        conn.execute_batch(
            "CREATE TABLE widgets (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             INSERT INTO widgets (name) VALUES ('sprocket');",
        )?;
    }
    let before = std::fs::read(&path)?;

    let error = Graph::open(&path);
    match error {
        Err(GraphError::ForeignTables { tables }) => {
            assert_eq!(tables, vec![String::from("widgets")]);
        }
        Err(other) => panic!("unexpected: {other:?}"),
        Ok(_) => panic!("a foreign database was opened"),
    }

    // The guard runs before the first write, so the file is untouched: the same
    // bytes, no journal beside it, the other program's row still there, and no
    // graph table stamped into it.
    assert_eq!(
        std::fs::read(&path)?,
        before,
        "the refused file was modified"
    );
    assert!(
        !dir.join("graph.db-wal").exists(),
        "a refused file was opened for writing"
    );
    let conn = Connection::open(&path)?;
    let name: String = conn.query_row("SELECT name FROM widgets", [], |row| row.get(0))?;
    assert_eq!(name, "sprocket");
    let graph_tables: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('symbols', 'files', 'meta')",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(
        graph_tables, 0,
        "a graph table was written into a foreign database"
    );
    Ok(())
}

#[test]
fn a_graph_whose_format_tag_names_another_format_is_refused() -> Result<(), Box<dyn Error>> {
    // The other half of the guard: the tables say graph, the one row that says
    // which graph was overwritten. The tables let the file be identified; the
    // tag is what refuses it.
    let dir = common::TempDir::new("format")?;
    let path = dir.join("graph.db");
    drop(Graph::open(&path)?);
    {
        let conn = Connection::open(&path)?;
        schema::write_meta(&conn, schema::FORMAT_KEY, "something-else")?;
    }
    let error = Graph::open(&path);
    match error {
        Err(GraphError::WrongFormat { found }) => assert_eq!(found, "something-else"),
        Err(other) => panic!("unexpected: {other:?}"),
        Ok(_) => panic!("a database of another format was opened"),
    }
    Ok(())
}

#[test]
fn a_graph_with_no_migration_record_is_refused() -> Result<(), Box<dyn Error>> {
    // The third answer, and the one that makes the tag unnecessary for a real
    // graph: every table is one a migration creates, and yet nothing in the
    // file says a build wrote them. An older build wrote the schema before the
    // tag existed and left the `migrations` record behind, so the record - a
    // digest this build can verify - is what a graph has and an impostor does
    // not.
    //
    // Built by deleting the two rows rather than by hand: the schema is
    // exactly what `apply` produced, and only the evidence that a build wrote
    // it is gone.
    let dir = common::TempDir::new("unrecorded")?;
    let path = dir.join("graph.db");
    drop(Graph::open(&path)?);
    {
        let conn = Connection::open(&path)?;
        conn.execute_batch("DELETE FROM migrations; DELETE FROM meta;")?;
    }
    let before = std::fs::read(&path)?;

    let error = Graph::open(&path);
    match error {
        Err(GraphError::Unrecorded) => {}
        Err(other) => panic!("unexpected: {other:?}"),
        Ok(_) => panic!("a database with no record of a migration was opened"),
    }
    assert_eq!(
        std::fs::read(&path)?,
        before,
        "the refused file was modified"
    );
    Ok(())
}

#[test]
fn a_graph_with_no_meta_table_is_refused() -> Result<(), Box<dyn Error>> {
    // The same refusal by the other road: the tables are the schema's, and the
    // table that would hold the tag is not there at all, so no tag can be read
    // and none can be written.
    let dir = common::TempDir::new("no-meta")?;
    let path = dir.join("graph.db");
    drop(Graph::open(&path)?);
    {
        let conn = Connection::open(&path)?;
        conn.execute_batch("DROP TABLE migrations; DROP TABLE meta;")?;
    }

    let error = Graph::open(&path);
    match error {
        Err(GraphError::Unrecorded) => {}
        Err(other) => panic!("unexpected: {other:?}"),
        Ok(_) => panic!("a database with no `meta` table was opened"),
    }
    Ok(())
}

#[test]
fn an_empty_file_is_initialised_rather_than_refused() -> Result<(), Box<dyn Error>> {
    // "Empty" and "foreign" are the two answers the guard has to keep apart: a
    // file with no table holds nothing that identifies it, so it is ours to
    // initialise - and every workspace's first run is that file.
    let dir = common::TempDir::new("empty")?;
    let path = dir.join("graph.db");
    std::fs::File::create(&path)?;
    assert_eq!(std::fs::metadata(&path)?.len(), 0);

    let graph = Graph::open(&path)?;
    assert_eq!(graph.schema_version()?, schema::supported_version());
    drop(graph);

    let conn = Connection::open(&path)?;
    assert_eq!(
        schema::read_meta(&conn, schema::FORMAT_KEY)?.as_deref(),
        Some(schema::FORMAT)
    );
    Ok(())
}

#[test]
fn deleting_a_file_cascades_to_symbols_occurrences_and_edges() -> Result<(), Box<dyn Error>> {
    // `prune_file` relies on the schema's `ON DELETE CASCADE` rather than
    // repeating the deletes, so the cascades are the operation's correctness and
    // this test holds them to it. The delete is issued here as plain SQL,
    // through a connection that knows nothing about this crate, so what is
    // asserted is the schema and not a helper that might have done the work
    // itself.
    let dir = common::TempDir::new("cascade")?;
    let path = dir.join("graph.db");
    let fixture = common::fixture()?;
    {
        let mut graph = Graph::open(&path)?;
        for batch in &fixture.batches {
            graph.write(batch)?;
        }
    }

    let conn = Connection::open(&path)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let file_id = |project: &str, path: &str| -> Result<i64, Box<dyn Error>> {
        Ok(conn.query_row(
            "SELECT id FROM files WHERE project_id = ?1 AND path = ?2",
            [project, path],
            |row| row.get(0),
        )?)
    };
    let store = file_id("core", "src/store.rs")?;
    let main = file_id("core", "src/main.rs")?;

    // What the delete has to take with it, counted before it goes.
    let symbols: Vec<i64> = {
        let mut statement = conn.prepare("SELECT id FROM symbols WHERE file_id = ?1")?;
        let rows = statement.query_map([store], |row| row.get::<_, i64>(0))?;
        let mut found = Vec::new();
        for row in rows {
            found.push(row?);
        }
        found
    };
    assert_eq!(
        symbols.len(),
        3,
        "the fixture's store.rs defines three symbols"
    );
    // The definition in store.rs and the reference main.rs draws to it: the
    // second one is what makes the cascade more than a row-local delete.
    let occurrences: i64 = conn.query_row(
        "SELECT COUNT(*) FROM occurrences
         WHERE file_id = ?1
            OR symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)",
        [store],
        |row| row.get(0),
    )?;
    assert_eq!(
        occurrences, 2,
        "the fixture's occurrences at store.rs changed"
    );
    let edges: i64 = conn.query_row(
        "SELECT COUNT(*) FROM edges
         WHERE file_id = ?1
            OR src IN (SELECT id FROM symbols WHERE file_id = ?1)
            OR dst IN (SELECT id FROM symbols WHERE file_id = ?1)",
        [store],
        |row| row.get(0),
    )?;
    assert_eq!(edges, 4, "the fixture's edges at store.rs changed");

    conn.execute("DELETE FROM files WHERE id = ?1", [store])?;

    // One delete, and the foreign keys took the rest.
    let files: i64 =
        conn.query_row("SELECT COUNT(*) FROM files WHERE id = ?1", [store], |row| {
            row.get(0)
        })?;
    assert_eq!(files, 0);
    for id in &symbols {
        let left: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM symbols WHERE id = ?1)
                  + (SELECT COUNT(*) FROM occurrences WHERE symbol_id = ?1)
                  + (SELECT COUNT(*) FROM edges WHERE src = ?1 OR dst = ?1)",
            [id],
            |row| row.get(0),
        )?;
        assert_eq!(left, 0, "symbol {id} outlived the file that defined it");
    }
    let dangling: i64 = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM occurrences WHERE file_id = ?1)
              + (SELECT COUNT(*) FROM edges WHERE file_id = ?1)",
        [store],
        |row| row.get(0),
    )?;
    assert_eq!(dangling, 0, "rows still name the file that is gone");

    // And the cascade is scoped to what the file owned: the file beside it kept
    // its symbols.
    let survivors: i64 = conn.query_row(
        "SELECT COUNT(*) FROM symbols WHERE file_id = ?1",
        [main],
        |row| row.get(0),
    )?;
    assert_eq!(
        survivors, 1,
        "deleting one file took another file's symbols"
    );
    Ok(())
}

#[test]
fn the_graph_lives_under_the_index_directory() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("location")?;
    let expected = replen_base::replen_graph::path_in(dir.path());
    assert_eq!(replen_base::replen_graph::path_in(dir.path()), expected);

    // `open_in` creates the directory the SPEC puts derived state in.
    let mut graph = Graph::open_in(dir.path())?;
    assert!(expected.exists(), "{} was not created", expected.display());
    assert_eq!(graph.schema_version()?, schema::supported_version());
    let mut batch = replen_base::replen_graph::Snapshot::new();
    batch.project(replen_base::replen_graph::ProjectSpec::new(
        ProjectKey::parse("core")?,
        "Core",
        "crates/core",
    )?);
    assert_eq!(graph.write(&batch)?.total(), 1);
    Ok(())
}
