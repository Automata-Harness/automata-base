//! The edge rule, enforced where the type cannot reach.
//!
//! `model::Edge` cannot be built with a hand-written confidence: its fields are
//! private and `ApproximateConfidence` has no `exact`. That is the first
//! defence. This file tests the second and third - the `CHECK` that refuses a
//! raw insert, and the foreign key that refuses an endpoint the graph does not
//! hold - because a migration, a debug script or a future writer can reach the
//! table without going through the type.

pub mod common;

use std::error::Error;

use common::{TempDir, fixture};
use replen_base::replen_graph::{
    Edge, EdgeKind, EdgeSource, Graph, GraphError, Provenance, SymbolRef,
};
use rusqlite::Connection;

#[test]
fn an_exact_edge_cannot_be_stored_without_the_precise_tier() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("exact-check")?;
    let path = dir.join("graph.db");
    let fixture = fixture()?;
    {
        let mut graph = Graph::open(&path)?;
        for batch in &fixture.batches {
            graph.write(batch)?;
        }
    }

    let conn = Connection::open(&path)?;
    // `exact` from the approximate tier: the claim the type system refuses to
    // express, written straight into the table.
    let refused = conn.execute(
        "INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
         VALUES (1, 2, 'calls', 'exact', 'tree-sitter', 1, 1)",
        [],
    );
    assert!(
        refused.is_err(),
        "the schema accepted an exact edge from tree-sitter"
    );
    assert!(
        refused
            .as_ref()
            .err()
            .is_some_and(|error| error.to_string().contains("CHECK")),
        "the refusal is not the CHECK constraint: {refused:?}"
    );

    // The honest spelling of the same edge is accepted.
    conn.execute(
        "INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
         VALUES (1, 2, 'calls', 'heuristic', 'tree-sitter', 1, 1)",
        [],
    )?;
    Ok(())
}

#[test]
fn an_edge_whose_endpoint_is_not_in_the_graph_is_refused() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("edge-endpoint")?;
    let mut graph = Graph::open(dir.join("graph.db"))?;
    let fixture = fixture()?;
    graph.write(&fixture.batches[0])?;

    let ghost = SymbolRef::new(fixture.open.project(), "src/store.rs#ghost")?;
    let mut batch = replen_base::replen_graph::Snapshot::new();
    batch.edge(Edge::new(
        ghost,
        fixture.open.clone(),
        EdgeKind::Calls,
        EdgeSource::heuristic(Provenance::TreeSitter),
    ));
    let error = graph.write(&batch);
    assert!(
        matches!(error, Err(GraphError::UnknownSymbol { .. })),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn a_file_of_an_unknown_project_is_refused() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("file-project")?;
    let mut graph = Graph::open(dir.join("graph.db"))?;

    let ghost = replen_base::replen_graph::ProjectKey::parse("ghost")?;
    let mut batch = replen_base::replen_graph::Snapshot::new();
    batch.file(replen_base::replen_graph::FileSpec::new(
        &ghost,
        "src/lib.rs",
        "rust",
        "hash",
    )?);
    let error = graph.write(&batch);
    assert!(
        matches!(error, Err(GraphError::UnknownProject { ref project }) if project == "ghost"),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn the_edge_vocabulary_is_the_one_the_schema_accepts() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("edge-vocabulary")?;
    let path = dir.join("graph.db");
    let fixture = fixture()?;
    {
        let mut graph = Graph::open(&path)?;
        for batch in &fixture.batches {
            graph.write(batch)?;
        }
    }

    let conn = Connection::open(&path)?;
    // Every confidence and every provenance this build can spell is a value
    // the schema accepts, except the pair the rule forbids. Each row carries
    // its own line so the identity index cannot make the test pass for the
    // wrong reason.
    let mut line = 0_i64;
    for confidence in replen_base::replen_graph::Confidence::ALL {
        for provenance in Provenance::ALL {
            if *confidence == replen_base::replen_graph::Confidence::Exact
                && *provenance != Provenance::Scip
            {
                continue;
            }
            let kind = if *confidence == replen_base::replen_graph::Confidence::Exact {
                Provenance::Scip
            } else {
                *provenance
            };
            line += 1;
            conn.execute(
                "INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
                 VALUES (1, 2, 'references', ?1, ?2, NULL, ?3)",
                rusqlite::params![confidence.tag(), kind.tag(), line],
            )?;
        }
    }
    // A word outside the vocabulary is refused by the schema too.
    assert!(
        conn.execute(
            "INSERT INTO edges (src, dst, kind, confidence, provenance, file_id, line)
             VALUES (1, 2, 'references', 'certain', 'scip', NULL, NULL)",
            [],
        )
        .is_err()
    );
    Ok(())
}
