//! The properties incremental indexing exists for.
//!
//! Each test names the property, not the function: a change re-parses one file,
//! a dependant is marked stale instead of silently kept fresh, a deletion prunes
//! and orphans, and a parser bump re-parses once and says why.
//!
//! # Why "one file was parsed" is the assertion, not a clock
//!
//! The item's evidence is "a one-line edit reindexes in under two seconds". A
//! wall-clock assertion is a property of the machine that ran it: it passes on a
//! fast laptop over a broken implementation that re-parses everything, and fails
//! on a loaded builder over a correct one. So the assertion here is the work
//! done - exactly one file handed to the extractor - and the timing check lives
//! in `one_line_edit_is_under_two_seconds`, labelled advisory.

#[path = "common/indexing.rs"]
mod common;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use replen_base::replen_index::{
    Cancel, Cost, DiscoverySettings, FullReason, IndexSettings, Indexer, PassEvent, Progress,
    Silent, WorkBatch, WorkUnit,
};

use common::{Fixture, Lines, TestResult, dump_rows, seed_claim, seed_edge, symbols_matching};

/// A progress sink that counts what it was told.
#[derive(Default)]
struct Counts {
    started: AtomicUsize,
    files: AtomicUsize,
    finished: AtomicUsize,
    cancelled: AtomicUsize,
}

impl Progress for Counts {
    fn event(&self, event: PassEvent<'_>) {
        match event {
            PassEvent::Started { .. } => {
                self.started.fetch_add(1, Ordering::Relaxed);
            }
            PassEvent::File { .. } => {
                self.files.fetch_add(1, Ordering::Relaxed);
            }
            PassEvent::Finished { .. } => {
                self.finished.fetch_add(1, Ordering::Relaxed);
            }
            PassEvent::Cancelled { .. } => {
                self.cancelled.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// A workspace with two files, one of which imports the other.
///
/// `src/b.rs` imports `src/a.rs` and calls `src/a.rs#a`, which is the shape the
/// dependant property needs: a change to `a.rs` must leave `b.rs` marked stale
/// without parsing it.
fn two_files() -> Result<Fixture, Box<dyn std::error::Error>> {
    Fixture::with(&[
        ("src/a.rs", "sym a\nsym gone\n"),
        ("src/b.rs", "import src/a.rs\nsym b\nref b src/a.rs#a\n"),
    ])
}

fn settings() -> IndexSettings {
    IndexSettings {
        discovery: DiscoverySettings::default(),
        // These tests are about the rows, not the stamp; the commit is proven in
        // `commit_stamp.rs`.
        ..IndexSettings::default()
    }
}

#[test]
fn discovery_honours_ignore_rules_binary_and_the_size_cap() -> TestResult {
    let fixture = Fixture::with(&[
        ("src/a.rs", "sym a\n"),
        ("src/ignored/hidden.rs", "sym hidden\n"),
        ("generated/gen.rs", "sym generated\n"),
        ("src/blob.rs", "sym a\u{0}"),
        ("src/notes.txt", "not source"),
        ("inner/src/inner.rs", "sym inner\n"),
    ])?;
    // The size cap is small enough that the big file is refused and the others
    // are not.
    fixture.write("src/big.rs", &"sym big\n".repeat(64))?;

    let mut index_settings = settings();
    index_settings.discovery.max_file_bytes = 256;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        index_settings,
    );

    let mut progress = Silent;
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    let mut core: Vec<&str> = report
        .parsed
        .iter()
        .filter(|key| key.project().as_str() == "core")
        .map(replen_base::replen_index::FileKey::path)
        .collect();
    core.sort_unstable();
    assert_eq!(
        core,
        vec!["src/a.rs"],
        "one source file survives: no gitignored file, no project-ignored file, \
         no binary, no oversized file, no unknown extension"
    );
    Ok(())
}

#[test]
fn a_nested_project_is_not_walked_by_its_parent() -> TestResult {
    let fixture = Fixture::with(&[
        ("src/a.rs", "sym a\n"),
        ("inner/src/inner.rs", "sym inner\n"),
    ])?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    let mut projects: Vec<&str> = report
        .parsed
        .iter()
        .map(|key| key.project().as_str())
        .collect();
    projects.sort_unstable();
    projects.dedup();
    assert_eq!(
        projects,
        vec!["core", "inner"],
        "each project indexes its own files, once"
    );
    let inner = report
        .parsed
        .iter()
        .find(|key| key.project().as_str() == "inner");
    assert_eq!(
        inner.map(replen_base::replen_index::FileKey::path),
        Some("src/inner.rs"),
        "the inner project's path is relative to its own root"
    );
    Ok(())
}

#[test]
fn unchanged_file_is_skipped_by_its_hash() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    let first = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    assert_eq!(first.parsed.len(), 2);

    // A watcher event for a file that did not change: read, hashed, skipped.
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let second = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    assert!(second.parsed.is_empty(), "nothing was re-parsed");
    assert_eq!(second.skipped.len(), 1);
    assert_eq!(second.cost.files_read, 1);
    assert_eq!(second.cost.files_parsed, 0);
    Ok(())
}

#[test]
fn changed_file_reindexed() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    // One line appended: a symbol that did not exist before.
    fixture.write("src/a.rs", "sym a\nsym gone\nsym added\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;

    assert_eq!(
        report.parsed.len(),
        1,
        "exactly one file was re-parsed, not the workspace: {:?}",
        report.parsed
    );
    assert_eq!(report.parsed[0].path(), "src/a.rs");
    assert_eq!(report.cost.files_parsed, 1);
    assert_eq!(report.skipped.len(), 0);

    let graph = indexer.sink();
    assert!(
        symbols_matching(graph, "added")?
            .iter()
            .any(|key| key == "src/a.rs#added"),
        "the new symbol is in the graph"
    );
    Ok(())
}

#[test]
fn dependants_marked_stale() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    assert!(
        !indexer.state().is_stale(&Fixture::key("src/b.rs")?),
        "a freshly indexed file is not stale"
    );

    fixture.write("src/a.rs", "sym a\nsym gone\nsym added\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;

    assert_eq!(
        report.stale,
        vec![Fixture::key("src/b.rs")?],
        "the file that imports a.rs is marked stale"
    );
    assert!(
        indexer.state().is_stale(&Fixture::key("src/b.rs")?),
        "the stale mark is kept in the indexer's state, not only in the report"
    );
    assert!(
        !report.parsed.iter().any(|key| key.path() == "src/b.rs"),
        "a dependant is marked, not re-parsed"
    );
    Ok(())
}

#[test]
fn deleted_file_pruned() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    // A claim naming a symbol of the file about to be deleted, and an edge from
    // the other file into it. Neither is the indexer's to write, so they are
    // seeded through the graph's own path - which is the point: the prune meets
    // the rows a real caller would have put there.
    let core = Fixture::core()?;
    seed_claim(indexer.sink_mut(), &core, "src/a.rs", "a")?;
    seed_edge(
        indexer.sink_mut(),
        &core,
        ("src/b.rs", "b"),
        ("src/a.rs", "a"),
    )?;
    assert_eq!(
        symbols_matching(indexer.sink(), "a")?,
        vec![String::from("src/a.rs#a")],
        "the symbol is in the graph before the deletion"
    );

    fixture.remove("src/a.rs")?;
    let batch = WorkBatch::from_units([WorkUnit::Deleted(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;

    assert_eq!(
        report.pruned,
        vec![Fixture::key("src/a.rs")?],
        "the deleted file's rows were pruned"
    );
    assert_eq!(report.claims_orphaned, 1, "the claim was marked orphaned");

    // The point of the test: the rows are gone from the database, not merely
    // reported as pruned.
    let graph = indexer.sink();
    assert!(
        symbols_matching(graph, "a")?.is_empty(),
        "the symbol row is gone"
    );
    assert_eq!(
        dump_rows(graph, "occurrences")?
            .iter()
            .filter(|row| row.contains("src/a.rs#a"))
            .count(),
        0,
        "its occurrences are gone"
    );
    assert_eq!(
        dump_rows(graph, "edges")?
            .iter()
            .filter(|row| row.contains("src/a.rs#a"))
            .count(),
        0,
        "the edges naming it are gone"
    );
    let states = dump_rows(graph, "coverage_state")?;
    assert!(
        states.iter().any(|row| row.contains("orphaned")),
        "the claim targeting it is orphaned: {states:?}"
    );
    assert!(
        !symbols_matching(graph, "b")?.is_empty(),
        "the surviving file is untouched"
    );
    assert!(
        indexer.state().get(&Fixture::key("src/a.rs")?).is_none(),
        "the state no longer claims the file"
    );
    assert!(
        indexer.state().is_stale(&Fixture::key("src/b.rs")?),
        "the file that imported it is stale"
    );
    Ok(())
}

#[test]
fn a_definition_deleted_from_a_surviving_file_leaves_no_row() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    // `sym gone` disappears while the file stays. An upsert cannot remove the
    // row it produced, so the pass prunes the file and writes it again.
    fixture.write("src/a.rs", "sym a\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;

    assert_eq!(
        report.pruned,
        vec![Fixture::key("src/a.rs")?],
        "the file's rows were pruned before it was written again"
    );
    let graph = indexer.sink();
    assert!(
        symbols_matching(graph, "gone")?.is_empty(),
        "the definition that was removed has no row"
    );
    assert_eq!(
        symbols_matching(graph, "a")?,
        vec![String::from("src/a.rs#a")],
        "the definition that remains has exactly one row"
    );
    Ok(())
}

#[test]
fn an_edit_that_removes_nothing_is_written_without_a_prune() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    // Same symbols, different bytes. Pruning for this would throw away every
    // edge another file drew to this one, for a change that removed nothing.
    fixture.write("src/a.rs", "sym a\nsym gone\n# a comment\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;

    assert!(report.pruned.is_empty(), "no prune was needed");
    assert_eq!(report.parsed.len(), 1);
    Ok(())
}

#[test]
fn parser_version_bump_reparses_once() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    let first = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    assert_eq!(first.reason, Some(FullReason::Startup));

    // The same workspace, the same state, a new extractor version.
    let state = indexer.state().clone();
    let sink = indexer.into_sink();
    let mut bumped = Indexer::restore(
        &fixture.registry,
        sink,
        Box::new(Lines::new("lines-2")),
        Box::new(NoLabels),
        settings(),
        state,
    );

    let second = bumped.apply(WorkBatch::new(), &Cancel::new(), &mut progress)?;
    assert_eq!(
        second.reason,
        Some(FullReason::ParserVersion {
            from: Some(String::from("lines-1")),
            to: String::from("lines-2"),
        }),
        "the bump is reported, with both versions"
    );
    assert_eq!(
        second.parsed.len(),
        2,
        "every file is re-parsed even though no hash moved"
    );

    // Once, not on every pass: the new version is recorded when the pass ends.
    let third = bumped.apply(WorkBatch::new(), &Cancel::new(), &mut progress)?;
    assert_eq!(third.reason, None, "the reason is reported once");
    assert!(third.parsed.is_empty(), "and the hashes hold again");
    Ok(())
}

#[test]
fn a_cancelled_pass_stops_before_writing() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let cancel = Cancel::new();
    cancel.cancel();
    let mut counts = Counts::default();
    let report = indexer.full_pass(FullReason::Startup, &cancel, &mut counts)?;

    assert!(report.cancelled);
    assert_eq!(report.parsed.len(), 0);
    assert!(indexer.state().is_empty());
    assert_eq!(counts.cancelled.load(Ordering::Relaxed), 1);
    assert_eq!(counts.finished.load(Ordering::Relaxed), 0);
    Ok(())
}

#[test]
fn a_pass_reports_progress_and_its_cost() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut counts = Counts::default();
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut counts)?;

    assert_eq!(counts.started.load(Ordering::Relaxed), 1);
    assert_eq!(counts.finished.load(Ordering::Relaxed), 1);
    assert_eq!(counts.files.load(Ordering::Relaxed), 2);
    assert_eq!(
        report.cost,
        Cost {
            files_read: 2,
            bytes_read: report.cost.bytes_read,
            files_parsed: 2,
            symbols: 3,
            edges: 1,
        }
    );
    assert!(report.cost.bytes_read > 0);
    assert_eq!(report.cost.rows(), 4);
    Ok(())
}

#[test]
fn a_reference_to_an_unknown_symbol_is_counted_not_invented() -> TestResult {
    let fixture = Fixture::with(&[("src/a.rs", "sym a\nref a src/b.rs#nowhere\n")])?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    assert_eq!(report.unresolved, 1);
    assert_eq!(report.cost.edges, 0);
    Ok(())
}

/// Advisory: the item's evidence asks for a two-second edit on the fixture.
///
/// Kept separate from `changed_file_reindexed` on purpose. The work assertion is
/// the real test; this one exists so a regression that makes a one-line edit
/// expensive - an accidental full walk, a re-parse of every file - is noticed
/// even when the work counts still look right.
#[test]
fn one_line_edit_is_under_two_seconds() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(NoLabels),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    fixture.write("src/a.rs", "sym a\nsym gone\nsym added\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let started = Instant::now();
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    let elapsed = started.elapsed();

    assert_eq!(report.parsed.len(), 1);
    assert!(
        elapsed < Duration::from_secs(2),
        "a one-line edit took {elapsed:?}, which is over the item's budget"
    );
    Ok(())
}

/// A projector that labels nothing, for the tests that only assert rows.
///
/// The public API has no constructor that skips a projector, and this double is
/// why it does not need one: a test that does not care about labels passes the
/// projector that produces none, so the type keeps its guarantee and the fixture
/// stays honest about what it exercises.
#[derive(Clone, Copy, Default)]
struct NoLabels;

impl replen_base::replen_graph::LabelProjector for NoLabels {
    fn facets(&self) -> Vec<String> {
        // This double writes no label, so it owns no facet and a re-index has
        // nothing of its to replace.
        Vec::new()
    }

    fn vocabulary(
        &self,
    ) -> Result<Vec<replen_base::replen_graph::LabelSpec>, replen_base::replen_graph::ProjectionError>
    {
        Ok(Vec::new())
    }

    fn project(
        &self,
        _facts: &replen_base::replen_graph::NodeFacts,
    ) -> Result<
        Vec<replen_base::replen_graph::NodeLabelSpec>,
        replen_base::replen_graph::ProjectionError,
    > {
        Ok(Vec::new())
    }
}

/// The projection the indexer is given, as a test double.
///
/// It speaks the same contract as `replen_base::replen_labels::Registry` - five labels from the
/// facts - and records every node it was asked about, so the test can assert the
/// facts the pass held. The real implementation is proven in `replen-labels`;
/// keeping the double here is what lets `replen-index` assert the *wiring* without
/// depending on the registry crate, which the census does not allow.
///
/// Three knobs let a test drive the cases the production path has to survive: a
/// language the double reports instead of the fact (a changed column), one node
/// the double refuses (a vocabulary gap), and terms the vocabulary has dropped
/// since the last pass (a retirement in `.replen/labels.toml`). All three are the
/// double's, not the indexer's: the pass only ever sees the facts and the
/// answer.
///
/// A fourth knob retires a whole facet: the vocabulary stops declaring every one
/// of its terms and the projection stops writing its rows. `facets()` keeps the
/// facet, because the columns are still the projection's; that is the case a
/// vocabulary-derived replacement scope cannot see.
///
/// This mirrors `Registry::project`, which skips a facet it can no longer name
/// instead of refusing the node; `replen-labels` proves that against the shipped
/// file, and the double is here because the census keeps this crate off the
/// registry crate.
#[derive(Clone, Default)]
struct Columns {
    seen: Rc<RefCell<Vec<replen_base::replen_graph::NodeFacts>>>,
    /// The language the double claims, when a test simulates a changed column.
    language: Rc<Cell<Option<&'static str>>>,
    /// The node the double refuses, by the identity [`identity`] prints.
    refuse: Rc<RefCell<Option<String>>>,
    /// Terms the vocabulary no longer holds, as a registry retirement would
    /// leave them: the projection stops writing them and stops declaring them.
    retired: Rc<RefCell<Vec<&'static str>>>,
    /// Facets whose last term was retired: the projection stops declaring and
    /// writing every term of the facet, while [`Columns::facets`] keeps it.
    retired_facets: Rc<RefCell<Vec<String>>>,
}

/// A node in one clause, the shape the refusal knob compares.
fn identity(node: &replen_base::replen_graph::NodeRef) -> String {
    match node {
        replen_base::replen_graph::NodeRef::Symbol(symbol) => symbol.to_string(),
        replen_base::replen_graph::NodeRef::File { project, path } => format!("{project}:{path}"),
        replen_base::replen_graph::NodeRef::Note { path } => path.clone(),
    }
}

impl replen_base::replen_graph::LabelProjector for Columns {
    fn facets(&self) -> Vec<String> {
        // The five columns the double answers for, whether or not the vocabulary
        // still names a term for one of them. A retired facet is exactly what the
        // replacement scope has to clear.
        ["kind", "project", "language", "origin", "confidence"]
            .map(str::to_owned)
            .to_vec()
    }

    fn vocabulary(
        &self,
    ) -> Result<Vec<replen_base::replen_graph::LabelSpec>, replen_base::replen_graph::ProjectionError>
    {
        let retired = self.retired.borrow();
        let retired_facets = self.retired_facets.borrow();
        let mut rows = Vec::new();
        for name in [
            "kind/symbol",
            "kind/file",
            "project/core",
            "language/rust",
            "language/python",
            "origin/tree-sitter",
            "confidence/heuristic",
        ] {
            if retired.contains(&name) {
                continue;
            }
            if name
                .split_once('/')
                .is_some_and(|(facet, _)| retired_facets.contains(&facet.to_owned()))
            {
                continue;
            }
            rows.push(
                replen_base::replen_graph::LabelSpec::new(name, Some(String::from("a column")))
                    .map_err(
                        |error| replen_base::replen_graph::ProjectionError::Refused {
                            detail: error.to_string(),
                        },
                    )?,
            );
        }
        Ok(rows)
    }

    fn project(
        &self,
        facts: &replen_base::replen_graph::NodeFacts,
    ) -> Result<
        Vec<replen_base::replen_graph::NodeLabelSpec>,
        replen_base::replen_graph::ProjectionError,
    > {
        self.seen.borrow_mut().push(facts.clone());
        if self.refuse.borrow().as_deref() == Some(identity(facts.node()).as_str()) {
            return Err(replen_base::replen_graph::ProjectionError::Vocabulary {
                facet: String::from("language"),
                value: String::from("typescript"),
            });
        }
        let kind = match facts.node() {
            replen_base::replen_graph::NodeRef::Symbol(_) => "symbol",
            replen_base::replen_graph::NodeRef::File { .. } => "file",
            replen_base::replen_graph::NodeRef::Note { .. } => "note",
        };
        let mut rows = vec![replen_base::replen_graph::NodeLabelSpec::new(
            facts.node().clone(),
            format!("kind/{kind}"),
            replen_base::replen_graph::LabelOrigin::Rule,
        )];
        if let Some(project) = facts.node().project() {
            rows.push(replen_base::replen_graph::NodeLabelSpec::new(
                facts.node().clone(),
                format!("project/{project}"),
                replen_base::replen_graph::LabelOrigin::Rule,
            ));
        }
        if let Some(language) = self.language.get().or_else(|| facts.language()) {
            rows.push(replen_base::replen_graph::NodeLabelSpec::new(
                facts.node().clone(),
                format!("language/{language}"),
                replen_base::replen_graph::LabelOrigin::Rule,
            ));
        }
        rows.push(replen_base::replen_graph::NodeLabelSpec::new(
            facts.node().clone(),
            format!("origin/{}", facts.origin().tag()),
            replen_base::replen_graph::LabelOrigin::Rule,
        ));
        rows.push(replen_base::replen_graph::NodeLabelSpec::new(
            facts.node().clone(),
            format!("confidence/{}", facts.confidence().tag()),
            replen_base::replen_graph::LabelOrigin::Rule,
        ));
        // A facet whose last term retired writes no row: the vocabulary cannot
        // name its value, and the old row has to be cleared by the facet scope
        // alone. `Registry::project` skips the same facet for the same reason.
        let retired_facets = self.retired_facets.borrow();
        rows.retain(|row| {
            row.label()
                .split_once('/')
                .is_none_or(|(facet, _)| !retired_facets.contains(&facet.to_owned()))
        });
        Ok(rows)
    }
}

/// The label names attached to one node, from the canonical dump.
fn labels_of(rows: &[String], node_kind: &str, identity: &str) -> Vec<String> {
    rows.iter()
        .filter_map(|row| {
            let fields: Vec<&str> = row.split('\u{1f}').collect();
            (fields.len() == 4 && fields[1] == node_kind && fields[2] == identity)
                .then(|| fields[0].to_owned())
        })
        .collect()
}

fn has(names: &[String], wanted: &str) -> bool {
    names.iter().any(|name| name == wanted)
}

#[test]
fn a_first_pass_labels_each_node_in_the_batch_that_writes_its_rows() -> TestResult {
    let fixture = two_files()?;
    let columns = Columns::default();
    let seen = Rc::clone(&columns.seen);
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(columns),
        settings(),
    );
    let mut progress = Silent;
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    // Two files and three symbols, five labels each, written in the same batch:
    // 25 rows, no unlabelled node, and one projection call per node.
    assert_eq!(report.parsed.len(), 2);
    assert_eq!(report.labels, 25, "unexpected: {report:?}");
    assert!(
        report.unlabelled.is_empty(),
        "unexpected: {:?}",
        report.unlabelled
    );
    let facts = seen.borrow();
    assert_eq!(facts.len(), 5, "one projection per node, not per facet");
    for fact in facts.iter() {
        assert_eq!(
            fact.origin(),
            replen_base::replen_graph::Provenance::TreeSitter
        );
        assert_eq!(
            fact.confidence(),
            replen_base::replen_graph::Confidence::Heuristic
        );
        assert_eq!(fact.language(), Some("rust"));
        assert_eq!(
            fact.node()
                .project()
                .map(replen_base::replen_graph::ProjectKey::as_str),
            Some("core")
        );
    }

    let rows = dump_rows(indexer.sink(), "node_labels")?;
    assert_eq!(rows.len(), 25);
    assert!(
        rows.iter().all(|row| row.contains("rule")),
        "a projected label was not recorded as a rule"
    );

    // A second pass over an unchanged tree parses nothing and writes no label:
    // the labels are part of the write, not a walk that runs again.
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let again = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    assert_eq!(again.parsed.len(), 0);
    assert_eq!(again.labels, 0);
    Ok(())
}

#[test]
fn a_reindex_replaces_a_projected_label_when_its_column_changes() -> TestResult {
    let fixture = two_files()?;
    let columns = Columns::default();
    let language = Rc::clone(&columns.language);
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(columns),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    let before = dump_rows(indexer.sink(), "node_labels")?;
    assert!(has(
        &labels_of(&before, "file", "core:src/a.rs"),
        "language/rust"
    ));

    // The double reports the language column as `python` on the next pass. The
    // bytes change but the symbol set does not, so this is an upsert and not a
    // prune: the replacement is what has to remove the old term.
    language.set(Some("python"));
    fixture.write("src/a.rs", "sym a\nsym gone\n// touched\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    assert_eq!(report.parsed.len(), 1);
    assert_eq!(report.labels, 15, "unexpected: {report:?}");

    let rows = dump_rows(indexer.sink(), "node_labels")?;
    for (node_kind, identity) in [
        ("file", "core:src/a.rs"),
        ("symbol", "core:src/a.rs#a"),
        ("symbol", "core:src/a.rs#gone"),
    ] {
        let names = labels_of(&rows, node_kind, identity);
        assert!(
            has(&names, "language/python"),
            "`{identity}` kept no new language label: {names:?}"
        );
        assert!(
            !has(&names, "language/rust"),
            "`{identity}` kept its old language label: {names:?}"
        );
    }

    // The file the pass did not touch keeps its own column value: the scope is
    // the nodes in the batch, not the workspace.
    assert!(has(
        &labels_of(&rows, "file", "core:src/b.rs"),
        "language/rust"
    ));
    assert_eq!(rows.len(), 25);
    Ok(())
}

#[test]
fn a_retired_projected_term_is_removed_on_the_next_pass() -> TestResult {
    let fixture = two_files()?;
    let columns = Columns::default();
    let language = Rc::clone(&columns.language);
    let retired = Rc::clone(&columns.retired);
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(columns),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    let before = dump_rows(indexer.sink(), "node_labels")?;
    assert!(has(
        &labels_of(&before, "file", "core:src/a.rs"),
        "language/rust"
    ));

    // `.replen/labels.toml` drops the term between the two passes. It is no longer
    // in the vocabulary and the projection stops writing it, and the column now
    // says `python`. The old name is therefore absent from the exact scope; only
    // the projection's `language/` facet prefix can name the row it left.
    retired.borrow_mut().push("language/rust");
    language.set(Some("python"));
    fixture.write("src/a.rs", "sym a\nsym gone\n// touched\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    assert_eq!(report.parsed.len(), 1);
    assert!(
        report.unlabelled.is_empty(),
        "unexpected: {:?}",
        report.unlabelled
    );

    let rows = dump_rows(indexer.sink(), "node_labels")?;
    for (node_kind, identity) in [
        ("file", "core:src/a.rs"),
        ("symbol", "core:src/a.rs#a"),
        ("symbol", "core:src/a.rs#gone"),
    ] {
        let names = labels_of(&rows, node_kind, identity);
        assert!(
            has(&names, "language/python"),
            "`{identity}` kept no new language label: {names:?}"
        );
        assert!(
            !has(&names, "language/rust"),
            "`{identity}` kept the retired term: {names:?}"
        );
    }

    // The term row is the registry's, not the node's: the attachment is gone and
    // the vocabulary still holds the word, so `labels` keeps it for the next
    // node a curator gives it to. The file the pass did not touch keeps its own
    // attachment.
    let labels = dump_rows(indexer.sink(), "labels")?;
    assert!(
        labels
            .iter()
            .any(|row| row.starts_with("language/rust\u{1f}")),
        "the retired term's own row was deleted: {labels:?}"
    );
    assert!(has(
        &labels_of(&rows, "file", "core:src/b.rs"),
        "language/rust"
    ));
    assert_eq!(rows.len(), 25);
    Ok(())
}

#[test]
fn a_fully_retired_facet_leaves_no_labels_behind() -> TestResult {
    let fixture = two_files()?;
    let columns = Columns::default();
    let retired_facets = Rc::clone(&columns.retired_facets);
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(columns),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;

    // A human's term on the same file. It is not the projection's, so no
    // replacement may remove it: the facet scope is the projection's own.
    let file = replen_base::replen_graph::NodeRef::File {
        project: replen_base::replen_graph::ProjectKey::parse("core")?,
        path: String::from("src/a.rs"),
    };
    let mut human = replen_base::replen_graph::Snapshot::new();
    human.label(replen_base::replen_graph::LabelSpec::new(
        "audience/operator",
        Some(String::from("assigned by a person")),
    )?);
    human.node_label(replen_base::replen_graph::NodeLabelSpec::new(
        file,
        "audience/operator",
        replen_base::replen_graph::LabelOrigin::Human,
    ));
    indexer.sink_mut().write(&human)?;

    // `.replen/labels.toml` retires the last term of `language` between the two
    // passes: the vocabulary names no `language/*` term and the projection
    // writes none. No name in the exact scope covers the facet, so only the
    // facet the projection still declares can name the rows the first pass left.
    retired_facets.borrow_mut().push(String::from("language"));
    fixture.write("src/a.rs", "sym a\nsym gone\n// touched\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    assert_eq!(report.parsed.len(), 1);
    assert_eq!(report.labels, 12, "four facets per node: {report:?}");
    assert!(
        report.unlabelled.is_empty(),
        "unexpected: {:?}",
        report.unlabelled
    );

    let rows = dump_rows(indexer.sink(), "node_labels")?;
    let file_labels = labels_of(&rows, "file", "core:src/a.rs");
    assert!(
        !has(&file_labels, "language/rust"),
        "the retired facet left its rows behind: {file_labels:?}"
    );
    for kept in [
        "kind/file",
        "project/core",
        "origin/tree-sitter",
        "confidence/heuristic",
        "audience/operator",
    ] {
        assert!(
            has(&file_labels, kept),
            "the replacement dropped `{kept}`: {file_labels:?}"
        );
    }
    for identity in ["core:src/a.rs#a", "core:src/a.rs#gone"] {
        let names = labels_of(&rows, "symbol", identity);
        assert!(
            !has(&names, "language/rust"),
            "`{identity}` kept the retired facet's row: {names:?}"
        );
        assert_eq!(
            names.len(),
            4,
            "`{identity}` lost a facet that did not retire: {names:?}"
        );
    }

    // The file outside the batch keeps its own language label and the retired
    // term's own row stays the registry's: only the attachments moved.
    assert!(has(
        &labels_of(&rows, "file", "core:src/b.rs"),
        "language/rust"
    ));
    assert_eq!(rows.len(), 23, "unexpected: {rows:?}");
    Ok(())
}

#[test]
fn a_refused_projection_is_reported_and_leaves_no_stale_label() -> TestResult {
    let fixture = two_files()?;
    let columns = Columns::default();
    let refuse = Rc::clone(&columns.refuse);
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(columns),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    assert_eq!(dump_rows(indexer.sink(), "node_labels")?.len(), 25);

    // The double refuses the file node the way the registry refuses an
    // undeclared language. The file must still be written, the symbols around
    // it still labelled, and the refusal must be named on the report.
    refuse.borrow_mut().replace(String::from("core:src/a.rs"));
    fixture.write("src/a.rs", "sym a\nsym gone\n// touched\n")?;
    let batch = WorkBatch::from_units([WorkUnit::Touched(Fixture::key("src/a.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    assert_eq!(report.parsed.len(), 1);
    assert_eq!(report.labels, 10, "only the two symbols were labelled");
    assert_eq!(report.unlabelled.len(), 1, "unexpected: {report:?}");
    let line = &report.unlabelled[0];
    assert!(line.contains("core:src/a.rs"), "{line}");
    assert!(line.contains("language/typescript"), "{line}");

    // The refused node's previous projected labels were cleared: a label that
    // claims a column value the row still holds is worse than no label.
    let rows = dump_rows(indexer.sink(), "node_labels")?;
    assert_eq!(labels_of(&rows, "file", "core:src/a.rs").len(), 0);
    assert_eq!(labels_of(&rows, "symbol", "core:src/a.rs#a").len(), 5);
    assert_eq!(rows.len(), 20);
    Ok(())
}

#[test]
fn a_pruned_file_takes_its_labels_with_it() -> TestResult {
    let fixture = two_files()?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        common::sink()?,
        Box::new(Lines::new("lines-1")),
        Box::new(Columns::default()),
        settings(),
    );
    let mut progress = Silent;
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut progress)?;
    assert_eq!(dump_rows(indexer.sink(), "node_labels")?.len(), 25);

    fixture.remove("src/b.rs")?;
    let batch = WorkBatch::from_units([WorkUnit::Deleted(Fixture::key("src/b.rs")?)]);
    let report = indexer.apply(batch, &Cancel::new(), &mut progress)?;
    assert_eq!(report.pruned.len(), 1);

    // b.rs and its one symbol are gone, so their ten labels are gone: a label on
    // a row id that no longer exists would attach to whatever reuses it.
    let rows = dump_rows(indexer.sink(), "node_labels")?;
    assert_eq!(rows.len(), 15, "unexpected: {rows:?}");
    assert!(
        rows.iter().all(|row| !row.contains("src/b.rs")),
        "a pruned node kept a label: {rows:?}"
    );
    Ok(())
}
