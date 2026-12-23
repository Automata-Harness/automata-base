//! The document graph answers related, subject and coverage (X7.9d).
//!
//! Every test is named `absorb_graph_*` so the item's evidence command -
//! `cargo test -p automata-knowledge --locked -- absorb_graph` - selects exactly this
//! suite.
//!
//! The suite makes one claim per relation - each answers its question - and four
//! about the discipline the item requires:
//!
//! - a citation's line is the citing section's, read from the corpus the question
//!   names, so a heading that moves moves its citation without a rebuild and a
//!   `path:line` reference stores no line at all;
//! - an edge computed against a document whose hash changed is reported stale, a
//!   document that disappeared is stale rather than fresh, and a path the corpus
//!   does not hold is unknown rather than fresh;
//! - a record id that names no record is a broken link, not an edge;
//! - two builds of one corpus are the same edges.

use std::error::Error;
use std::path::Path;

use automata_knowledge::absorb_corpus::{Corpus, CorpusDeclaration};
use automata_knowledge::absorb_graph::{
    CRATE_PREFIX, DocumentGraph, Freshness, Governing, MAX_NEIGHBOURS, Neighbour, Relation,
    SYMBOL_PREFIX,
};
use automata_testkit::TempDir;

type Fallible<T> = Result<T, Box<dyn Error>>;

/// A declaration shaped like `corpus.json` under the marker: a record root, a docs root that
/// excludes the matrix, and the matrix as its own file root.
const DECLARATION: &str = r#"{
  "version": 1,
  "derived_index": "index",
  "roots": [
    {"id": "records", "path": "records", "kind": "adr",
     "include": ["**/*.md"], "exclude": []},
    {"id": "docs", "path": "docs", "kind": "wiki",
     "include": ["**/*.md"], "exclude": ["coverage.md"]},
    {"id": "coverage", "path": "docs/coverage.md", "kind": "coverage",
     "include": [], "exclude": []}
  ]
}"#;

/// A record: frontmatter relations both ways, a symbol claim, a crate, a
/// `path:line` reference and a path the corpus does not hold.
const RECORD_A: &str = "\
---
id: ADR-0001
title: A decision
status: accepted
supersedes: [ADR-0002]
superseded_by: [ADR-0003]
---

# ADR-0001: A decision

## Context

The context mentions `CorpusIndex::load` and `automata-graph`, and `ADR-0002` again.

## Decision

See `docs/errors.md:42` for the codes, and `docs/planned.md` for the rest.
";

/// A record the first one supersedes.
const RECORD_B: &str = "\
---
id: ADR-0002
title: Another decision
status: accepted
---

# ADR-0002: Another decision

## Context

Another context.
";

/// A record that supersedes the first one.
const RECORD_C: &str = "\
---
id: ADR-0003
title: A third decision
status: accepted
---

# ADR-0003: A third decision

## Context

A third context.
";

/// A page that names the crate the matrix governs.
const PAGE: &str = "\
# A page

## About

The `automata-graph` crate is described here.
";

/// A page another document links to, and which links to nothing.
const ERRORS: &str = "\
# The error codes

A table of codes.
";

/// The matrix: a status-vocabulary table the row reader must skip, one row with
/// a decision and one without, and one row whose subject is a path - this tree's
/// own `scripts/coord/dispatch.py` row, in miniature.
const MATRIX: &str = "\
# Coverage matrix

## Status vocabulary

| Status | Meaning |
|---|---|
| `unverified` | nobody read it |

## Matrix

| Area | Crates | Governing decision | Status |
|---|---|---|---|
| The graph | `automata-graph` | ADR-0001 | `unverified` - nobody read it |
| The vault | `automata-vault` | unrecorded | `partial` - half of it |
| The board | `scripts/coord/dispatch.py` | ADR-0001 | `partial` - half of it |
";

/// Writes one fixture file, creating the directories it needs.
fn write(root: &Path, relative: &str, text: &str) -> Fallible<()> {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// The fixture every test starts from.
fn fixture(label: &str) -> Fallible<TempDir> {
    let fixture = TempDir::new(label)?;
    write(fixture.path(), "records/0001-a-decision.md", RECORD_A)?;
    write(fixture.path(), "records/0002-another.md", RECORD_B)?;
    write(fixture.path(), "records/0003-a-third.md", RECORD_C)?;
    write(fixture.path(), "docs/page.md", PAGE)?;
    write(fixture.path(), "docs/errors.md", ERRORS)?;
    write(fixture.path(), "docs/coverage.md", MATRIX)?;
    Ok(fixture)
}

/// Reads the corpus the declaration names.
fn corpus(root: &Path) -> Fallible<Corpus> {
    let declaration = CorpusDeclaration::parse(DECLARATION)?;
    Ok(Corpus::read(root, &declaration)?)
}

/// Reads the corpus and builds the graph from it.
fn built(root: &Path) -> Fallible<(Corpus, DocumentGraph)> {
    let read = corpus(root)?;
    let graph = DocumentGraph::build(&read)?;
    Ok((read, graph))
}

/// The neighbour `node`, as a `Result` so a missing one names what it looked for.
fn find<'a>(neighbours: &'a [Neighbour], node: &str) -> Fallible<&'a Neighbour> {
    neighbours
        .iter()
        .find(|neighbour| neighbour.node == node)
        .ok_or_else(|| format!("no neighbour `{node}` in {neighbours:?}").into())
}

/// A neighbour's reaches, as the strings a reader sees.
fn reaches(neighbour: &Neighbour) -> Vec<String> {
    neighbour.reaches.iter().map(ToString::to_string).collect()
}

#[test]
fn absorb_graph_a_record_supersedes_and_is_superseded_by() -> Fallible<()> {
    let fixture = fixture("absorb-graph-supersedes")?;
    let (_read, graph) = built(fixture.path())?;
    let related = graph.related(&corpus(fixture.path())?, "ADR-0001", 1);

    // The alias resolved to the document that declares the id.
    assert_eq!(related.node, "records/0001-a-decision.md");

    // `supersedes: [ADR-0002]`, and the body names the same record, so one
    // neighbour carries both relations, strongest first.
    let superseded = find(&related.neighbours, "records/0002-another.md")?;
    assert_eq!(
        reaches(superseded),
        vec!["supersedes (out)", "links (out)"],
        "{superseded:?}"
    );

    // The frontmatter is the preamble, whose anchor is `""` and whose line is 1.
    let cited = superseded.cited.as_ref().ok_or("the supersedes citation")?;
    assert_eq!(cited.document, "records/0001-a-decision.md");
    assert_eq!(cited.anchor, "");
    assert_eq!(cited.line, 1);

    // `superseded_by: [ADR-0003]` is the other direction, and it is an edge the
    // first record asserts, not one it receives.
    let superseding = find(&related.neighbours, "records/0003-a-third.md")?;
    assert_eq!(reaches(superseding), vec!["superseded-by (out)"]);

    // Both ends are corpus documents, so both were hashed.
    assert_eq!(superseded.freshness, Freshness::Fresh);
    Ok(())
}

#[test]
fn absorb_graph_a_body_link_names_the_document_and_never_the_line() -> Fallible<()> {
    let fixture = fixture("absorb-graph-link")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // `docs/errors.md:42` is a link to the document. The `42` is where the author
    // looked in a document this graph did not write, so it is stored nowhere.
    let from_errors = graph.related(&read, "docs/errors.md", 1);
    let citing = find(&from_errors.neighbours, "records/0001-a-decision.md")?;
    assert_eq!(reaches(citing), vec!["links (in)"]);

    let cited = citing.cited.as_ref().ok_or("the link citation")?;
    assert_eq!(cited.anchor, "decision");
    let section = read
        .document("records/0001-a-decision.md")
        .and_then(|document| document.section("decision"))
        .ok_or("the citing section")?;
    assert_eq!(cited.line, section.line);
    assert_ne!(cited.line, 42, "the reference's line must not be stored");

    // The link names the document, so the edge's target is the corpus document
    // and its bytes were hashed.
    let edge = graph
        .edges()
        .iter()
        .find(|edge| edge.to == "docs/errors.md")
        .ok_or("the link edge")?;
    assert_eq!(edge.relation, Relation::Links);
    assert_eq!(edge.section, "decision");
    assert!(edge.target_hash.is_some(), "the target is a document");
    Ok(())
}

#[test]
fn absorb_graph_a_citation_line_follows_the_document_that_wrote_it() -> Fallible<()> {
    let fixture = fixture("absorb-graph-line-moves")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;
    let before_related = graph.related(&read, "docs/errors.md", 1);
    let before = find(&before_related.neighbours, "records/0001-a-decision.md")?
        .cited
        .clone()
        .ok_or("the citation before the move")?;
    assert_eq!(before.line, 15);

    // Three blank lines before `## Decision` move the heading, and nothing else.
    // The graph is **not** rebuilt: the answer is the old edges read against the
    // new bytes, which is what a query is.
    write(
        fixture.path(),
        "records/0001-a-decision.md",
        &RECORD_A.replace("\n## Decision\n", "\n\n\n\n## Decision\n"),
    )?;
    let moved = corpus(fixture.path())?;
    let moved_related = graph.related(&moved, "docs/errors.md", 1);
    let after = find(&moved_related.neighbours, "records/0001-a-decision.md")?;
    let citation = after.cited.as_ref().ok_or("the citation after the move")?;
    assert_eq!(
        citation.line,
        before.line + 3,
        "the line belongs to the section, not to the edge"
    );
    assert_eq!(citation.anchor, "decision");

    // And the edge that was computed against the old bytes says so.
    assert!(
        after.freshness.is_stale(),
        "a moved document makes its edge stale: {:?}",
        after.freshness
    );
    Ok(())
}

#[test]
fn absorb_graph_a_shared_crate_is_one_node_every_document_links_to() -> Fallible<()> {
    let fixture = fixture("absorb-graph-subject")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // The record and the page both name `automata-graph`, and both link to the node.
    // The record carries the matrix's claim as well, which outranks the subject.
    let subject = graph.related(&read, &format!("{CRATE_PREFIX}automata-graph"), 1);
    let page = find(&subject.neighbours, "docs/page.md")?;
    assert_eq!(reaches(page), vec!["shares-subject (in)"]);
    assert_eq!(page.freshness, Freshness::Fresh);
    let record = find(&subject.neighbours, "records/0001-a-decision.md")?;
    assert_eq!(
        reaches(record),
        vec!["governed-by (out)", "shares-subject (in)"]
    );

    // The claim the graph makes is the one the prose made: which document is
    // about this crate.
    let edge = graph
        .edges()
        .iter()
        .find(|edge| {
            edge.to == format!("{CRATE_PREFIX}automata-graph") && edge.from == "docs/page.md"
        })
        .ok_or("the page's subject edge")?;
    assert_eq!(edge.relation, Relation::SharesSubject);
    assert_eq!(edge.section, "about");
    assert!(edge.target_hash.is_none(), "a crate is not a document");
    Ok(())
}

#[test]
fn absorb_graph_a_section_claims_something_about_a_symbol() -> Fallible<()> {
    let fixture = fixture("absorb-graph-symbol")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    let symbol = format!("{SYMBOL_PREFIX}CorpusIndex::load");
    let claims = graph.related(&read, &symbol, 1);
    let claiming = find(&claims.neighbours, "records/0001-a-decision.md")?;
    assert_eq!(reaches(claiming), vec!["claims-about (in)"]);
    assert_eq!(
        claiming.cited.as_ref().map(|cited| cited.anchor.as_str()),
        Some("context")
    );

    // The subject answer is the same question anchored on the symbol, and a
    // symbol is governed by no matrix row.
    let subject = graph.subject(&read, "CorpusIndex::load");
    assert_eq!(subject.node.as_deref(), Some(symbol.as_str()));
    assert_eq!(subject.governing, Governing::None);
    assert_eq!(subject.hits.len(), claims.neighbours.len());

    // A bare lowercase word is not a symbol: the shape rule's documented cost.
    assert_eq!(graph.subject(&read, "described").node, None);
    Ok(())
}

#[test]
fn absorb_graph_the_matrix_says_which_decision_governs_an_area() -> Fallible<()> {
    let fixture = fixture("absorb-graph-governed")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // A row that names a decision: the record is one hop from the subject, and
    // the claim is the matrix's.
    let governed = graph.subject(&read, "automata-graph");
    assert_eq!(governed.node.as_deref(), Some("crate:automata-graph"));
    assert_eq!(governed.governing, Governing::Recorded);
    let decision = find(&governed.hits, "records/0001-a-decision.md")?;
    assert_eq!(
        reaches(decision),
        vec!["governed-by (out)", "shares-subject (in)"]
    );
    let cited = decision.cited.as_ref().ok_or("the matrix citation")?;
    assert_eq!(cited.document, "docs/coverage.md");
    assert_eq!(cited.anchor, "matrix");

    // A row that names no decision is `unrecorded`, which is not the same answer
    // as "no row names the subject".
    let unrecorded = graph.subject(&read, "automata-vault");
    assert_eq!(unrecorded.node.as_deref(), Some("crate:automata-vault"));
    assert_eq!(unrecorded.governing, Governing::Unrecorded);

    let unknown = graph.subject(&read, "automata-nowhere");
    assert_eq!(unknown.node, None);
    assert_eq!(unknown.governing, Governing::None);
    assert!(unknown.hits.is_empty(), "{unknown:?}");
    Ok(())
}

#[test]
fn absorb_graph_coverage_answers_the_rows_it_read() -> Fallible<()> {
    let fixture = fixture("absorb-graph-coverage")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;
    let coverage = graph.coverage(&read);

    // The status-vocabulary table names no `Crates` column and is not a row.
    assert_eq!(coverage.rows.len(), 3, "{coverage:?}");

    let first = &coverage.rows[0];
    assert_eq!(first.area, "The graph");
    assert_eq!(first.crates, vec![String::from("crate:automata-graph")]);
    assert_eq!(first.decisions, vec![String::from("ADR-0001")]);
    assert_eq!(first.status, "unverified");
    assert!(first.governed());
    let cited = first.cited.as_ref().ok_or("the row's citation")?;
    assert_eq!(cited.document, "docs/coverage.md");
    assert_eq!(cited.anchor, "matrix");
    assert_eq!(first.freshness, Freshness::Fresh);

    // The second row names no decision, and the answer says so rather than
    // leaving the column out.
    let second = &coverage.rows[1];
    assert_eq!(second.area, "The vault");
    assert_eq!(second.decisions, Vec::<String>::new());
    assert_eq!(second.status, "partial");
    assert!(!second.governed());
    assert_eq!(coverage.unrecorded().len(), 1);

    // The third row's subject is a path, and a path cell is its own node: no
    // crate prefix is invented for it.
    let third = &coverage.rows[2];
    assert_eq!(third.area, "The board");
    assert_eq!(
        third.crates,
        vec![String::from("scripts/coord/dispatch.py")]
    );
    Ok(())
}

#[test]
fn absorb_graph_a_path_subject_is_the_node_the_matrix_names() -> Fallible<()> {
    let fixture = fixture("absorb-graph-path-subject")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // This tree's own matrix has one row whose subject is a path
    // (`scripts/coord/dispatch.py`, governed by ADR-0005), and the cell names it
    // as a path. A document's node id is its path, so the subject resolves to
    // itself - not to a `crate:` node and not to nothing - and the decision the
    // row names is one hop away.
    let subject = graph.subject(&read, "scripts/coord/dispatch.py");
    assert_eq!(
        subject.node.as_deref(),
        Some("scripts/coord/dispatch.py"),
        "{subject:?}"
    );
    assert_eq!(
        subject.governing,
        Governing::Recorded,
        "a row does name this subject, and names ADR-0001 for it: {subject:?}"
    );
    let decision = find(&subject.hits, "records/0001-a-decision.md")?;
    assert_eq!(reaches(decision), vec!["governed-by (out)"]);
    assert_eq!(
        decision.cited.as_ref().map(|cited| cited.anchor.as_str()),
        Some("matrix")
    );
    Ok(())
}

#[test]
fn absorb_graph_a_record_alias_subject_is_the_document_it_names() -> Fallible<()> {
    let fixture = fixture("absorb-graph-alias-subject")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // `related` resolves a record id through the document that declares it, and
    // `subject` must resolve it the same way: one record is one node, so the
    // alias and the path answer about the same node rather than the alias
    // answering `None` while the path answers its neighbours.
    let alias = graph.subject(&read, "ADR-0001");
    let path = graph.subject(&read, "records/0001-a-decision.md");
    let related = graph.related(&read, "ADR-0001", 1);
    assert_eq!(
        alias.node.as_deref(),
        Some("records/0001-a-decision.md"),
        "{alias:?}"
    );
    assert_eq!(alias.node, path.node, "{alias:?} {path:?}");
    assert_eq!(alias.node.as_deref(), Some(related.node.as_str()));
    assert_eq!(alias.hits.len(), related.neighbours.len(), "{alias:?}");
    assert_eq!(alias.truncation, related.truncation);
    assert!(
        !alias.hits.is_empty(),
        "a record that supersedes two others and names a document has neighbours: {alias:?}"
    );
    Ok(())
}

#[test]
fn absorb_graph_a_document_the_corpus_holds_is_a_subject() -> Fallible<()> {
    let fixture = fixture("absorb-graph-document-subject")?;
    // A document no relation touches: nothing links to it, it names no crate and
    // no symbol, and no matrix row names it. It is a node all the same, because
    // its path is its id.
    write(
        fixture.path(),
        "docs/lonely.md",
        "# Lonely\n\nNothing here links to it.\n",
    )?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    let subject = graph.subject(&read, "docs/lonely.md");
    let related = graph.related(&read, "docs/lonely.md", 1);
    assert_eq!(
        subject.node.as_deref(),
        Some("docs/lonely.md"),
        "{subject:?}"
    );
    assert_eq!(subject.node.as_deref(), Some(related.node.as_str()));
    assert_eq!(subject.governing, Governing::None, "{subject:?}");
    assert!(
        subject.hits.is_empty(),
        "an untouched document has no neighbours: {subject:?}"
    );
    Ok(())
}

#[test]
fn absorb_graph_a_changed_document_makes_its_own_edges_stale() -> Fallible<()> {
    let fixture = fixture("absorb-graph-stale")?;
    let (first, graph) = built(fixture.path())?;
    let recorded = first
        .document("docs/page.md")
        .ok_or("the page")?
        .content_hash
        .clone();

    write(
        fixture.path(),
        "docs/page.md",
        "# A page\n\n## About\n\nThe `automata-graph` crate is described here, twice.\n",
    )?;
    let second = corpus(fixture.path())?;
    let subject = graph.related(&second, &format!("{CRATE_PREFIX}automata-graph"), 1);

    // The edge the page asserted is stale, and it names both hashes.
    let page = find(&subject.neighbours, "docs/page.md")?;
    match &page.freshness {
        Freshness::Stale {
            recorded: was,
            current,
        } => {
            assert_eq!(*was, recorded);
            assert_ne!(current.as_deref(), Some(recorded.as_str()));
        }
        other => return Err(format!("the page's edge must be stale: {other}").into()),
    }

    // A document nobody touched is still fresh: staleness is per edge, not per
    // graph.
    let record = find(&subject.neighbours, "records/0001-a-decision.md")?;
    assert_eq!(record.freshness, Freshness::Fresh);
    Ok(())
}

#[test]
fn absorb_graph_a_deleted_document_is_stale_rather_than_fresh() -> Fallible<()> {
    let fixture = fixture("absorb-graph-deleted")?;
    let (_first, graph) = built(fixture.path())?;
    std::fs::remove_file(fixture.path().join("docs/errors.md"))?;
    let second = corpus(fixture.path())?;

    let related = graph.related(&second, "records/0001-a-decision.md", 1);
    let gone = find(&related.neighbours, "docs/errors.md")?;
    match &gone.freshness {
        Freshness::Stale { current: None, .. } => {}
        other => return Err(format!("a deleted target must be stale: {other}").into()),
    }

    // The citation is still the citing side's, because that document is there.
    assert!(gone.cited.is_some(), "{gone:?}");
    Ok(())
}

#[test]
fn absorb_graph_a_path_the_corpus_does_not_hold_is_unknown_not_fresh() -> Fallible<()> {
    let fixture = fixture("absorb-graph-unknown")?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // `docs/planned.md` is a path, not a document: the corpus's declaration
    // decides what it indexes, so the edge is neither fresh nor stale.
    let related = graph.related(&read, "records/0001-a-decision.md", 1);
    let planned = find(&related.neighbours, "docs/planned.md")?;
    assert_eq!(planned.freshness, Freshness::Unknown);
    assert_eq!(reaches(planned), vec!["links (out)"]);
    Ok(())
}

#[test]
fn absorb_graph_a_record_id_that_names_no_record_is_a_broken_link() -> Fallible<()> {
    let fixture = fixture("absorb-graph-broken")?;
    write(
        fixture.path(),
        "docs/page.md",
        "# A page\n\n## About\n\nSee `ADR-0099`, which is no record.\n",
    )?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    assert_eq!(graph.broken().len(), 1, "{:?}", graph.broken());
    let broken = &graph.broken()[0];
    assert_eq!(broken.document, "docs/page.md");
    assert_eq!(broken.section, "about");
    assert_eq!(broken.target, "ADR-0099");
    assert!(
        graph.edges().iter().all(|edge| edge.to != "ADR-0099"),
        "an id that names no record is not a node"
    );

    // A path the corpus does not hold is not broken: it is a path.
    assert_eq!(graph.broken().len(), 1);
    Ok(())
}

#[test]
fn absorb_graph_a_document_that_names_itself_has_no_edge() -> Fallible<()> {
    let fixture = fixture("absorb-graph-self")?;
    write(
        fixture.path(),
        "docs/page.md",
        "# A page\n\n## About\n\nSee `docs/page.md` and `ADR-0001`'s title is elsewhere.\n",
    )?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // No edge is a self-edge. A document that names itself is not a relation, and
    // a coverage row's subject and its decision are never one node: the subject is
    // a crate or a path and the target is the record the row names. The record's
    // own title names it, and that is not an edge either.
    assert!(
        graph.edges().iter().all(|edge| edge.from != edge.to),
        "{:?}",
        graph.edges()
    );
    Ok(())
}

#[test]
fn absorb_graph_an_answer_wider_than_the_cap_is_reported_as_cut() -> Fallible<()> {
    let fixture = fixture("absorb-graph-cap")?;
    let wide = MAX_NEIGHBOURS + 5;
    for index in 0..wide {
        write(
            fixture.path(),
            &format!("docs/wide-{index:02}.md"),
            &format!("# Wide {index}\n\nThe `automata-wide` crate is named here.\n"),
        )?;
    }
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;
    let node = format!("{CRATE_PREFIX}automata-wide");

    // One hop reaches more documents than an answer carries, and the answer says
    // how many it hid rather than presenting the cut list as the whole walk.
    let related = graph.related(&read, &node, 1);
    assert_eq!(related.truncation.cap, MAX_NEIGHBOURS);
    assert_eq!(related.truncation.found, wide);
    assert_eq!(related.neighbours.len(), MAX_NEIGHBOURS);
    assert!(related.truncation.truncated(), "{:?}", related.truncation);
    assert_eq!(related.truncation.hidden(), 5);
    assert!(
        related.truncation.to_string().contains("5 hidden"),
        "the report names what it hid: {}",
        related.truncation
    );

    // The cap keeps the head of the order the whole answer would have had: every
    // neighbour here is one hop of one relation, so that order is the node id.
    let mut expected: Vec<String> = (0..wide)
        .map(|index| format!("docs/wide-{index:02}.md"))
        .collect();
    expected.sort();
    expected.truncate(MAX_NEIGHBOURS);
    assert_eq!(
        related
            .neighbours
            .iter()
            .map(|neighbour| neighbour.node.clone())
            .collect::<Vec<String>>(),
        expected
    );

    // `subject` answers through the same fold, so it reports the same cut.
    let subject = graph.subject(&read, "automata-wide");
    assert_eq!(subject.hits.len(), MAX_NEIGHBOURS);
    assert_eq!(subject.truncation, related.truncation);

    // An answer the cap does not cut says so, and says the walk was whole.
    let narrow = graph.related(&read, &format!("{CRATE_PREFIX}automata-graph"), 1);
    assert!(!narrow.truncation.truncated());
    assert_eq!(narrow.truncation.found, narrow.neighbours.len());
    assert_eq!(narrow.truncation.hidden(), 0);
    Ok(())
}

#[test]
fn absorb_graph_a_named_decision_that_names_no_record_is_broken_not_unrecorded() -> Fallible<()> {
    let fixture = fixture("absorb-graph-broken-decision")?;
    write(
        fixture.path(),
        "docs/coverage.md",
        &MATRIX.replace(
            "| The vault | `automata-vault` | unrecorded | `partial` - half of it |",
            "| The vault | `automata-vault` | unrecorded | `partial` - half of it |\n\
             | The gap | `automata-gap` | ADR-0099 | `unverified` - nobody read it |",
        ),
    )?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // The row named a decision and the decision resolves to no record, so the row
    // asserts no edge. "A decision was named and is broken" is not "no decision is
    // recorded": the answer says which, and the broken link is the matrix's.
    let subject = graph.subject(&read, "automata-gap");
    assert_eq!(subject.node.as_deref(), Some("crate:automata-gap"));
    assert_eq!(subject.governing, Governing::Broken, "{subject:?}");
    assert!(
        subject.hits.iter().all(|neighbour| neighbour
            .reaches
            .iter()
            .all(|reach| reach.relation != Relation::GovernedBy)),
        "a broken decision asserts no edge: {subject:?}"
    );
    assert!(
        graph
            .broken()
            .iter()
            .any(|link| link.target == "ADR-0099" && link.section == "matrix"),
        "{:?}",
        graph.broken()
    );

    // A row that names no decision at all is still `Unrecorded`, and a subject no
    // row names is still `None`.
    assert_eq!(
        graph.subject(&read, "automata-vault").governing,
        Governing::Unrecorded
    );
    assert_eq!(
        graph.subject(&read, "automata-nowhere").governing,
        Governing::None
    );
    Ok(())
}

#[test]
fn absorb_graph_a_broken_decision_is_reported_once_per_reference() -> Fallible<()> {
    let fixture = fixture("absorb-graph-broken-once")?;
    write(
        fixture.path(),
        "docs/coverage.md",
        &MATRIX.replace(
            "| The vault | `automata-vault` | unrecorded | `partial` - half of it |",
            "| The vault | `automata-vault` | unrecorded | `partial` - half of it |\n\
             | Three crates | `automata-one`, `automata-two`, `automata-three` | ADR-0099 | `unverified` - nobody read it |",
        ),
    )?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    // One row, one missing record, one sentence. The row's decision cell and the
    // section's prose both name `ADR-0099`, and the row names three crates: the
    // report says the corpus has one broken reference, not four.
    assert_eq!(graph.broken().len(), 1, "{:?}", graph.broken());
    let broken = &graph.broken()[0];
    assert_eq!(broken.document, "docs/coverage.md");
    assert_eq!(broken.section, "matrix");
    assert_eq!(broken.target, "ADR-0099");

    // The row still governs its three crates by nothing: no edge was invented for
    // the decision that failed.
    assert!(
        graph
            .edges()
            .iter()
            .all(|edge| edge.relation != Relation::GovernedBy || edge.to != "ADR-0099"),
        "{:?}",
        graph.edges()
    );
    Ok(())
}

#[test]
fn absorb_graph_a_broken_link_is_one_document_section_and_target() -> Fallible<()> {
    let fixture = fixture("absorb-graph-broken-unit")?;
    // The same missing record named twice in one row and once more in a second
    // section of the matrix: the unit is the document, the section and the target,
    // so the first section reports one link however many times it says the id, and
    // the second section reports its own.
    write(
        fixture.path(),
        "docs/coverage.md",
        &MATRIX
            .replace(
                "| The vault | `automata-vault` | unrecorded | `partial` - half of it |",
                "| The vault | `automata-vault` | unrecorded | `partial` - half of it |\n\
                 | The gap | `automata-gap`, `automata-gap-two` | ADR-0099, ADR-0099 | `unverified` - nobody read it |",
            )
            .replace(
                "| The board | `scripts/coord/dispatch.py` | ADR-0001 | `partial` - half of it |",
                "| The board | `scripts/coord/dispatch.py` | ADR-0001 | `partial` - half of it |\n\
                 \n\
                 ## Matrix again\n\
                 \n\
                 | Area | Crates | Governing decision | Status |\n\
                 |---|---|---|---|\n\
                 | The other gap | `automata-gap` | ADR-0099 | `unverified` - nobody read it |",
            ),
    )?;
    let read = corpus(fixture.path())?;
    let graph = DocumentGraph::build(&read)?;

    let broken = graph.broken();
    let said: Vec<(&str, &str, &str)> = broken
        .iter()
        .map(|link| {
            (
                link.document.as_str(),
                link.section.as_str(),
                link.target.as_str(),
            )
        })
        .collect();
    assert_eq!(
        said,
        vec![
            ("docs/coverage.md", "matrix", "ADR-0099"),
            ("docs/coverage.md", "matrix-again", "ADR-0099"),
        ],
        "{broken:?}"
    );
    Ok(())
}

#[test]
fn absorb_graph_two_builds_of_one_corpus_are_the_same_edges() -> Fallible<()> {
    let fixture = fixture("absorb-graph-determinism")?;
    let read = corpus(fixture.path())?;
    let first = DocumentGraph::build(&read)?;
    let second = DocumentGraph::build(&read)?;
    assert_eq!(first.edges(), second.edges());
    assert_eq!(first.coverage(&read), second.coverage(&read));
    assert_eq!(first.broken(), second.broken());
    assert_eq!(
        first.related(&read, "ADR-0001", 2),
        second.related(&read, "ADR-0001", 2)
    );
    Ok(())
}
