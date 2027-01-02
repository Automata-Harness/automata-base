//! The drafts write into the graph K3.2 built, and the edge rule survives the
//! trip through SQLite.
//!
//! # Why this test is here and not in `replen-graph`
//!
//! The graph's own tests prove the edge rule for the rows it is handed. This
//! test proves that the rows *this* crate hands it are the ones the rule is
//! about: definitions with byte-accurate ranges, containment edges that resolve
//! to symbols in the same batch, and no edge that claims more than the
//! approximate tier knows.

#[path = "common/fixture.rs"]
mod fixture;
#[path = "common/fixtures.rs"]
mod fixtures;
#[path = "common/tests_dir.rs"]
mod tests_dir;

use replen_base::replen_extract::{Language, extract};
use replen_base::replen_graph::{
    Confidence, EdgeKind, FileSpec, Graph, ProjectKey, ProjectSpec, Provenance, Snapshot, SymbolRef,
};

#[test]
fn a_rust_outline_writes_into_the_graph() -> Result<(), Box<dyn std::error::Error>> {
    let path = "tests/fixtures/rust/demo.rs";
    let source = fixture::fixture(path)?;
    let outline = extract(Language::Rust, path, &source)?;
    let project = ProjectKey::parse("demo")?;

    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(project.clone(), "Demo", "demo")?);
    let file = FileSpec::new(&project, path, Language::Rust.name(), "0123456789abcdef")?;
    outline.drafts(&project)?.append_to(&mut batch, &file);

    let mut graph = Graph::open_in_memory()?;
    let counts = graph.write(&batch)?;
    assert_eq!(counts.symbols, outline.symbols.len());
    assert_eq!(counts.occurrences, outline.symbols.len());
    assert!(counts.edges > 0, "the fixture produced no containment edge");

    // A container's edge points at the symbols it contains, and every edge it
    // yields is labelled approximate.
    let container = outline
        .symbols
        .iter()
        .find(|symbol| symbol.kind == replen_base::replen_graph::SymbolKind::Class)
        .ok_or_else(|| format!("{path} no longer declares a class"))?;
    let owner = SymbolRef::new(
        &project,
        replen_base::replen_graph::local_key(path, &container.qualified),
    )?;
    let edges = graph.references_from(&owner, EdgeKind::Contains)?;
    assert!(
        !edges.is_empty(),
        "`{}` contains nothing",
        container.qualified
    );
    for edge in &edges {
        assert_eq!(edge.confidence, Confidence::Heuristic);
        assert_eq!(edge.provenance, Provenance::TreeSitter);
        assert_ne!(edge.confidence, Confidence::Exact);
    }
    Ok(())
}

#[test]
fn a_production_call_draws_an_edge_without_a_test_in_the_file()
-> Result<(), Box<dyn std::error::Error>> {
    let source = "def add(a, b):\n    return a + b\n\ndef caller():\n    return add(1, 2)\n";
    let outline = extract(Language::Python, "src/util.py", source)?;
    let project = ProjectKey::parse("demo")?;
    let drafts = outline.drafts(&project)?;
    let edge = drafts
        .edges
        .iter()
        .find(|edge| edge.kind() == EdgeKind::Calls)
        .ok_or("a same-file call with no test in the file drew no edge")?;
    assert_eq!(edge.src().key(), "src/util.py#caller");
    assert_eq!(edge.dst().key(), "src/util.py#add");
    Ok(())
}

#[test]
fn every_fixture_writes_without_a_dangling_reference() -> Result<(), Box<dyn std::error::Error>> {
    for fixture in fixtures::fixtures()? {
        let outline = extract(fixture.language, &fixture.path, &fixture.source)?;
        let project = ProjectKey::parse("demo")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(project.clone(), "Demo", "demo")?);
        let file = FileSpec::new(
            &project,
            &outline.path,
            fixture.language.name(),
            "0123456789abcdef",
        )?;
        // A batch that names a symbol it does not hold is refused by the graph,
        // so this is the assertion: the containment edges resolve.
        outline.drafts(&project)?.append_to(&mut batch, &file);
        let mut graph = Graph::open_in_memory()?;
        graph.write(&batch)?;
    }
    Ok(())
}
