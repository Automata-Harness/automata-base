//! A re-index replaces the labels its projection owns, including a term the
//! vocabulary no longer holds.
//!
//! [`Snapshot::label_scope`] names the terms today's vocabulary declares, and
//! [`Snapshot::label_prefix_scope`] names the facets the projection owns. The
//! second is what removes a row whose term was retired between two passes: the
//! old name is gone from the vocabulary, so only the facet prefix can still
//! name it. [`Snapshot::label_facet_scope`] is the door a projection uses: it
//! takes the facet by name and expands it here, so a caller that owns the
//! vocabulary never spells a separator. The graph matches the prefix as a
//! literal string and never splits a label name into a facet itself.

use std::error::Error;

use replen_base::replen_graph::{
    FileSpec, Graph, LabelOrigin, LabelSpec, NodeLabelSpec, NodeRef, ProjectKey, ProjectSpec,
    Snapshot,
};

#[test]
fn a_retired_term_is_removed_by_the_facet_prefix() -> Result<(), Box<dyn Error>> {
    let mut graph = Graph::open_in_memory()?;
    let core = ProjectKey::parse("core")?;
    let file = NodeRef::File {
        project: core.clone(),
        path: String::from("src/a.rs"),
    };

    // The first pass: the vocabulary declares `language/rust`, and a human's
    // `audience/operator` sits on the same node, which the projection does not
    // own.
    let mut first = Snapshot::new();
    first.project(ProjectSpec::new(core.clone(), "Core", "core")?);
    first.file(FileSpec::new(&core, "src/a.rs", "rust", "hash-1")?);
    first.label(LabelSpec::new(
        "language/rust",
        Some(String::from("the file is Rust")),
    )?);
    first.label(LabelSpec::new(
        "audience/operator",
        Some(String::from("a person assigned it")),
    )?);
    first.label_scope(["language/rust".to_owned()]);
    first.replace_node_labels(
        file.clone(),
        vec![
            NodeLabelSpec::new(file.clone(), "language/rust", LabelOrigin::Rule),
            NodeLabelSpec::new(file.clone(), "audience/operator", LabelOrigin::Human),
        ],
    );
    graph.write(&first)?;

    // The second pass: `labels.toml` under the marker has retired `language/rust`, so the
    // vocabulary only declares `language/python` and the projection writes that.
    // The old term is absent from the exact scope by name; the facet prefix is
    // what names it.
    let mut second = Snapshot::new();
    second.file(FileSpec::new(&core, "src/a.rs", "python", "hash-2")?);
    second.label(LabelSpec::new(
        "language/python",
        Some(String::from("the file is Python")),
    )?);
    second.label_scope(["language/python".to_owned()]);
    second.label_prefix_scope(["language/".to_owned()]);
    second.replace_node_labels(
        file.clone(),
        vec![NodeLabelSpec::new(
            file,
            "language/python",
            LabelOrigin::Rule,
        )],
    );
    graph.write(&second)?;

    let rows = rows_of(&graph, "node_labels")?;
    let names = names_of(&rows, "file", "core:src/a.rs");
    assert!(
        names.iter().any(|name| name == "language/python"),
        "the new term was not written: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "language/rust"),
        "the retired term survived the re-index: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "audience/operator"),
        "the prefix removed another writer's term: {names:?}"
    );

    // The term row is the registry's, not the node's: only the attachment this
    // projection wrote was replaced, so the vocabulary keeps the word.
    let labels = rows_of(&graph, "labels")?;
    assert!(
        labels
            .iter()
            .any(|row| row.starts_with("language/rust\u{1f}")),
        "the retired term's own row was deleted: {labels:?}"
    );
    Ok(())
}

/// A fully retired facet is cleared by the facet the projection declares.
///
/// The exact scope names today's terms, so a facet whose last term was retired
/// has no name in it. `label_facet_scope` expands the facet the projection still
/// owns (`language`) to the prefix the writer matches (`language/`), and a term
/// another writer put on the node survives because its facet is not declared.
#[test]
fn a_declared_facet_clears_a_fully_retired_facet() -> Result<(), Box<dyn Error>> {
    let mut graph = Graph::open_in_memory()?;
    let core = ProjectKey::parse("core")?;
    let file = NodeRef::File {
        project: core.clone(),
        path: String::from("src/a.rs"),
    };

    // The first pass writes two projected terms and a human's `audience/`
    // term, which the projection does not own.
    let mut first = Snapshot::new();
    first.project(ProjectSpec::new(core.clone(), "Core", "core")?);
    first.file(FileSpec::new(&core, "src/a.rs", "rust", "hash-1")?);
    for name in ["language/rust", "kind/file", "audience/operator"] {
        first.label(LabelSpec::new(name, None)?);
    }
    first.replace_node_labels(
        file.clone(),
        vec![
            NodeLabelSpec::new(file.clone(), "language/rust", LabelOrigin::Rule),
            NodeLabelSpec::new(file.clone(), "kind/file", LabelOrigin::Rule),
            NodeLabelSpec::new(file.clone(), "audience/operator", LabelOrigin::Human),
        ],
    );
    graph.write(&first)?;

    // The second pass retires `language` entirely: the vocabulary declares none
    // of its terms, and the projection declares the facet. `kind/` is declared
    // with its separator, which the batch does not double.
    let mut second = Snapshot::new();
    second.label(LabelSpec::new("kind/file", None)?);
    second.label_scope(["kind/file".to_owned()]);
    second.label_facet_scope(["language".to_owned(), "kind/".to_owned()]);
    second.replace_node_labels(
        file.clone(),
        vec![NodeLabelSpec::new(file, "kind/file", LabelOrigin::Rule)],
    );
    graph.write(&second)?;

    let names = names_of(&rows_of(&graph, "node_labels")?, "file", "core:src/a.rs");
    assert!(
        !names.iter().any(|name| name == "language/rust"),
        "the retired facet survived: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "kind/file"),
        "the rewritten term is missing: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "audience/operator"),
        "the human's term was removed: {names:?}"
    );
    Ok(())
}

/// The rows of one table of the canonical dump.
fn rows_of(graph: &Graph, table: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let dump = graph.canonical_dump()?;
    let mut rows = Vec::new();
    let mut inside = false;
    for line in dump.lines() {
        if line == table {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        // A table header is a bare name and a row always carries a field
        // separator, so the first line without one ends the section.
        if !line.contains('\u{1f}') {
            inside = false;
            continue;
        }
        rows.push(line.to_owned());
    }
    Ok(rows)
}

/// The label names attached to one node, from the canonical dump.
fn names_of(rows: &[String], node_kind: &str, identity: &str) -> Vec<String> {
    rows.iter()
        .filter_map(|row| {
            let fields: Vec<&str> = row.split('\u{1f}').collect();
            (fields.len() == 4 && fields[1] == node_kind && fields[2] == identity)
                .then(|| fields[0].to_owned())
        })
        .collect()
}
