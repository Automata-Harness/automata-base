//! The scope-seeded reverse closure on a graph larger than the old page.
//!
//! The workspace page is capped at [`WORKSPACE_LIMIT`], and this fixture holds
//! more than a thousand nodes before any edge is drawn. That is the condition
//! the coordinator's bridge could not clear: the page was always cut, so every
//! pair was `unknown`. These tests pin the replacement: a scope names its seeds,
//! the closure follows the reverse edges, and the completeness fact says
//! whether the walk fit the budget.

pub mod common;

use std::error::Error;

use common::TempDir;
use replen_base::replen_graph::api::GraphQuery;
use replen_base::replen_graph::api::{
    Closure, NodeId, WORKSPACE_LIMIT, is_empty, scope_subgraph, subgraph,
};
use replen_base::replen_graph::queries;
use replen_base::replen_graph::{
    Edge, EdgeKind, EdgeSource, FileSpec, Graph, NoteLink, NoteLinkKind, NoteSpec, ProjectKey,
    ProjectSpec, Provenance, Range, Snapshot, SymbolDraft, SymbolKind, SymbolRef, local_key,
};

const FILLER: usize = 1_200;
const CALLERS: usize = 1_001;

struct Large {
    dir: TempDir,
    a: SymbolRef,
    b: SymbolRef,
    z: SymbolRef,
    route: SymbolRef,
    hot: SymbolRef,
}

fn large() -> Result<Large, Box<dyn Error>> {
    let dir = TempDir::new("graph-scope-large")?;
    let project = ProjectKey::parse("synth")?;
    let a = SymbolRef::new(&project, local_key("crates/a/src/lib.rs", "work_a"))?;
    let b = SymbolRef::new(&project, local_key("crates/b/src/lib.rs", "work_b"))?;
    let z = SymbolRef::new(&project, local_key("crates/z/src/lib.rs", "work_z"))?;
    let route = SymbolRef::new(&project, local_key("crates/core/src/registry.rs", "route"))?;
    let hot = SymbolRef::new(&project, local_key("crates/hub/src/lib.rs", "hot"))?;

    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(
        project.clone(),
        "Synthetic",
        "crates/synth",
    )?);
    for path in [
        "crates/a/src/lib.rs",
        "crates/b/src/lib.rs",
        "crates/z/src/lib.rs",
        "crates/core/src/registry.rs",
        "crates/hub/src/lib.rs",
        "crates/filler/src/lib.rs",
        "crates/callers/src/lib.rs",
    ] {
        batch.file(FileSpec::new(
            &project,
            path,
            "rust",
            format!("hash-{path}"),
        )?);
    }

    let functions = [
        ("crates/a/src/lib.rs", "work_a", &a),
        ("crates/b/src/lib.rs", "work_b", &b),
        ("crates/z/src/lib.rs", "work_z", &z),
        ("crates/core/src/registry.rs", "route", &route),
        ("crates/hub/src/lib.rs", "hot", &hot),
    ];
    for (line, (path, name, _symbol)) in functions.into_iter().enumerate() {
        batch.symbol(SymbolDraft::new(
            &project,
            local_key(path, name),
            name,
            SymbolKind::Function,
            path,
            Range::new(u32::try_from(line + 1)?, 0, u32::try_from(line + 2)?, 1)?,
        )?)?;
    }

    filler_symbols(&project, &mut batch)?;

    // One shared consumer of both small scopes.
    for target in [&a, &b] {
        batch.edge(Edge::new(
            route.clone(),
            target.clone(),
            EdgeKind::Calls,
            EdgeSource::heuristic(Provenance::TreeSitter),
        ));
    }

    caller_symbols(&project, &mut batch, &hot)?;

    // A note that documents each small scope, so the document half of the
    // reverse closure is exercised too.
    for (note, target, link) in [("notes/a.md", "work_a", &a), ("notes/b.md", "work_b", &b)] {
        batch.note(NoteSpec::new(note, note, format!("# {note}"), note)?);
        batch.note_link(NoteLink::new(
            note,
            NoteLinkKind::Symbol,
            target,
            Some((*link).clone()),
        )?);
    }

    let mut graph = Graph::open_in(dir.path())?;
    graph.write(&batch)?;
    drop(graph);
    Ok(Large {
        dir,
        a,
        b,
        z,
        route,
        hot,
    })
}

/// The filler that makes this graph larger than the workspace page.
///
/// It is otherwise unconnected: the scopes below are small on purpose.
fn filler_symbols(project: &ProjectKey, batch: &mut Snapshot) -> Result<(), Box<dyn Error>> {
    for index in 0..FILLER {
        batch.symbol(SymbolDraft::new(
            project,
            local_key("crates/filler/src/lib.rs", &format!("f{index}")),
            format!("f{index}"),
            SymbolKind::Function,
            "crates/filler/src/lib.rs",
            Range::new(u32::try_from(index + 1)?, 0, u32::try_from(index + 2)?, 1)?,
        )?)?;
    }
    Ok(())
}

/// More callers than one scope closure can hold, so the hub's closure is over
/// budget even though its file is small.
fn caller_symbols(
    project: &ProjectKey,
    batch: &mut Snapshot,
    hot: &SymbolRef,
) -> Result<(), Box<dyn Error>> {
    for index in 0..CALLERS {
        let caller = SymbolRef::new(
            project,
            local_key("crates/callers/src/lib.rs", &format!("caller{index}")),
        )?;
        batch.symbol(SymbolDraft::new(
            project,
            caller.key().to_owned(),
            format!("caller{index}"),
            SymbolKind::Function,
            "crates/callers/src/lib.rs",
            Range::new(u32::try_from(index + 1)?, 0, u32::try_from(index + 2)?, 1)?,
        )?)?;
        batch.edge(Edge::new(
            caller,
            hot.clone(),
            EdgeKind::Calls,
            EdgeSource::heuristic(Provenance::TreeSitter),
        ));
    }
    Ok(())
}

#[test]
fn the_workspace_page_is_cut_on_this_graph() -> Result<(), Box<dyn Error>> {
    // The condition this item exists for: the old query cannot hold the graph,
    // so every pair it answers is `unknown`.
    let fixture = large()?;
    let conn = queries::reader(fixture.dir.path())?;
    let page = subgraph(&conn, &GraphQuery::workspace(WORKSPACE_LIMIT))?;
    assert!(page.summary.cuts.truncated, "{:?}", page.summary);
    assert_eq!(page.nodes.len(), WORKSPACE_LIMIT);
    assert!(page.summary.matched > WORKSPACE_LIMIT);
    Ok(())
}

#[test]
fn a_small_scope_closure_is_complete_and_names_its_consumer() -> Result<(), Box<dyn Error>> {
    let fixture = large()?;
    let conn = queries::reader(fixture.dir.path())?;
    let answer = scope_subgraph(&conn, &[String::from("crates/a/**")], WORKSPACE_LIMIT)?;
    assert_eq!(answer.closure, Closure::Complete);
    assert!(
        !answer.subgraph.summary.cuts.truncated,
        "{:?}",
        answer.subgraph.summary
    );
    let ids = ids(&answer.subgraph);
    assert!(ids.contains(&NodeId::symbol(&fixture.a)));
    assert!(ids.contains(&NodeId::symbol(&fixture.route)));
    assert!(
        !ids.contains(&NodeId::symbol(&fixture.b)),
        "a disjoint scope leaked into A"
    );
    let note = NodeId::note("notes/a.md");
    assert!(
        ids.contains(&note),
        "the documenting note is not in the closure"
    );
    Ok(())
}

#[test]
fn two_small_scopes_are_complete_and_disjoint() -> Result<(), Box<dyn Error>> {
    let fixture = large()?;
    let conn = queries::reader(fixture.dir.path())?;
    let left = scope_subgraph(&conn, &[String::from("crates/a/**")], WORKSPACE_LIMIT)?;
    let right = scope_subgraph(&conn, &[String::from("crates/z/**")], WORKSPACE_LIMIT)?;
    assert_eq!(left.closure, Closure::Complete);
    assert_eq!(right.closure, Closure::Complete);
    let left_ids = ids(&left.subgraph);
    let right_ids = ids(&right.subgraph);
    let shared: Vec<&NodeId> = left_ids.intersection(&right_ids).collect();
    assert!(shared.is_empty(), "disjoint scopes met at {shared:?}");
    assert!(ids(&right.subgraph).contains(&NodeId::symbol(&fixture.z)));
    assert!(!ids(&right.subgraph).contains(&NodeId::symbol(&fixture.route)));
    Ok(())
}

#[test]
fn a_shared_consumer_reaches_both_scopes() -> Result<(), Box<dyn Error>> {
    let fixture = large()?;
    let conn = queries::reader(fixture.dir.path())?;
    let left = scope_subgraph(&conn, &[String::from("crates/a/**")], WORKSPACE_LIMIT)?;
    let right = scope_subgraph(&conn, &[String::from("crates/b/**")], WORKSPACE_LIMIT)?;
    let route = NodeId::symbol(&fixture.route);
    assert!(ids(&left.subgraph).contains(&route));
    assert!(ids(&right.subgraph).contains(&route));
    Ok(())
}

#[test]
fn a_closure_over_the_budget_is_truncated_not_empty() -> Result<(), Box<dyn Error>> {
    let fixture = large()?;
    let conn = queries::reader(fixture.dir.path())?;
    let answer = scope_subgraph(&conn, &[String::from("crates/hub/**")], WORKSPACE_LIMIT)?;
    assert_eq!(answer.closure, Closure::Truncated);
    assert!(answer.subgraph.summary.cuts.truncated);
    assert!(answer.closure.is_truncated());
    assert!(!answer.closure.is_complete());
    assert_eq!(answer.subgraph.nodes.len(), WORKSPACE_LIMIT);
    assert!(ids(&answer.subgraph).contains(&NodeId::symbol(&fixture.hot)));
    assert!(
        answer
            .subgraph
            .nodes
            .iter()
            .any(|node| node.label.starts_with("caller")),
        "the walk did not reach a caller before the cut"
    );
    Ok(())
}

#[test]
fn a_scope_that_names_nothing_is_complete_and_empty() -> Result<(), Box<dyn Error>> {
    let fixture = large()?;
    let conn = queries::reader(fixture.dir.path())?;
    assert!(!is_empty(&conn)?, "the fixture graph is not empty");
    let answer = scope_subgraph(&conn, &[String::from("crates/none/**")], WORKSPACE_LIMIT)?;
    assert_eq!(answer.closure, Closure::Complete);
    assert_eq!(answer.subgraph.nodes, Vec::new());
    assert_eq!(answer.subgraph.edges, Vec::new());
    Ok(())
}

fn ids(answer: &replen_base::replen_graph::Subgraph) -> std::collections::BTreeSet<NodeId> {
    answer.nodes.iter().map(|node| node.id.clone()).collect()
}
