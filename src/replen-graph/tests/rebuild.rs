//! A full rebuild and an incremental build produce the same logical graph.
//!
//! "The same" is defined by `Graph::canonical_dump`: a fixed table order, rows
//! in a fixed order, every column as text, every foreign key as the logical
//! identity it points at. Row ids are not part of it, because a rebuild assigns
//! different integers to the same symbols and a byte comparison of the file
//! would fail on a correct rebuild.

pub mod common;

use std::error::Error;

use common::{Fixture, TempDir, fixture};
use replen_base::replen_graph::{EdgeKind, Graph};

/// Build the graph incrementally: one batch at a time, the way an indexer
/// would apply the deltas it discovered.
fn incremental(graph: &mut Graph, fixture: &Fixture) -> Result<(), Box<dyn Error>> {
    for batch in &fixture.batches {
        let counts = graph.write(batch)?;
        assert!(counts.total() > 0, "a batch applied nothing");
    }
    Ok(())
}

#[test]
fn rebuild_matches_incremental() -> Result<(), Box<dyn Error>> {
    let incremental_dir = TempDir::new("rebuild-incremental")?;
    let rebuild_dir = TempDir::new("rebuild-full")?;

    let fixture = fixture()?;

    let mut incrementally = Graph::open(incremental_dir.join("graph.db"))?;
    incremental(&mut incrementally, &fixture)?;
    let incremental_dump = incrementally.canonical_dump()?;

    let mut rebuilt = Graph::open(rebuild_dir.join("graph.db"))?;
    // Twice: the second rebuild starts from a populated graph, so the clearing
    // path is exercised and not only the empty one.
    rebuilt.rebuild(&fixture.merged())?;
    let first = rebuilt.canonical_dump()?;
    rebuilt.rebuild(&fixture.merged())?;
    let second = rebuilt.canonical_dump()?;

    assert_eq!(
        first, incremental_dump,
        "a rebuild does not hold the same facts as an incremental build"
    );
    assert_eq!(first, second, "a rebuild is not idempotent");
    assert_eq!(
        rebuilt.canonical_fingerprint()?,
        incrementally.canonical_fingerprint()?,
        "the fingerprints disagree"
    );
    Ok(())
}

#[test]
fn a_reapplied_batch_does_not_duplicate_edges() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("rebuild-reapply")?;
    let fixture = fixture()?;

    let mut graph = Graph::open(dir.join("graph.db"))?;
    incremental(&mut graph, &fixture)?;
    let once = graph.canonical_dump()?;

    // The same batches again: an incremental build re-emits the rows of a file
    // it re-indexed, and the graph must not grow a second copy of each edge.
    incremental(&mut graph, &fixture)?;
    assert_eq!(
        once,
        graph.canonical_dump()?,
        "a re-applied batch changed the graph"
    );

    let calls = graph.references_to(&fixture.open, EdgeKind::Calls)?;
    assert_eq!(calls.len(), 2, "edges were duplicated: {calls:?}");
    Ok(())
}

#[test]
fn the_dump_renders_logical_identity_not_row_ids() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("rebuild-dump")?;
    let fixture = fixture()?;

    let mut graph = Graph::open(dir.join("graph.db"))?;
    incremental(&mut graph, &fixture)?;
    let dump = graph.canonical_dump()?;

    // Every row is on one line, and the tables are all named.
    for table in [
        "projects",
        "files",
        "symbols",
        "occurrences",
        "edges",
        "notes",
        "note_links",
        "labels",
        "node_labels",
        "coverage_claims",
        "coverage_state",
    ] {
        assert!(
            dump.lines().any(|line| line == table),
            "the dump has no `{table}` section"
        );
    }
    // A symbol row names its file by path and its container by key, not by the
    // integer the row happens to hold.
    assert!(
        dump.contains("core\u{1f}src/store.rs#Store::open\u{1f}scip-rust cargo . . Store#open()."),
        "the symbol row does not render its precise identity"
    );
    // The derived tables are not compared, because they are derived from rows
    // that are.
    assert!(!dump.contains("fts_symbols"));
    assert!(!dump.contains("migrations"));
    Ok(())
}
