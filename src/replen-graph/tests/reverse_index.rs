//! The reverse index exists, and the reverse traversal uses it.
//!
//! A wall-clock test would pass on a fixture of four edges whether or not the
//! index exists, so this asserts the **query plan**: SQLite is asked how it
//! intends to answer the statement the code actually runs, and the answer has
//! to name the index. The plan is then checked a second time with the index
//! dropped, because an assertion that cannot fail is not an assertion - the
//! control proves the check reads the plan and not a comment.
//!
//! The statement is taken from `replen_base::replen_graph::queries::REVERSE_TRAVERSAL`, the
//! constant `Graph::references_to` runs. A copy of the SQL in this file would
//! prove that the schema has the index; the constant proves the code uses it.

pub mod common;

use std::error::Error;

use common::fixture;
use replen_base::replen_graph::{EdgeKind, Graph, queries};
use rusqlite::Connection;

/// The plan SQLite gives a statement, one row per step, flattened for an
/// assertion message.
fn plan(
    conn: &Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let mut rows = statement.query(params)?;
    let mut steps = Vec::new();
    while let Some(row) = rows.next()? {
        steps.push(row.get::<_, String>(3)?);
    }
    Ok(steps)
}

#[test]
fn reverse_index_used_by_reverse_traversal() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("reverse-index")?;
    let path = dir.join("graph.db");

    let fixture = fixture()?;
    let dst = {
        let mut graph = Graph::open(&path)?;
        for batch in &fixture.batches {
            graph.write(batch)?;
        }
        // The traversal itself, so the rows it reads are the fixture's.
        let found = graph.references_to(&fixture.open, EdgeKind::Calls)?;
        assert_eq!(found.len(), 2, "two edges call Store::open: {found:?}");
        fixture.open.clone()
    };

    // A second connection, so the plan is read from the committed database
    // rather than from a statement cache inside the graph.
    let conn = Connection::open(&path)?;
    let dst_id: i64 = conn.query_row(
        queries::SYMBOL_ID_BY_KEY,
        rusqlite::params![dst.project().as_str(), dst.key()],
        |row| row.get(0),
    )?;

    let indexed = plan(
        &conn,
        queries::REVERSE_TRAVERSAL,
        rusqlite::params![dst_id, EdgeKind::Calls.tag()],
    )?;
    let rendered = indexed.join(" | ");
    assert!(
        indexed
            .iter()
            .any(|step| step.contains("USING INDEX edges_dst_kind")),
        "the reverse traversal does not use edges_dst_kind: {rendered}"
    );
    assert!(
        !indexed
            .iter()
            .any(|step| step.starts_with("SCAN edges") || step.starts_with("SCAN e")),
        "the reverse traversal scans edges: {rendered}"
    );

    // The control: without the index the same statement cannot do anything but
    // scan, so the assertions above are reading the plan.
    conn.execute("DROP INDEX edges_dst_kind", [])?;
    let unindexed = plan(
        &conn,
        queries::REVERSE_TRAVERSAL,
        rusqlite::params![dst_id, EdgeKind::Calls.tag()],
    )?;
    let rendered = unindexed.join(" | ");
    assert!(
        unindexed
            .iter()
            .any(|step| step.starts_with("SCAN edges") || step.starts_with("SCAN e")),
        "the control did not fall back to a scan, so the plan check is not \
         reading the access path: {rendered}"
    );
    Ok(())
}

#[test]
fn forward_index_used_by_forward_traversal() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("forward-index")?;
    let path = dir.join("graph.db");

    let fixture = fixture()?;
    let src = {
        let mut graph = Graph::open(&path)?;
        for batch in &fixture.batches {
            graph.write(batch)?;
        }
        let found = graph.references_from(&fixture.main, EdgeKind::Calls)?;
        assert_eq!(found.len(), 1, "main calls one thing: {found:?}");
        assert_eq!(found[0].dst, fixture.open);
        fixture.main.clone()
    };

    let conn = Connection::open(&path)?;
    let src_id: i64 = conn.query_row(
        queries::SYMBOL_ID_BY_KEY,
        rusqlite::params![src.project().as_str(), src.key()],
        |row| row.get(0),
    )?;
    let steps = plan(
        &conn,
        queries::FORWARD_TRAVERSAL,
        rusqlite::params![src_id, EdgeKind::Calls.tag()],
    )?;
    assert!(
        steps
            .iter()
            .any(|step| step.contains("USING INDEX edges_src_kind")),
        "the forward traversal does not use edges_src_kind: {}",
        steps.join(" | ")
    );
    Ok(())
}

#[test]
fn the_mandatory_indices_are_in_the_database() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("indices")?;
    let path = dir.join("graph.db");
    drop(Graph::open(&path)?);

    let conn = Connection::open(&path)?;
    let mut statement =
        conn.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND name = ?1")?;
    for index in [
        "edges_src_kind",
        "edges_dst_kind",
        "symbols_scip_id",
        "symbols_project_key",
        "files_project_path",
    ] {
        let found: Option<String> = statement
            .query_row([index], |row| row.get(0))
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?;
        assert_eq!(found.as_deref(), Some(index), "index `{index}` is missing");
    }
    Ok(())
}
