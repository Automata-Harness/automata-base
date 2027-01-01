//! `used_at` comes from the code graph, keyed by package and version.

mod support;

use std::error::Error;

use replen_base::replen_docs::{GraphUsage, UsageLookup};
use replen_base::replen_graph::{
    FileSpec, Graph, OccurrenceDraft, OccurrenceRole, ProjectKey, ProjectSpec, Provenance, Range,
    ScipOccurrence, Snapshot, SymbolDraft, SymbolKind, queries,
};
use replen_base::replen_testkit::TempDir;
use rusqlite::Connection;

/// The plan SQLite gives a statement, one row per step, flattened.
fn plan(connection: &Connection, sql: &str, pattern: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let mut statement = connection.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let mut rows = statement.query([pattern])?;
    let mut steps = Vec::new();
    while let Some(row) = rows.next()? {
        steps.push(row.get::<_, String>(3)?);
    }
    Ok(steps)
}

/// Build a graph holding one precise reference to an external symbol.
fn graph_with(symbol_id: &str, path: &str, line: u32) -> Result<TempDir, Box<dyn Error>> {
    let dir = TempDir::new("docs-usage")?;
    let project = ProjectKey::parse("core")?;
    let file = "crates/consumer/src/process.rs";
    let occurrence = ScipOccurrence::new(symbol_id, file, Range::point(line, 4))?;

    let mut snapshot = Snapshot::new();
    snapshot.project(ProjectSpec::new(
        project.clone(),
        "Core",
        "crates/consumer",
    )?);
    snapshot.file(FileSpec::new(&project, file, "rust", "fixture-hash")?);
    let definition = SymbolDraft::new(
        &project,
        path,
        path,
        SymbolKind::Function,
        file,
        Range::point(line, 4),
    )?
    .precise(&occurrence);
    let identity = snapshot.symbol(definition)?;
    snapshot.occurrence(OccurrenceDraft::new(
        &project,
        file,
        identity,
        OccurrenceRole::Reference,
        Range::point(line, 4),
        Provenance::Scip,
    )?);

    {
        let mut graph = Graph::open_in(dir.path())?;
        graph.write(&snapshot)?;
    }
    Ok(dir)
}

#[test]
fn used_at_comes_from_the_code_graph() -> Result<(), Box<dyn Error>> {
    let dir = graph_with(
        "rust-analyzer cargo nix 0.31.4 sys/signal/kill().",
        "nix::sys::signal::kill",
        271,
    )?;
    let usage = GraphUsage::from_connection(queries::reader(dir.path())?);
    let found = usage.used(&support::id("nix", "0.31.4")?)?;

    assert_eq!(found.len(), 1, "the graph's precise row was not read");
    assert_eq!(found[0].path, "nix::sys::signal::kill");
    assert_eq!(found[0].site.file, "crates/consumer/src/process.rs");
    assert_eq!(
        found[0].site.label(),
        "crates/consumer/src/process.rs:272",
        "a zero-based graph line must print as a one-based site"
    );
    Ok(())
}

#[test]
fn a_different_pinned_version_is_not_a_use() -> Result<(), Box<dyn Error>> {
    let dir = graph_with(
        "rust-analyzer cargo nix 0.31.4 sys/signal/kill().",
        "nix::sys::signal::kill",
        271,
    )?;
    let usage = GraphUsage::from_connection(queries::reader(dir.path())?);
    let found = usage.used(&support::id("nix", "0.32.0")?)?;
    assert!(
        found.is_empty(),
        "a use at another version was attributed to the pin: {found:?}"
    );
    Ok(())
}

#[test]
fn a_package_name_underscore_is_not_a_wildcard() -> Result<(), Box<dyn Error>> {
    let dir = graph_with(
        "rust-analyzer cargo foo_bar 1.0.0 thing().",
        "foo_bar::thing",
        7,
    )?;
    let usage = GraphUsage::from_connection(queries::reader(dir.path())?);
    assert_eq!(usage.used(&support::id("foo_bar", "1.0.0")?)?.len(), 1);
    assert!(
        usage.used(&support::id("fooxbar", "1.0.0")?)?.is_empty(),
        "`_` in a package name matched any character"
    );
    Ok(())
}

#[test]
fn the_use_lookup_uses_the_scip_index() -> Result<(), Box<dyn Error>> {
    let dir = graph_with(
        "rust-analyzer cargo nix 0.31.4 sys/signal/kill().",
        "nix::sys::signal::kill",
        271,
    )?;
    let connection = queries::reader(dir.path())?;
    let pattern = "rust-analyzer cargo nix 0.31.4 %";

    let steps = plan(&connection, replen_base::replen_docs::usage::USES, pattern)?;
    let rendered = steps.join(" | ");
    assert!(
        steps.iter().any(|step| step.contains("symbols_scip_id")),
        "the use lookup does not search symbols_scip_id: {rendered}"
    );

    // The statement without the hint, to show the hint is load-bearing rather
    // than a word in a comment: the planner starts from `occurrences`.
    let unforced = replen_base::replen_docs::usage::USES.replace(" INDEXED BY symbols_scip_id", "");
    let planned = plan(&connection, &unforced, pattern)?;
    assert!(
        !planned.iter().any(|step| step.contains("symbols_scip_id")),
        "the planner chose the index by itself, so the hint proves nothing: {}",
        planned.join(" | ")
    );

    // The control: the forced statement cannot even be prepared without the
    // index, so the search above is the index and not an accident of the
    // fixture's size.
    connection.execute("DROP INDEX symbols_scip_id", [])?;
    assert!(
        plan(&connection, replen_base::replen_docs::usage::USES, pattern).is_err(),
        "a statement that names symbols_scip_id prepared after it was dropped"
    );
    Ok(())
}
