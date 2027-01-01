//! The index stamps the commit, and the reader refuses a tree that moved.
//!
//! # Why this is a test of its own
//!
//! `replen-graph::tests` refuses a selection when the commit the caller names and
//! the commit the index recorded disagree, and reports `no_commit` when the index
//! recorded none. Both answers are facts about the file that only a writer can
//! supply, so the pass is the thing under test: a full pass that walked the
//! workspace writes the stamp, a pass that did not stamps nothing, and the
//! reader's answer changes with it.
//!
//! The rows come from the seam's line extractor, not from `replen-extract`: this
//! file is about the stamp and the reader, and rows written by hand keep the
//! fixture a fixture rather than a parse. The same loop with the real extractor
//! is `real_pass.rs`; between them, every production piece the stamp depends on
//! is exercised.

#[path = "common/commit_stamp.rs"]
mod common;

use std::error::Error;
use std::time::{SystemTime, UNIX_EPOCH};

use replen_base::replen_graph::tests::{BlindSpotKind, Runner, TestQuery, TestSelection, tests_of};
use replen_base::replen_graph::{
    EdgeKind, Graph, GraphError, LabelProjector, NodeFacts, NodeLabelSpec, ProjectKey,
    ProjectionError, SymbolRef,
};
use replen_base::replen_index::{
    Cancel, FileKey, FullReason, IndexSettings, IndexState, Indexer, Silent, WorkBatch, WorkUnit,
};

use common::{Fixture, Lines, TestResult};

/// The commit a full pass stamps.
const COMMIT: &str = "3d1f0b6c9a2e4f8d7c5b1a0e9f3d2c4b6a8e0f1d";

/// A commit the tree is not at.
const OTHER: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f001122334";

/// A projector that labels nothing.
///
/// A projector, not a bypass: the indexer's constructor has no door that skips
/// the projection, and this test asserts rows rather than labels.
struct NoLabels;

impl LabelProjector for NoLabels {
    fn facets(&self) -> Vec<String> {
        Vec::new()
    }

    fn vocabulary(&self) -> Result<Vec<replen_base::replen_graph::LabelSpec>, ProjectionError> {
        Ok(Vec::new())
    }

    fn project(&self, _facts: &NodeFacts) -> Result<Vec<NodeLabelSpec>, ProjectionError> {
        Ok(Vec::new())
    }
}

fn settings(head: Option<&str>) -> IndexSettings {
    IndexSettings {
        head: head.map(str::to_owned),
        ..IndexSettings::default()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0))
}

/// A workspace with one test that calls one function.
fn fixture() -> Result<Fixture, Box<dyn Error>> {
    Fixture::with(&[(
        "src/a.rs",
        "test reads\nsym target\nref reads src/a.rs#target\n",
    )])
}

fn target() -> Result<SymbolRef, Box<dyn Error>> {
    Ok(SymbolRef::new(
        &Fixture::core()?,
        "src/a.rs#target".to_owned(),
    )?)
}

fn project() -> Result<ProjectKey, Box<dyn Error>> {
    Fixture::core()
}

fn selection(fixture: &Fixture, head: Option<&str>) -> Result<TestSelection, Box<dyn Error>> {
    let mut query = TestQuery::new(vec![target()?]);
    if let Some(head) = head {
        query = query.at_head(head);
    }
    Ok(tests_of(fixture.root(), &query)?)
}

#[test]
fn a_full_pass_stamps_the_commit_the_reader_names() -> TestResult {
    let fixture = fixture()?;
    let before = now_ms();
    let mut indexer = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
    );
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;
    let after = now_ms();

    assert_eq!(report.commit.as_deref(), Some(COMMIT));
    let stamped = report
        .built_at_ms
        .ok_or("a full pass with a commit stamps the clock")?;
    assert!(
        (before..=after).contains(&stamped),
        "the stamp {stamped} is not between {before} and {after}"
    );

    let found = selection(&fixture, Some(COMMIT))?;
    assert_eq!(found.graph_commit.as_deref(), Some(COMMIT));
    assert_eq!(
        found.indexed_at_ms,
        Some(stamped),
        "the reader reads the stamp"
    );
    assert_eq!(found.suite, 1);
    assert_eq!(found.direct.len(), 1, "{found:?}");
    assert_eq!(found.direct[0].via, EdgeKind::Calls);
    assert_eq!(found.direct[0].test.name, "reads");
    assert_eq!(found.direct[0].test.runner, Runner::Cargo);
    assert!(
        found
            .unknown
            .iter()
            .all(|spot| spot.kind != BlindSpotKind::NoCommit),
        "a stamped graph is not `no_commit`: {found:?}"
    );

    // The tree moved: the answer describes another commit, and answering it
    // with a row set would be worse than refusing.
    let stale = tests_of(
        fixture.root(),
        &TestQuery::new(vec![target()?]).at_head(OTHER),
    );
    assert!(
        matches!(stale, Err(GraphError::StaleGraph { .. })),
        "a stale tree must be refused: {stale:?}"
    );
    Ok(())
}

#[test]
fn a_partial_pass_stamps_nothing_and_leaves_the_rows_stable() -> TestResult {
    let fixture = fixture()?;

    // A first full pass with no commit named: the rows exist, the stamp does
    // not, and the reader says so rather than pretending the graph is fresh.
    let mut first = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(None),
    );
    let report = first.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;
    assert!(report.commit.is_none());
    let state = first.state().clone();
    let graph = first.into_sink();
    let fingerprint = graph.canonical_fingerprint()?;
    drop(graph);

    let found = selection(&fixture, None)?;
    assert_eq!(found.graph_commit, None);
    assert!(
        found
            .unknown
            .iter()
            .any(|spot| spot.kind == BlindSpotKind::NoCommit),
        "an unstamped graph answers with `no_commit`: {found:?}"
    );

    // A partial pass over the same bytes: the hash matches, nothing is parsed,
    // and the commit the caller named is not stamped, because the pass did not
    // read the rows it would be claiming.
    let mut second = Indexer::restore(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
        state,
    );
    let batch = WorkBatch::from_units([WorkUnit::Touched(FileKey::new(project()?, "src/a.rs"))]);
    let report = second.apply(batch, &Cancel::new(), &mut Silent)?;
    assert!(report.parsed.is_empty(), "the hash matched");
    assert!(
        report.commit.is_none(),
        "a partial pass cannot claim the tree"
    );
    let graph = second.sink();
    assert_eq!(
        graph.canonical_fingerprint()?,
        fingerprint,
        "a pass that parsed nothing left the rows alone"
    );
    drop(second);

    let found = selection(&fixture, None)?;
    assert_eq!(found.graph_commit, None);

    // The next full walk does stamp it, and the row fingerprint is the same: the
    // stamp is a fact about the file, not a row the dump compares.
    let mut third = Indexer::restore(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
        initial_state(&fixture)?,
    );
    let report = third.full_pass(FullReason::Requested, &Cancel::new(), &mut Silent)?;
    assert_eq!(report.commit.as_deref(), Some(COMMIT));
    assert_eq!(
        third.sink().canonical_fingerprint()?,
        fingerprint,
        "the stamp does not change the graph"
    );
    let found = selection(&fixture, Some(COMMIT))?;
    assert_eq!(found.graph_commit.as_deref(), Some(COMMIT));
    Ok(())
}

#[test]
fn a_cancelled_pass_writes_no_stamp() -> TestResult {
    let fixture = fixture()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
    );
    let cancel = Cancel::new();
    cancel.cancel();
    let report = indexer.full_pass(FullReason::Startup, &cancel, &mut Silent)?;
    assert!(report.cancelled);
    assert!(
        report.commit.is_none(),
        "a cancelled pass read no tree to stamp"
    );
    // The pass stopped before it wrote anything, so the graph holds no row of
    // the workspace at all - the stamp is not the only thing it did not write.
    assert!(!indexer.sink().canonical_dump()?.contains("src/a.rs"));
    Ok(())
}

/// The state a fresh indexer starts from.
///
/// A `restore` needs a state, and an empty one makes the third pass the harder
/// case: with no recorded hash every file is parsed and upserted again, so the
/// fingerprint holding means the rows are idempotent and the stamp wrote
/// nothing the dump compares - not merely that a skipped pass changed nothing.
fn initial_state(_fixture: &Fixture) -> Result<IndexState, Box<dyn Error>> {
    Ok(IndexState::new())
}
