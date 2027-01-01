//! An approximate write cannot erase a precise identity, in either order.
//!
//! `symbols.scip_id` is the graph's record that the precise tier saw a
//! definition. No semantic query reads it; only `canonical_dump` does. An edge
//! carries its own `confidence` and `provenance`, and `edges_identity` keys on
//! provenance, so a cleared column demotes no edge and no semantic query
//! notices the loss.
//!
//! The loss is at the identity guard. `symbols_scip_id` is unique because one
//! SCIP symbol is one definition; a cleared column leaves the identity
//! unclaimed, and the next precise write of that symbol is accepted on whatever
//! key the producer names - a second row claiming one definition, or the
//! identity moved onto a row that is not the definition at all. Both are silent,
//! and both are what the index exists to refuse.
//!
//! Both tiers write the same row. The approximate tier runs over the whole tree
//! on every re-index and has no SCIP identity to offer; the precise tier runs
//! when an index is available and carries one. Neither order is a caller's
//! mistake, so neither order may lose a fact the other holds. `replen-scip` used to
//! document the one order that worked, which is a requirement on every future
//! caller; these tests are why it does not have to.
//!
//! The third test is the control on the other side: this is "an approximate
//! write keeps it", not "the column is never written again". A precise write of
//! a different identity is a rename, and it must replace what is there.
//!
//! The second and the fourth are the ones that fail when the fix is reverted.
//! In the second, the `scip_id` assertion is what reddens; asserting that the
//! edge is still `exact` proves the post-condition but cannot see the guard,
//! because it passes with the column NULL. The fourth asks the index instead -
//! a second key claiming a claimed `scip_id` must be refused. The fifth records
//! a decision rather than pinning the fix: a batch that stops naming a
//! definition keeps its identity, because removing a row is `prune_file`'s work
//! and never an upsert's. It cannot redden for this defect, since a batch that
//! names only `Store::close` never touches `Store::open`'s row.

use std::error::Error;

use replen_base::replen_graph::{
    Confidence, Edge, EdgeKind, EdgeRecord, EdgeSource, FileSpec, Graph, GraphError, ProjectKey,
    ProjectSpec, Provenance, Range, ScipOccurrence, Snapshot, SymbolDraft, SymbolKind, SymbolRef,
    local_key,
};

/// The project every symbol in this file lives in.
const CORE: &str = "core";

/// The one file both tiers describe.
const PATH: &str = "src/store.rs";

/// The SCIP symbol of `Store::open`, as an indexer would spell it.
const OPEN_SCIP: &str = "scip-rust cargo . . Store#open().";

/// A different SCIP symbol for the same row: the precise tier naming another
/// definition, which is what a rename looks like from here.
const RENAMED_SCIP: &str = "scip-rust cargo . . Store#reopen().";

/// The NULL marker a canonical dump renders an empty column as.
const NULL: &str = "\u{1d}";

/// A graph with one project and one file, and no symbol yet.
///
/// In memory, because the property is about the statements and not about a file
/// on disk: a fixture that needed a directory would be a fixture that could fail
/// for a reason that has nothing to do with write order.
fn empty() -> Result<Graph, Box<dyn Error>> {
    let project = ProjectKey::parse(CORE)?;
    let mut base = Snapshot::new();
    base.project(ProjectSpec::new(project.clone(), "Core", "crates/core")?);
    base.file(FileSpec::new(&project, PATH, "rust", "hash-store")?);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&base)?;
    Ok(graph)
}

/// One tier's batch for the same two symbols.
///
/// `precise` is the identity the tier holds for `Store::open`, and `None` is the
/// approximate tier, which holds none. The edge between the two symbols is
/// whatever that tier can honestly claim: `exact` from the precise tier, and a
/// `heuristic` re-emission from the approximate one, which is what a cheap
/// re-index writes over an edge it cannot confirm.
fn tier(
    project: &ProjectKey,
    precise: Option<&ScipOccurrence>,
) -> Result<Snapshot, Box<dyn Error>> {
    let mut batch = Snapshot::new();
    let mut open = SymbolDraft::new(
        project,
        local_key(PATH, "Store::open"),
        "Store::open",
        SymbolKind::Function,
        PATH,
        Range::new(6, 4, 9, 5)?,
    )?;
    if let Some(occurrence) = precise {
        open = open.precise(occurrence);
    }
    let open = batch.symbol(open)?;
    let close = batch.symbol(SymbolDraft::new(
        project,
        local_key(PATH, "Store::close"),
        "Store::close",
        SymbolKind::Function,
        PATH,
        Range::new(11, 4, 13, 5)?,
    )?)?;
    let source = precise.map_or_else(
        || EdgeSource::heuristic(Provenance::TreeSitter),
        EdgeSource::precise,
    );
    batch.edge(Edge::new(open, close, EdgeKind::Calls, source).at(PATH, 8));
    Ok(batch)
}

/// One tier's batch for a single symbol, named by its qualified part.
///
/// The narrow shape the identity tests need: a batch that carries one row and
/// says nothing about any other, which is how a producer hands the graph a
/// second key or drops a definition from a later pass.
fn one(
    project: &ProjectKey,
    qualified: &str,
    precise: Option<&ScipOccurrence>,
) -> Result<Snapshot, Box<dyn Error>> {
    let mut batch = Snapshot::new();
    let mut draft = SymbolDraft::new(
        project,
        local_key(PATH, qualified),
        qualified,
        SymbolKind::Function,
        PATH,
        Range::new(6, 4, 9, 5)?,
    )?;
    if let Some(occurrence) = precise {
        draft = draft.precise(occurrence);
    }
    batch.symbol(draft)?;
    Ok(batch)
}

#[test]
fn a_precise_identity_survives_an_approximate_write() -> Result<(), Box<dyn Error>> {
    let project = ProjectKey::parse(CORE)?;
    let mut graph = empty()?;

    let occurrence = ScipOccurrence::new(OPEN_SCIP, PATH, Range::new(6, 4, 6, 16)?)?;
    graph.write(&tier(&project, Some(&occurrence))?)?;
    // The cheap tier runs over the same file again, as a re-index does. It has
    // no SCIP identity to offer, so it has none to contribute - and none to
    // erase.
    graph.write(&tier(&project, None)?)?;

    let dump = graph.canonical_dump()?;
    // This assertion is the test's discriminator: restore
    // `scip_id = excluded.scip_id` and it fails, while the edge assertions
    // below still pass. Keep it; the edge checks prove a post-condition the
    // defect does not break.
    assert_eq!(
        scip_id(&dump, &local_key(PATH, "Store::open")),
        Some(OPEN_SCIP),
        "the approximate write erased the precise identity:\n{dump}"
    );
    // The approximate pass re-emitted its own weaker claim over the same two
    // symbols. It must sit beside the exact edge rather than replace it. This
    // holds with or without the fix, so it is not what detects the defect.
    let edges = calls_edges(&graph, &project)?;
    assert_eq!(
        edges.len(),
        2,
        "the approximate pass did not re-emit its own edge: {edges:?}"
    );
    the_one_exact_edge(&edges, &project)?;
    Ok(())
}

#[test]
fn the_write_order_does_not_change_the_scip_id() -> Result<(), Box<dyn Error>> {
    let project = ProjectKey::parse(CORE)?;

    let mut approximate_first = empty()?;
    approximate_first.write(&tier(&project, None)?)?;
    let occurrence = ScipOccurrence::new(OPEN_SCIP, PATH, Range::new(6, 4, 6, 16)?)?;
    approximate_first.write(&tier(&project, Some(&occurrence))?)?;

    let mut precise_first = empty()?;
    precise_first.write(&tier(&project, Some(&occurrence))?)?;
    precise_first.write(&tier(&project, None)?)?;

    for (order, graph) in [
        ("approximate first", &approximate_first),
        ("precise first", &precise_first),
    ] {
        let dump = graph.canonical_dump()?;
        assert_eq!(
            scip_id(&dump, &local_key(PATH, "Store::open")),
            Some(OPEN_SCIP),
            "{order}: the identity depends on the order:\n{dump}"
        );
        let edges = calls_edges(graph, &project)?;
        assert_eq!(
            edges.len(),
            2,
            "{order}: the approximate pass did not re-emit its own edge: {edges:?}"
        );
        the_one_exact_edge(&edges, &project)?;
    }

    // Stronger than the two assertions above, and the point of the item: the
    // dump renders every fact the graph holds, so equality says the order left
    // nothing at all behind - not the column, not the edge, not a count.
    assert_eq!(
        approximate_first.canonical_dump()?,
        precise_first.canonical_dump()?,
        "the two write orders produced two graphs"
    );
    Ok(())
}

#[test]
fn a_different_precise_identity_replaces_the_scip_id() -> Result<(), Box<dyn Error>> {
    let project = ProjectKey::parse(CORE)?;
    let mut graph = empty()?;

    let before = ScipOccurrence::new(OPEN_SCIP, PATH, Range::new(6, 4, 6, 16)?)?;
    let after = ScipOccurrence::new(RENAMED_SCIP, PATH, Range::new(6, 4, 6, 16)?)?;
    graph.write(&tier(&project, Some(&before))?)?;
    graph.write(&tier(&project, Some(&after))?)?;

    // Preserving an identity is not refusing to change it. A precise pass that
    // names a different definition is the only way a rename reaches this row,
    // and keeping the old value would make the rename invisible.
    let dump = graph.canonical_dump()?;
    assert_eq!(
        scip_id(&dump, &local_key(PATH, "Store::open")),
        Some(RENAMED_SCIP),
        "the new precise identity was not recorded:\n{dump}"
    );
    // Two precise passes over the same site are one edge, and it is still the
    // precise one.
    let edges = calls_edges(&graph, &project)?;
    assert_eq!(
        edges.len(),
        1,
        "the precise pass duplicated its edge: {edges:?}"
    );
    the_one_exact_edge(&edges, &project)?;
    Ok(())
}

/// The test that fails when the fix is reverted.
///
/// The edge assertions above prove the post-condition, and the reviewer showed
/// they pass with `scip_id` NULL - so they cannot fail for this defect. The
/// column's real job is not confidence, it is the identity guard: `symbols_scip_id`
/// is unique because one SCIP symbol is one definition. A cleared column leaves
/// the identity unclaimed, so the next precise write of the same symbol is
/// accepted on whatever key the producer names.
#[test]
fn a_second_key_cannot_claim_a_claimed_scip_id() -> Result<(), Box<dyn Error>> {
    let project = ProjectKey::parse(CORE)?;
    let mut graph = empty()?;

    let occurrence = ScipOccurrence::new(OPEN_SCIP, PATH, Range::new(6, 4, 6, 16)?)?;
    graph.write(&tier(&project, Some(&occurrence))?)?;
    // The cheap tier re-indexes the same file and has no identity to offer.
    graph.write(&tier(&project, None)?)?;
    let before = graph.canonical_dump()?;

    // A producer that hands one SCIP symbol to a second key is buggy, and the
    // unique index is the only thing that says so. Both shapes are refused: a
    // key the graph has never seen, and a key it already holds.
    for (shape, claimed) in [
        (
            "a new key",
            one(&project, "Store::reopen", Some(&occurrence))?,
        ),
        (
            "an existing key",
            one(&project, "Store::close", Some(&occurrence))?,
        ),
    ] {
        let refused = graph.write(&claimed);
        let message = match &refused {
            Err(GraphError::Sqlite(error)) => error.to_string(),
            other => panic!("{shape} claimed a SCIP symbol that was already claimed: {other:?}"),
        };
        // Any SQLite failure is not enough: a CHECK or a foreign-key violation
        // would be a different bug. The message must name the index that is the
        // guard.
        assert!(
            message.contains("symbols.scip_id"),
            "{shape}: refused for a reason other than the identity guard: {message}"
        );
        // The refusal is atomic: a refused batch leaves no half-applied row.
        assert_eq!(
            graph.canonical_dump()?,
            before,
            "{shape}: a refused write left something behind"
        );
    }

    // And the identity is still where the precise tier put it, on the
    // definition, rather than on the row that tried to take it.
    let dump = graph.canonical_dump()?;
    assert_eq!(
        scip_id(&dump, &local_key(PATH, "Store::open")),
        Some(OPEN_SCIP),
        "the identity left the definition:\n{dump}"
    );
    assert_eq!(
        scip_id(&dump, &local_key(PATH, "Store::reopen")),
        None,
        "the refused key holds a claim:\n{dump}"
    );
    Ok(())
}

/// The decision an absent row forces, not a pin of the fix.
///
/// A precise pass writes a symbol; a later batch for the same file does not
/// carry it at all. This test cannot redden for the `COALESCE` defect - the
/// batch names only `Store::close`, so `Store::open`'s row is untouched with or
/// without the fix. It records the decision instead: an unnamed row keeps its
/// identity, because a batch that does not name a row is not evidence about it
/// in either direction. Both tiers read the same tree, so a definition the
/// precise tier has dropped while the source still holds it is a stale or
/// partial index, not a deletion. A definition that really is gone is removed by
/// `Graph::prune_file`, which takes the row and the identity with it, so an
/// upsert that keeps the column cannot leak a stale identity past a prune.
/// Clearing here would reintroduce the defect through the other door.
#[test]
fn a_batch_that_stops_naming_a_definition_keeps_its_identity() -> Result<(), Box<dyn Error>> {
    let project = ProjectKey::parse(CORE)?;
    let mut graph = empty()?;

    let occurrence = ScipOccurrence::new(OPEN_SCIP, PATH, Range::new(6, 4, 6, 16)?)?;
    graph.write(&tier(&project, Some(&occurrence))?)?;
    graph.write(&one(&project, "Store::close", None)?)?;

    let dump = graph.canonical_dump()?;
    assert_eq!(
        scip_id(&dump, &local_key(PATH, "Store::open")),
        Some(OPEN_SCIP),
        "a batch that did not name the symbol erased its identity:\n{dump}"
    );
    Ok(())
}

/// Every `calls` edge out of `Store::open`.
fn calls_edges(graph: &Graph, project: &ProjectKey) -> Result<Vec<EdgeRecord>, Box<dyn Error>> {
    let open = SymbolRef::new(project, local_key(PATH, "Store::open"))?;
    Ok(graph.references_from(&open, EdgeKind::Calls)?)
}

/// Exactly one of `edges` is `exact`, it targets `Store::close`, and it says
/// `scip`.
///
/// This is the property the column is only the mechanism for. An `exact` edge is
/// a claim the precise tier can make and no other tier can, so a graph that kept
/// the edge while losing the identity behind it would be claiming confidence it
/// has no evidence for.
fn the_one_exact_edge(edges: &[EdgeRecord], project: &ProjectKey) -> Result<(), Box<dyn Error>> {
    let close = SymbolRef::new(project, local_key(PATH, "Store::close"))?;
    let exact: Vec<&EdgeRecord> = edges
        .iter()
        .filter(|edge| edge.confidence == Confidence::Exact)
        .collect();
    assert_eq!(exact.len(), 1, "the exact edge is gone: {edges:?}");
    assert_eq!(exact[0].dst, close, "the exact edge names the wrong target");
    assert_eq!(
        exact[0].provenance,
        Provenance::Scip,
        "an exact edge that is not from the precise tier: {exact:?}"
    );
    Ok(())
}

/// The rows of one table in a canonical dump, each split into its fields.
///
/// A header is a line with neither a field separator nor a NULL marker in it;
/// every row has one, because a symbol row always has at least its project and
/// its key.
fn table<'a>(dump: &'a str, name: &str) -> Vec<Vec<&'a str>> {
    let mut rows = Vec::new();
    let mut inside = false;
    for line in dump.lines() {
        let header = !line.contains('\u{1f}') && !line.contains('\u{1d}');
        if header {
            inside = line == name;
            continue;
        }
        if inside {
            rows.push(line.split('\u{1f}').collect());
        }
    }
    rows
}

/// The `scip_id` a dump records for one symbol key, `None` when the column is
/// NULL or the row is not there.
fn scip_id<'a>(dump: &'a str, key: &str) -> Option<&'a str> {
    let rows = table(dump, "symbols");
    let row = rows.iter().find(|row| row[1] == key)?;
    Some(row[2]).filter(|value| *value != NULL)
}
