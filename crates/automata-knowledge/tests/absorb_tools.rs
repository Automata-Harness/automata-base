//! The document corpus as capabilities, and its one wire adapter (X7.9e).
//!
//! Every test is named `absorb_tools_*` so the item's evidence command -
//! `cargo test -p automata-knowledge --locked -- absorb_tools` - selects exactly this
//! suite. A filter that matches no test is a green run that executed nothing,
//! which is the same lie as a skip.
//!
//! # What the suite claims, and how each claim can go red
//!
//! - every capability is answered **without a transport**: each test below calls
//!   [`DocumentTools`] directly and reads a typed answer, never a `Value`;
//! - the adapter adds nothing: two parity tests walk [`call`]'s answer beside the
//!   capability answer it came from and compare the counts, the ids and the
//!   provenance (path, anchor, line), each neighbour's citation and freshness,
//!   and both truncation reports, so an adapter that re-derived, rounded or
//!   reordered a number is caught;
//! - a cut answer is serialised as the cut it was: the truncation fixture has
//!   more neighbours than [`MAX_NEIGHBOURS`] for `related` and for `subject`, and
//!   each envelope's `found`, `hidden` and `truncated` are the walk's and the
//!   fold's own report rather than the length of the list the cap left;
//! - [`Governing`]'s four values all reach the wire, `broken` included: the
//!   fixture's matrix has a row naming a decision that resolves to no record;
//! - `subject` keeps the caller's spelling and the resolved node apart;
//! - `get` names an id it does not hold instead of answering an empty document;
//! - a store that is not there is refused by name rather than answered from a
//!   corpus the index never saw;
//! - two calls over one corpus answer the same bytes.

use std::error::Error;
use std::path::Path;

use automata_knowledge::absorb_corpus::{Corpus, CorpusDeclaration};
use automata_knowledge::absorb_graph::{DocumentGraph, Governing, MAX_NEIGHBOURS};
use automata_knowledge::absorb_index::{CorpusIndex, IndexDefect};
use automata_knowledge::absorb_tools::{Capability, DocumentTools, ToolDefect, call};
use automata_knowledge::context::Budget;
use automata_testkit::TempDir;
use serde_json::{Value, json};

type Fallible<T> = Result<T, Box<dyn Error>>;

/// The revision every fixture store is built at.
const REVISION: &str = "rev-x7-9e";

/// A budget large enough that nothing is cut, for the tests that measure an
/// answer rather than a bound.
const OPEN_BUDGET: usize = 100_000;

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

/// A decision record: a frontmatter relation, a symbol claim, a `path:line`
/// reference and two sections the query can rank.
const RECORD_A: &str = "\
---
id: ADR-0001
title: The store
status: accepted
supersedes: [ADR-0002]
---

# ADR-0001: The store

## Context

The store is one file on disk, and `CorpusIndex::load` reads it.

## Decision

The store is written whole. See `docs/errors.md:42` for the codes.
";

/// The record the first one supersedes.
const RECORD_B: &str = "\
---
id: ADR-0002
title: Another decision
status: accepted
---

# ADR-0002: Another decision

## Context

Another context, about the store.
";

/// A record nothing supersedes and which supersedes nothing.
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

/// The document a `path:line` reference names.
const ERRORS: &str = "\
# The error codes

A table of codes.
";

/// The matrix: a status-vocabulary table the row reader must skip, a row with a
/// decision, a row without one, a row whose subject is a path, and a row that
/// names a decision no record declares - the four `Governing` answers.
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
| The lost one | `automata-missing` | ADR-0099 | `unverified` |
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

/// The declaration the fixture is read with.
fn declaration() -> Fallible<CorpusDeclaration> {
    Ok(CorpusDeclaration::parse(DECLARATION)?)
}

/// The fixture's corpus, store and graph, assembled in memory.
///
/// No store is written: the capabilities read what they are handed, so a test
/// that is not about the store's durability does not need one on disk.
fn assembled(root: &Path) -> Fallible<DocumentTools> {
    let declaration = declaration()?;
    let corpus = Corpus::read(root, &declaration)?;
    let index = CorpusIndex::build(&corpus, REVISION);
    let graph = DocumentGraph::build(&corpus)?;
    Ok(DocumentTools::of(corpus, index, graph))
}

/// The same surface, loaded through a store on disk.
fn stored(root: &Path) -> Fallible<DocumentTools> {
    let declaration = declaration()?;
    let corpus = Corpus::read(root, &declaration)?;
    CorpusIndex::build(&corpus, REVISION).store(root, &declaration)?;
    Ok(DocumentTools::open(root, &declaration, REVISION)?)
}

/// A field of the adapter's answer, named so a missing one says which.
fn field<'a>(value: &'a Value, name: &str) -> Fallible<&'a Value> {
    value
        .get(name)
        .ok_or_else(|| format!("no `{name}` in {value}").into())
}

/// A field of the adapter's answer, as a count.
fn count(value: &Value, name: &str) -> Fallible<usize> {
    field(value, name)?
        .as_u64()
        .and_then(|number| usize::try_from(number).ok())
        .ok_or_else(|| format!("`{name}` is not a count in {value}").into())
}

/// The refusal a call answered, or a failure naming what was answered instead.
///
/// The tree's lints refuse `expect`/`expect_err`, and a test that panicked would
/// not say which answer it got; this says it.
fn refused<T>(result: Result<T, ToolDefect>, what: &str) -> Fallible<ToolDefect> {
    match result {
        Ok(_) => Err(format!("{what} was answered, and should have been refused").into()),
        Err(defect) => Ok(defect),
    }
}

/// A field of the adapter's answer, as a flag.
fn flag(value: &Value, name: &str) -> Fallible<bool> {
    field(value, name)?
        .as_bool()
        .ok_or_else(|| format!("`{name}` is not a flag in {value}").into())
}

#[test]
fn absorb_tools_the_capability_table_round_trips() -> Fallible<()> {
    // The enum is the listing: a seventh capability added to `Capability::ALL`
    // without a name is a capability no caller can ask for.
    assert_eq!(Capability::ALL.len(), 6, "{:?}", Capability::ALL);
    for capability in Capability::ALL {
        assert_eq!(
            Capability::parse(capability.as_str()),
            Some(capability),
            "{capability}"
        );
        assert_eq!(Capability::parse(&capability.to_string()), Some(capability));
    }
    assert_eq!(Capability::parse("decisions_for"), None);
    Ok(())
}

#[test]
fn absorb_tools_recall_answers_a_query_without_a_transport() -> Fallible<()> {
    let fixture = fixture("absorb-tools-recall")?;
    let tools = assembled(fixture.path())?;

    // The capability, called directly: no `Value`, no argument parsing, no
    // transport.
    let answer = tools.recall("store", Budget::new(OPEN_BUDGET));
    assert_eq!(answer.budget, OPEN_BUDGET);
    assert!(!answer.excerpts.is_empty(), "{}", answer.digest());

    // The best excerpt is the record's, and its provenance is the record's: the
    // path, the anchor, the section's own line and the document's hash.
    let best = answer.excerpts.first().ok_or("an excerpt")?;
    assert_eq!(best.provenance.path, "records/0001-a-decision.md");
    let document = tools
        .corpus()
        .document("records/0001-a-decision.md")
        .ok_or("the record")?;
    let section = document
        .section(&best.provenance.anchor)
        .ok_or("the cited section")?;
    assert_eq!(best.provenance.line, section.line);
    assert_eq!(best.provenance.content_hash, document.content_hash);
    assert_eq!(best.text, section.text);
    assert_eq!(best.id, best.provenance.id());
    Ok(())
}

#[test]
fn absorb_tools_recall_names_what_a_small_budget_cut() -> Fallible<()> {
    let fixture = fixture("absorb-tools-budget")?;
    let tools = assembled(fixture.path())?;

    let answer = tools.recall("store", Budget::new(1));
    assert!(answer.truncated(), "{}", answer.digest());
    assert_eq!(answer.total, answer.excerpts.len() + answer.dropped.len());
    assert_ne!(answer.dropped.len(), 0);

    // The adapter reports the cut from the answer's own counts, and names the
    // ids it cut rather than only counting them.
    let wire = call(
        &tools,
        "recall",
        &json!({"query": "store", "budget_tokens": 1}),
    )?;
    assert!(flag(&wire, "truncated")?);
    assert_eq!(count(&wire, "total")?, answer.total);
    let dropped = field(&wire, "dropped")?.as_array().ok_or("dropped")?.len();
    assert_eq!(dropped, answer.dropped.len());
    Ok(())
}

#[test]
fn absorb_tools_a_stale_excerpt_is_flagged_on_the_wire() -> Fallible<()> {
    let fixture = fixture("absorb-tools-stale")?;
    let tools = stored(fixture.path())?;

    // A store that holds every byte the corpus has: nothing is stale, and the
    // typed answer says so rather than leaving the flag unset.
    let fresh = tools.recall("store", Budget::new(OPEN_BUDGET));
    assert!(!fresh.excerpts.is_empty(), "{}", fresh.digest());
    assert!(
        fresh.excerpts.iter().all(|excerpt| !excerpt.stale),
        "{}",
        fresh.digest()
    );

    // The record's bytes move under the store's feet. The corpus is re-read and
    // the store is loaded as it was, so the index holds a hash the document no
    // longer has: the excerpt is answered from the current bytes, and the flag
    // is the index saying it is behind.
    write(
        fixture.path(),
        "records/0001-a-decision.md",
        &format!("{RECORD_A}\n## Afterword\n\nThe store moved, and the index did not.\n"),
    )?;
    let declaration = declaration()?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let index = CorpusIndex::load(fixture.path(), &declaration, REVISION)?;
    let graph = DocumentGraph::build(&corpus)?;
    let behind = DocumentTools::of(corpus, index, graph);

    let answer = behind.recall("store", Budget::new(OPEN_BUDGET));
    let stale: Vec<&str> = answer
        .excerpts
        .iter()
        .filter(|excerpt| excerpt.stale)
        .map(|excerpt| excerpt.id.as_str())
        .collect();
    assert!(!stale.is_empty(), "{}", answer.digest());
    assert!(
        stale
            .iter()
            .all(|id| id.starts_with("records/0001-a-decision.md")),
        "a document the store still holds was flagged stale: {stale:?}"
    );

    // The envelope carries the flag per item, from the answer: an adapter that
    // wrote `false` unconditionally would pass a test whose fixture has no stale
    // section, and this one does not.
    let wire = call(
        &behind,
        "recall",
        &json!({"query": "store", "budget_tokens": OPEN_BUDGET}),
    )?;
    let items = field(&wire, "items")?.as_array().ok_or("items")?;
    assert_eq!(items.len(), answer.excerpts.len());
    let mut saw_stale = false;
    for (wire, typed) in items.iter().zip(&answer.excerpts) {
        let wire_stale = flag(wire, "stale")?;
        assert_eq!(
            wire_stale, typed.stale,
            "{}: the envelope's `stale` is not the answer's",
            typed.id
        );
        saw_stale |= wire_stale;
    }
    assert!(saw_stale, "no stale item reached the wire: {wire}");
    Ok(())
}

#[test]
fn absorb_tools_related_walks_the_graph_without_a_transport() -> Fallible<()> {
    let fixture = fixture("absorb-tools-related")?;
    let tools = assembled(fixture.path())?;

    let related = tools.related("ADR-0001", 1);
    assert_eq!(related.node, "records/0001-a-decision.md");
    let superseded = related
        .neighbours
        .iter()
        .find(|neighbour| neighbour.node == "records/0002-another.md")
        .ok_or_else(|| format!("no superseded neighbour in {:?}", related.neighbours))?;
    assert_eq!(
        superseded
            .reaches
            .first()
            .map(|reach| reach.relation.as_str()),
        Some("supersedes"),
        "{superseded:?}"
    );

    // Nothing was cut here, and the report says so rather than staying silent.
    assert_eq!(related.truncation.cap, MAX_NEIGHBOURS);
    assert_eq!(related.truncation.found, related.neighbours.len());
    assert!(!related.truncation.truncated());
    Ok(())
}

#[test]
fn absorb_tools_a_cut_related_answer_reports_the_walk_the_cap_hid() -> Fallible<()> {
    let fixture = fixture("absorb-tools-truncation")?;
    // More documents than the cap admits, each naming the record: the walk finds
    // them all and the answer keeps `MAX_NEIGHBOURS` of them.
    let pages = MAX_NEIGHBOURS + 5;
    for page in 0..pages {
        write(
            fixture.path(),
            &format!("docs/bulk/page-{page:03}.md"),
            &format!(
                "# Page {page}\n\n## About\n\nSee records/0001-a-decision.md for the decision.\n"
            ),
        )?;
    }
    let tools = assembled(fixture.path())?;

    let related = tools.related("records/0001-a-decision.md", 1);
    assert_eq!(related.neighbours.len(), MAX_NEIGHBOURS);
    assert!(
        related.truncation.found > MAX_NEIGHBOURS,
        "the walk found {}",
        related.truncation.found
    );
    assert_eq!(
        related.truncation.hidden(),
        related.truncation.found - MAX_NEIGHBOURS
    );

    // The envelope reads the walk's report. An adapter that counted the list it
    // was handed would answer `found: 40, hidden: 0` - a complete answer that was
    // not one - so the two numbers are asserted against the struct's, not against
    // each other.
    let wire = call(
        &tools,
        "related",
        &json!({"id": "records/0001-a-decision.md", "depth": 1}),
    )?;
    let truncation = field(&wire, "truncation")?;
    assert_eq!(count(truncation, "found")?, related.truncation.found);
    assert_eq!(count(truncation, "cap")?, MAX_NEIGHBOURS);
    assert_eq!(count(truncation, "hidden")?, related.truncation.hidden());
    assert!(flag(truncation, "truncated")?);
    assert_eq!(
        field(&wire, "neighbours")?
            .as_array()
            .ok_or("neighbours")?
            .len(),
        MAX_NEIGHBOURS
    );

    // The same rule for `subject`, and this fixture is the one that can show it:
    // the fold from the record reaches every bulk page, so it finds more than the
    // cap and keeps `MAX_NEIGHBOURS`. A re-derived envelope would answer
    // `found: 40, hidden: 0` here - a cap reporting the cap instead of the walk -
    // which is why the three numbers are read from the fold and not counted.
    let subject = tools.subject("records/0001-a-decision.md");
    assert_eq!(subject.hits.len(), MAX_NEIGHBOURS);
    assert!(
        subject.truncation.found > MAX_NEIGHBOURS,
        "the fold found {}",
        subject.truncation.found
    );
    assert_eq!(
        subject.truncation.hidden(),
        subject.truncation.found - MAX_NEIGHBOURS
    );

    let wire = call(
        &tools,
        "subject",
        &json!({"subject": "records/0001-a-decision.md"}),
    )?;
    let truncation = field(&wire, "truncation")?;
    assert_eq!(count(truncation, "found")?, subject.truncation.found);
    assert_eq!(count(truncation, "cap")?, MAX_NEIGHBOURS);
    assert_eq!(count(truncation, "hidden")?, subject.truncation.hidden());
    assert!(flag(truncation, "truncated")?);
    assert_eq!(
        field(&wire, "hits")?.as_array().ok_or("hits")?.len(),
        MAX_NEIGHBOURS
    );
    Ok(())
}

#[test]
fn absorb_tools_subject_keeps_the_spelling_and_the_resolved_node() -> Fallible<()> {
    let fixture = fixture("absorb-tools-subject")?;
    let tools = assembled(fixture.path())?;

    // A record id is resolved to the document that declares it, and the caller's
    // spelling is kept beside it. No coverage row names the *record* - a row
    // names the area a decision governs - so the marker is `none`, which is a
    // fact about the matrix and not a failure to resolve.
    let subject = tools.subject("ADR-0001");
    assert_eq!(subject.subject, "ADR-0001", "the caller's spelling");
    assert_eq!(
        subject.node.as_deref(),
        Some("records/0001-a-decision.md"),
        "the node it resolved to"
    );
    assert_eq!(subject.governing, Governing::None);

    // A crate the matrix governs is the subject a marker is recorded for, and its
    // node is the prefixed one.
    let governed = tools.subject("automata-graph");
    assert_eq!(governed.subject, "automata-graph");
    assert_eq!(governed.node.as_deref(), Some("crate:automata-graph"));
    assert_eq!(governed.governing, Governing::Recorded);

    // The envelope carries both halves, because a caller answered about a path it
    // did not ask about has to be able to see that.
    let wire = call(&tools, "subject", &json!({"subject": "ADR-0001"}))?;
    assert_eq!(field(&wire, "subject")?.as_str(), Some("ADR-0001"));
    assert_eq!(
        field(&wire, "node")?.as_str(),
        Some("records/0001-a-decision.md")
    );
    assert_eq!(field(&wire, "governing")?.as_str(), Some("none"));
    assert_eq!(
        field(&wire, "hits")?.as_array().ok_or("hits")?.len(),
        subject.hits.len()
    );

    let wire = call(&tools, "subject", &json!({"subject": "automata-graph"}))?;
    assert_eq!(field(&wire, "subject")?.as_str(), Some("automata-graph"));
    assert_eq!(field(&wire, "node")?.as_str(), Some("crate:automata-graph"));
    assert_eq!(field(&wire, "governing")?.as_str(), Some("recorded"));
    Ok(())
}

#[test]
fn absorb_tools_governing_spells_all_four_answers() -> Fallible<()> {
    let fixture = fixture("absorb-tools-governing")?;
    let tools = assembled(fixture.path())?;

    // The four facts the marker exists to keep apart: a row that names a decision
    // which resolves, a row that names none, a row that names a decision which
    // resolves to no record, and no row at all.
    let cases = [
        ("automata-graph", Governing::Recorded, "recorded"),
        ("automata-vault", Governing::Unrecorded, "unrecorded"),
        ("automata-missing", Governing::Broken, "broken"),
        ("docs/errors.md", Governing::None, "none"),
    ];
    for (subject, expected, spelling) in cases {
        let answer = tools.subject(subject);
        assert_eq!(answer.governing, expected, "{subject}: {answer:?}");
        assert_eq!(answer.governing.as_str(), spelling, "{subject}");

        let wire = call(&tools, "subject", &json!({ "subject": subject }))?;
        assert_eq!(
            field(&wire, "governing")?.as_str(),
            Some(spelling),
            "{subject}: {wire}"
        );
    }

    // `broken` is the answer that a decision was named and the link failed; it is
    // not `unrecorded`, and the graph carries the link that failed.
    assert!(
        tools
            .graph()
            .broken()
            .iter()
            .any(|link| link.target == "ADR-0099"),
        "{:?}",
        tools.graph().broken()
    );
    Ok(())
}

#[test]
fn absorb_tools_coverage_lists_the_matrix_rows() -> Fallible<()> {
    let fixture = fixture("absorb-tools-coverage")?;
    let tools = assembled(fixture.path())?;

    let coverage = tools.coverage();
    assert_eq!(coverage.rows.len(), 4, "{:?}", coverage.rows);
    assert_eq!(coverage.unrecorded().len(), 1);

    // A row's citation is the matrix section that holds it, with the line the
    // matrix owns - not a line the row stored.
    let vault = coverage
        .rows
        .iter()
        .find(|row| row.area == "The vault")
        .ok_or("the vault row")?;
    let cited = vault.cited.as_ref().ok_or("the vault row's citation")?;
    assert_eq!(cited.document, "docs/coverage.md");
    assert_eq!(cited.anchor, "matrix");

    let wire = call(&tools, "coverage", &json!({}))?;
    assert_eq!(
        field(&wire, "rows")?.as_array().ok_or("rows")?.len(),
        coverage.rows.len()
    );
    assert_eq!(count(&wire, "unrecorded")?, 1);
    Ok(())
}

#[test]
fn absorb_tools_get_resolves_a_record_id_and_a_section() -> Fallible<()> {
    let fixture = fixture("absorb-tools-get")?;
    let tools = assembled(fixture.path())?;

    // A record id resolves to the document that declares it, and every section
    // comes back in document order.
    let document = tools.get("ADR-0001")?;
    assert_eq!(document.id, "records/0001-a-decision.md");
    assert_eq!(document.kind.as_str(), "adr");
    let lines: Vec<u32> = document
        .sections
        .iter()
        .map(|section| section.provenance.line)
        .collect();
    assert!(lines.len() >= 3, "{lines:?}");
    let mut sorted = lines.clone();
    sorted.sort_unstable();
    assert_eq!(lines, sorted, "the sections are in document order");

    // One section, by anchor, with the body the file has.
    let section = tools.get("records/0001-a-decision.md#decision")?;
    assert_eq!(section.sections.len(), 1);
    let decision = section.sections.first().ok_or("the decision section")?;
    assert_eq!(decision.provenance.anchor, "decision");
    assert_eq!(decision.heading, "Decision");
    assert!(
        decision.text.contains("docs/errors.md:42"),
        "{:?}",
        decision.text
    );

    // The same two through the adapter.
    let wire = call(
        &tools,
        "get",
        &json!({"id": "records/0001-a-decision.md#decision"}),
    )?;
    assert_eq!(
        field(&wire, "id")?.as_str(),
        Some("records/0001-a-decision.md")
    );
    let sections = field(&wire, "sections")?.as_array().ok_or("sections")?;
    assert_eq!(sections.len(), 1);
    assert_eq!(
        count(&sections[0], "line")?,
        usize::try_from(decision.provenance.line)?
    );
    Ok(())
}

#[test]
fn absorb_tools_get_names_an_id_the_corpus_does_not_hold() -> Fallible<()> {
    let fixture = fixture("absorb-tools-not-found")?;
    let tools = assembled(fixture.path())?;

    // No document: named, with the id the caller used, and never an empty answer
    // that reads as "a document with nothing in it".
    let missing = refused(tools.get("ADR-0099"), "an unknown record")?;
    assert_eq!(
        missing,
        ToolDefect::NotFound {
            capability: "get",
            id: String::from("ADR-0099"),
        }
    );
    assert_eq!(missing.code(), "path.not_found");
    assert!(missing.to_string().contains("ADR-0099"), "{missing}");

    // The document is there and the anchor is not: a different refusal, and it
    // names both.
    let anchor = refused(
        tools.get("records/0001-a-decision.md#nowhere"),
        "an unknown section",
    )?;
    assert_eq!(
        anchor,
        ToolDefect::UnknownSection {
            id: String::from("records/0001-a-decision.md"),
            anchor: String::from("nowhere"),
        }
    );
    assert_eq!(anchor.code(), "tool.invalid_argument");

    // The adapter refuses the same two the same way, rather than answering `{}`.
    for id in ["ADR-0099", "records/0001-a-decision.md#nowhere"] {
        let defect = refused(call(&tools, "get", &json!({ "id": id })), id)?;
        assert!(matches!(
            defect,
            ToolDefect::NotFound { .. } | ToolDefect::UnknownSection { .. }
        ));
    }
    Ok(())
}

#[test]
fn absorb_tools_index_status_reports_what_the_store_holds() -> Fallible<()> {
    let fixture = fixture("absorb-tools-status")?;
    let tools = stored(fixture.path())?;

    let status = tools.index_status();
    assert_eq!(status.revision, REVISION);
    assert_eq!(status.documents, tools.corpus().documents().len());
    assert_eq!(status.corpus_documents, status.documents);
    assert!(status.sections > status.documents, "{status:?}");
    assert!(status.edges > 0, "{status:?}");
    // The matrix's row naming `ADR-0099` is the one broken reference.
    assert_eq!(status.broken, 1, "{status:?}");
    assert!(status.staleness.is_current(), "{:?}", status.staleness);
    assert_ne!(status.fingerprint, "");

    // A document the store has not seen is `added`, and the envelope says the
    // store is not current rather than answering as if it were.
    write(
        fixture.path(),
        "docs/late.md",
        "# Late\n\n## About\n\nA page the store never saw.\n",
    )?;
    let declaration = declaration()?;
    let late = Corpus::read(fixture.path(), &declaration)?;
    let graph = DocumentGraph::build(&late)?;
    let index = CorpusIndex::load(fixture.path(), &declaration, REVISION)?;
    let behind = DocumentTools::of(late, index, graph);
    let status = behind.index_status();
    assert_eq!(status.staleness.added.len(), 1, "{:?}", status.staleness);
    assert!(!status.staleness.is_current());

    let wire = call(&behind, "index_status", &json!({}))?;
    let staleness = field(&wire, "staleness")?;
    assert_eq!(
        field(staleness, "added")?.as_array().ok_or("added")?.len(),
        1
    );
    assert!(!flag(staleness, "current")?);
    assert_eq!(count(&wire, "broken")?, status.broken);
    Ok(())
}

#[test]
fn absorb_tools_a_missing_store_is_refused_by_name() -> Fallible<()> {
    let fixture = fixture("absorb-tools-no-store")?;
    let declaration = declaration()?;

    // No store: the refusal is about the index, and it names the path it looked
    // for rather than answering from a corpus the index never saw.
    let refusal = refused(
        DocumentTools::open(fixture.path(), &declaration, REVISION),
        "a workspace with no store",
    )?;
    let ToolDefect::Index(defect) = &refusal else {
        return Err(format!("expected an index refusal, got {refusal}").into());
    };
    assert!(
        matches!(defect, IndexDefect::MissingStore { .. }),
        "{defect:?}"
    );
    assert_eq!(refusal.code(), "path.not_found");

    // A store built at another revision is refused too, naming both.
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    CorpusIndex::build(&corpus, "rev-other").store(fixture.path(), &declaration)?;
    let refusal = refused(
        DocumentTools::open(fixture.path(), &declaration, REVISION),
        "a store from another revision",
    )?;
    let ToolDefect::Index(IndexDefect::StaleIndex { held, wanted }) = &refusal else {
        return Err(format!("expected a stale-index refusal, got {refusal}").into());
    };
    assert_eq!((held.as_str(), wanted.as_str()), ("rev-other", REVISION));
    assert_eq!(refusal.code(), "state.conflict");
    Ok(())
}

#[test]
fn absorb_tools_the_adapter_adds_nothing_to_recall_and_related() -> Fallible<()> {
    let fixture = fixture("absorb-tools-parity")?;
    let tools = assembled(fixture.path())?;

    // Recall: every count the answer carries is the count the envelope carries.
    let answer = tools.recall("store", Budget::new(OPEN_BUDGET));
    let wire = call(
        &tools,
        "recall",
        &json!({"query": "store", "budget_tokens": OPEN_BUDGET}),
    )?;
    assert_eq!(
        field(&wire, "items")?.as_array().ok_or("items")?.len(),
        answer.excerpts.len()
    );
    assert_eq!(count(&wire, "budget")?, answer.budget);
    assert_eq!(count(&wire, "used")?, answer.used);
    assert_eq!(count(&wire, "total")?, answer.total);
    assert_eq!(count(&wire, "filtered")?, answer.filtered);
    assert_eq!(count(&wire, "merged")?, answer.merged);
    let first = field(&wire, "items")?
        .as_array()
        .and_then(|items| items.first())
        .ok_or("the first item")?;
    let best = answer.excerpts.first().ok_or("the first excerpt")?;
    assert_eq!(count(first, "rank")?, best.rank);
    assert_eq!(count(first, "score")?, usize::try_from(best.score)?);
    assert_eq!(count(first, "tokens")?, best.tokens);
    assert_eq!(field(first, "id")?.as_str(), Some(best.id.as_str()));
    let provenance = field(first, "provenance")?;
    assert_eq!(
        field(provenance, "path")?.as_str(),
        Some(best.provenance.path.as_str())
    );
    assert_eq!(
        count(provenance, "line")?,
        usize::try_from(best.provenance.line)?
    );

    // Related: one neighbour per neighbour, with the relation the fold chose.
    let related = tools.related("records/0001-a-decision.md", 1);
    let wire = call(
        &tools,
        "related",
        &json!({"id": "records/0001-a-decision.md"}),
    )?;
    assert_eq!(field(&wire, "id")?.as_str(), Some(related.node.as_str()));
    let neighbours = field(&wire, "neighbours")?.as_array().ok_or("neighbours")?;
    assert_eq!(neighbours.len(), related.neighbours.len());
    for (wire, typed) in neighbours.iter().zip(&related.neighbours) {
        assert_eq!(field(wire, "node")?.as_str(), Some(typed.node.as_str()));
        assert_eq!(count(wire, "depth")?, usize::from(typed.depth));
        assert_eq!(
            field(wire, "reaches")?.as_array().ok_or("reaches")?.len(),
            typed.reaches.len()
        );
        assert_eq!(
            field(wire, "relation")?.as_str(),
            typed
                .relation()
                .map(automata_knowledge::absorb_graph::Relation::as_str)
        );
        // The citing location, field by field: an adapter that dropped the line,
        // moved it by one, or answered `null` for a citation the fold resolved
        // would pass a check that only counted the relations.
        match &typed.cited {
            Some(citation) => {
                let cited = field(wire, "cited")?;
                assert_eq!(
                    field(cited, "document")?.as_str(),
                    Some(citation.document.as_str()),
                    "{}",
                    typed.node
                );
                assert_eq!(
                    field(cited, "anchor")?.as_str(),
                    Some(citation.anchor.as_str()),
                    "{}",
                    typed.node
                );
                assert_eq!(
                    count(cited, "line")?,
                    usize::try_from(citation.line)?,
                    "{}",
                    typed.node
                );
            }
            None => assert!(
                field(wire, "cited")?.is_null(),
                "{} carried a citation the fold did not resolve",
                typed.node
            ),
        }
        let freshness = field(wire, "freshness")?;
        assert_eq!(
            field(freshness, "state")?.as_str(),
            Some(typed.freshness.as_str())
        );
    }
    // The citation comparison above is only worth its lines if the fixture has a
    // neighbour whose relation was asserted somewhere: one `path:line` reference
    // in the record is that neighbour.
    assert!(
        related
            .neighbours
            .iter()
            .any(|neighbour| neighbour.cited.is_some()),
        "no neighbour carries a citation: {:?}",
        related.neighbours
    );

    Ok(())
}

#[test]
fn absorb_tools_the_adapter_adds_nothing_to_the_subject_and_the_store() -> Fallible<()> {
    let fixture = fixture("absorb-tools-parity-two")?;
    let tools = assembled(fixture.path())?;

    // Subject: the fold's report, not a second count.
    let subject = tools.subject("automata-graph");
    let wire = call(&tools, "subject", &json!({"subject": "automata-graph"}))?;
    assert_eq!(
        field(&wire, "hits")?.as_array().ok_or("hits")?.len(),
        subject.hits.len()
    );
    let truncation = field(&wire, "truncation")?;
    assert_eq!(count(truncation, "found")?, subject.truncation.found);
    assert_eq!(count(truncation, "cap")?, subject.truncation.cap);
    assert_eq!(count(truncation, "hidden")?, subject.truncation.hidden());
    assert_eq!(
        flag(truncation, "truncated")?,
        subject.truncation.truncated()
    );

    // Get: one wire section per typed section, in the same order.
    let document = tools.get("records/0001-a-decision.md")?;
    let wire = call(&tools, "get", &json!({"id": "records/0001-a-decision.md"}))?;
    assert_eq!(
        field(&wire, "sections")?
            .as_array()
            .ok_or("sections")?
            .len(),
        document.sections.len()
    );
    for (wire, typed) in field(&wire, "sections")?
        .as_array()
        .ok_or("sections")?
        .iter()
        .zip(&document.sections)
    {
        assert_eq!(
            field(wire, "anchor")?.as_str(),
            Some(typed.provenance.anchor.as_str())
        );
        assert_eq!(count(wire, "end_line")?, usize::try_from(typed.end_line)?);
        assert_eq!(field(wire, "text")?.as_str(), Some(typed.text.as_str()));
    }

    // Index status: the store's own numbers.
    let status = tools.index_status();
    let wire = call(&tools, "index_status", &json!({}))?;
    assert_eq!(count(&wire, "documents")?, status.documents);
    assert_eq!(count(&wire, "sections")?, status.sections);
    assert_eq!(count(&wire, "edges")?, status.edges);
    assert_eq!(
        field(&wire, "fingerprint")?.as_str(),
        Some(status.fingerprint.as_str())
    );
    Ok(())
}

#[test]
fn absorb_tools_an_undeclared_or_unreadable_argument_is_refused_by_name() -> Fallible<()> {
    let fixture = fixture("absorb-tools-arguments")?;
    let tools = assembled(fixture.path())?;

    // `format` is the reference's second wire encoding. This tree has one, so the
    // parameter is refused by name rather than silently ignored.
    let format = refused(
        call(
            &tools,
            "recall",
            &json!({"query": "store", "format": "yaml"}),
        ),
        "the `format` parameter",
    )?;
    assert_eq!(
        format,
        ToolDefect::UndeclaredParameter {
            capability: "recall",
            parameter: String::from("format"),
        }
    );
    assert_eq!(format.code(), "tool.invalid_argument");
    assert!(format.to_string().contains("format"), "{format}");

    // A declared parameter with a value the capability cannot read.
    let unreadable = refused(
        call(
            &tools,
            "recall",
            &json!({"query": "store", "budget_tokens": "many"}),
        ),
        "a string budget",
    )?;
    assert!(
        matches!(unreadable, ToolDefect::InvalidArgument { .. }),
        "{unreadable:?}"
    );

    // A declared parameter that is not there at all.
    let absent = refused(call(&tools, "recall", &json!({})), "a call with no query")?;
    assert_eq!(
        absent,
        ToolDefect::MissingArgument {
            capability: "recall",
            parameter: "query",
        }
    );

    // A capability this surface does not answer, naming the ones it does.
    let unknown = refused(
        call(
            &tools,
            "decisions_for",
            &json!({"subject": "automata-graph"}),
        ),
        "a capability this surface does not answer",
    )?;
    assert_eq!(
        unknown,
        ToolDefect::UnknownCapability {
            name: String::from("decisions_for"),
        }
    );
    assert_eq!(unknown.code(), "tool.unknown");
    assert!(unknown.to_string().contains("index_status"), "{unknown}");
    Ok(())
}

#[test]
fn absorb_tools_two_calls_answer_the_same_bytes() -> Fallible<()> {
    let fixture = fixture("absorb-tools-determinism")?;
    let tools = assembled(fixture.path())?;

    // One corpus, two calls: no clock, no path and no address enters an answer,
    // so the two are the same document.
    for (name, arguments) in [
        ("recall", json!({"query": "store", "budget_tokens": 400})),
        ("related", json!({"id": "ADR-0001", "depth": 2})),
        ("subject", json!({"subject": "automata-graph"})),
        ("coverage", json!({})),
        ("get", json!({"id": "ADR-0001"})),
        ("index_status", json!({})),
    ] {
        let first = call(&tools, name, &arguments)?;
        let second = call(&tools, name, &arguments)?;
        assert_eq!(first, second, "{name} answered two ways");
    }

    // And a second assembly of the same corpus answers the same bytes too.
    let other = assembled(fixture.path())?;
    let first = call(&tools, "coverage", &json!({}))?;
    let second = call(&other, "coverage", &json!({}))?;
    assert_eq!(first, second);
    Ok(())
}
