//! Test selection: the four result classes, the inverse and the two caps.
//!
//! The fixture is a small synthetic project with one function reached four
//! ways - a direct call, a macro, a re-export and a fixture - the ordinary
//! transitive case through a helper, a test that reaches nothing, and a test
//! that reaches the function only through a dispatch table. The last one is the
//! point: a static walk cannot follow it, so it must be named as `unknown`
//! rather than omitted from the answer.

pub mod common;

use std::collections::BTreeSet;
use std::error::Error;

use common::TempDir;
use replen_base::replen_graph::tests::{
    BlindSpotKind, CLAIM, CutReason, DEFAULT_DEPTH, MAX_TESTS, Runner, TestQuery, symbols_of,
    tests_for_paths, tests_of,
};
use replen_base::replen_graph::{
    Edge, EdgeKind, EdgeSource, FileSpec, Graph, GraphError, ProjectKey, ProjectSpec, Provenance,
    Range, Snapshot, SymbolDraft, SymbolKind, SymbolRef, Visibility, local_key,
};

const PROJECT: &str = "synth";
const LIB: &str = "src/lib.rs";
const STORE: &str = "src/store.rs";
const TESTS: &str = "tests/selection.rs";
const MORE_TESTS: &str = "tests/helper.rs";

/// The commit the fixture index was built from.
const INDEXED_AT: &str = "1111111111111111111111111111111111111111";

struct Fixture {
    dir: TempDir,
    parse: SymbolRef,
    save: SymbolRef,
    table: SymbolRef,
    direct_test: SymbolRef,
    helper_test: SymbolRef,
    nothing_test: SymbolRef,
}

/// One fixture symbol, by its qualified part.
fn symbol(
    batch: &mut Snapshot,
    project: &ProjectKey,
    key: &str,
    human: &str,
    kind: SymbolKind,
    path: &str,
    line: u32,
) -> Result<SymbolRef, Box<dyn Error>> {
    Ok(batch.symbol(SymbolDraft::new(
        project,
        local_key(path, key),
        human,
        kind,
        path,
        Range::new(line, 0, line + 2, 1)?,
    )?)?)
}

/// The four non-test symbols: the function under test, the table, a method and
/// the helper the transitive test goes through.
fn code_symbols(
    project: &ProjectKey,
    batch: &mut Snapshot,
) -> Result<(SymbolRef, SymbolRef, SymbolRef, SymbolRef), Box<dyn Error>> {
    let parse = symbol(
        batch,
        project,
        "parse",
        "parse",
        SymbolKind::Function,
        LIB,
        1,
    )?;
    let table = symbol(
        batch,
        project,
        "DISPATCH",
        "DISPATCH",
        SymbolKind::Variable,
        LIB,
        8,
    )?;
    let save = symbol(
        batch,
        project,
        "Store::save",
        "Store::save",
        SymbolKind::Method,
        STORE,
        1,
    )?;
    let helper = symbol(
        batch,
        project,
        "helper",
        "helper",
        SymbolKind::Function,
        LIB,
        14,
    )?;
    Ok((parse, table, save, helper))
}

/// The eight tests, one per edge kind and one that reaches nothing.
fn test_symbols(
    project: &ProjectKey,
    batch: &mut Snapshot,
) -> Result<[SymbolRef; 8], Box<dyn Error>> {
    let direct_test = symbol(
        batch,
        project,
        "parse_reads",
        "parse_reads",
        SymbolKind::Test,
        TESTS,
        1,
    )?;
    let macro_test = symbol(
        batch,
        project,
        "parse_via_macro",
        "parse_via_macro",
        SymbolKind::Test,
        TESTS,
        5,
    )?;
    let reexport_test = symbol(
        batch,
        project,
        "parse_via_reexport",
        "parse_via_reexport",
        SymbolKind::Test,
        TESTS,
        9,
    )?;
    let fixture_test = symbol(
        batch,
        project,
        "parse_via_fixture",
        "parse_via_fixture",
        SymbolKind::Test,
        TESTS,
        13,
    )?;
    let helper_test = symbol(
        batch,
        project,
        "parse_through_helper",
        "parse_through_helper",
        SymbolKind::Test,
        TESTS,
        17,
    )?;
    let dynamic_test = symbol(
        batch,
        project,
        "parse_via_dispatch",
        "parse_via_dispatch",
        SymbolKind::Test,
        TESTS,
        21,
    )?;
    let nothing_test = symbol(
        batch,
        project,
        "spawns_the_binary",
        "spawns_the_binary",
        SymbolKind::Test,
        TESTS,
        25,
    )?;
    let save_test = symbol(
        batch,
        project,
        "save_writes",
        "save_writes",
        SymbolKind::Test,
        MORE_TESTS,
        1,
    )?;
    Ok([
        direct_test,
        macro_test,
        reexport_test,
        fixture_test,
        helper_test,
        dynamic_test,
        nothing_test,
        save_test,
    ])
}

/// Every symbol the fixture's edges join.
struct Symbols {
    parse: SymbolRef,
    save: SymbolRef,
    table: SymbolRef,
    helper: SymbolRef,
    direct_test: SymbolRef,
    macro_test: SymbolRef,
    reexport_test: SymbolRef,
    fixture_test: SymbolRef,
    helper_test: SymbolRef,
    dynamic_test: SymbolRef,
    nothing_test: SymbolRef,
    save_test: SymbolRef,
}

/// The fixture's symbols, in one batch.
fn fixture_symbols(project: &ProjectKey, batch: &mut Snapshot) -> Result<Symbols, Box<dyn Error>> {
    let (parse, table, save, helper) = code_symbols(project, batch)?;
    let [
        direct_test,
        macro_test,
        reexport_test,
        fixture_test,
        helper_test,
        dynamic_test,
        nothing_test,
        save_test,
    ] = test_symbols(project, batch)?;
    Ok(Symbols {
        parse,
        save,
        table,
        helper,
        direct_test,
        macro_test,
        reexport_test,
        fixture_test,
        helper_test,
        dynamic_test,
        nothing_test,
        save_test,
    })
}

/// The fixture's edges.
fn fixture_edges(symbols: &Symbols, batch: &mut Snapshot) {
    let call = |from: &SymbolRef, to: &SymbolRef, kind: EdgeKind, confidence: EdgeSource| {
        Edge::new(from.clone(), to.clone(), kind, confidence)
    };
    let resolved = || EdgeSource::resolved(Provenance::Resolver);
    let heuristic = || EdgeSource::heuristic(Provenance::TreeSitter);

    batch.edge(call(
        &symbols.direct_test,
        &symbols.parse,
        EdgeKind::Calls,
        resolved(),
    ));
    batch.edge(call(
        &symbols.macro_test,
        &symbols.parse,
        EdgeKind::Macro,
        heuristic(),
    ));
    batch.edge(call(
        &symbols.reexport_test,
        &symbols.parse,
        EdgeKind::Reexports,
        resolved(),
    ));
    batch.edge(call(
        &symbols.fixture_test,
        &symbols.parse,
        EdgeKind::Fixture,
        resolved(),
    ));
    batch.edge(call(
        &symbols.helper_test,
        &symbols.helper,
        EdgeKind::Calls,
        resolved(),
    ));
    batch.edge(call(
        &symbols.helper,
        &symbols.parse,
        EdgeKind::Calls,
        resolved(),
    ));
    batch.edge(call(
        &symbols.save_test,
        &symbols.save,
        EdgeKind::Calls,
        resolved(),
    ));
    // The dispatch table holds `parse` and the test reads the table. The path
    // from the test to `parse` exists in the source and not in the graph.
    batch.edge(call(
        &symbols.table,
        &symbols.parse,
        EdgeKind::References,
        heuristic(),
    ));
    batch.edge(call(
        &symbols.dynamic_test,
        &symbols.table,
        EdgeKind::Reads,
        resolved(),
    ));
    // `nothing_test` has no outgoing edge at all: it spawns a binary.
}

fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let dir = TempDir::new("replen-graph-tests-of")?;
    let project = ProjectKey::parse(PROJECT)?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(
        project.clone(),
        "Synthetic",
        "crates/synth",
    )?);
    for path in [LIB, STORE, TESTS, MORE_TESTS] {
        batch.file(FileSpec::new(&project, path, "rust", "hash")?);
    }

    let symbols = fixture_symbols(&project, &mut batch)?;
    fixture_edges(&symbols, &mut batch);

    let mut graph = Graph::open_in(dir.path())?;
    graph.write(&batch)?;
    graph.record_commit(INDEXED_AT, 1_700_000_000_000)?;
    drop(graph);
    Ok(Fixture {
        dir,
        parse: symbols.parse,
        save: symbols.save,
        table: symbols.table,
        direct_test: symbols.direct_test,
        helper_test: symbols.helper_test,
        nothing_test: symbols.nothing_test,
    })
}

fn names(rows: &[replen_base::replen_graph::tests::TestRow]) -> BTreeSet<String> {
    rows.iter().map(|row| row.test.name.clone()).collect()
}

fn unattributed(rows: &[replen_base::replen_graph::tests::TestRef]) -> BTreeSet<String> {
    rows.iter().map(|row| row.name.clone()).collect()
}

fn blind_spots(
    selection: &replen_base::replen_graph::tests::TestSelection,
    kind: BlindSpotKind,
) -> Vec<String> {
    selection
        .unknown
        .iter()
        .filter(|spot| spot.kind == kind)
        .map(|spot| {
            spot.subject
                .clone()
                .unwrap_or_else(|| String::from("<all>"))
        })
        .collect()
}

/// The first line of a numbered fixture row, checked against `u32`.
fn fixture_line(index: usize) -> Result<u32, Box<dyn Error>> {
    Ok(u32::try_from(index)?)
}

#[test]
fn a_fixture_line_past_u32_is_refused() {
    // The cap fixtures stop at MAX_DIFF_TESTS + 5, so their lines fit
    // easily; the checked conversion is there so a fixture that outgrew
    // `u32` would fail loudly instead of wrapping. This is its Err arm. A
    // 32-bit target has no usize past u32::MAX, so the value cannot exist
    // there and the check is only meaningful on 64-bit.
    assert!(fixture_line(1).is_ok());
    if usize::BITS > u32::BITS {
        assert!(fixture_line(usize::MAX).is_err());
    }
}

#[test]
fn the_four_reaches_are_direct_and_the_helper_is_transitive() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let selection = tests_of(
        fixture.dir.path(),
        &TestQuery::new(vec![fixture.parse.clone()]),
    )?;
    let direct = names(&selection.direct);
    assert!(direct.contains("parse_reads"), "{direct:?}");
    assert!(direct.contains("parse_via_macro"), "{direct:?}");
    assert!(direct.contains("parse_via_reexport"), "{direct:?}");
    assert!(direct.contains("parse_via_fixture"), "{direct:?}");
    assert_eq!(selection.depth, DEFAULT_DEPTH);
    let transitive = names(&selection.transitive);
    assert_eq!(
        transitive,
        BTreeSet::from([String::from("parse_through_helper")])
    );
    let row = selection
        .transitive
        .iter()
        .find(|row| row.test.name == "parse_through_helper")
        .ok_or("the transitive row is there")?;
    assert_eq!(row.hops, 2);
    assert_eq!(row.via, EdgeKind::Calls);
    assert_eq!(row.test.runner, Runner::Cargo);
    let macro_row = selection
        .direct
        .iter()
        .find(|row| row.test.name == "parse_via_macro")
        .ok_or("the macro row is there")?;
    assert_eq!(macro_row.via, EdgeKind::Macro);
    assert_eq!(macro_row.hops, 1);
    Ok(())
}

#[test]
fn the_default_is_bounded_and_the_depth_knob_is_one_number() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let one = tests_of(
        fixture.dir.path(),
        &TestQuery::new(vec![fixture.parse.clone()]).at_depth(1),
    )?;
    assert!(
        !names(&one.transitive).contains("parse_through_helper"),
        "one hop cannot reach a two-hop test"
    );
    let deep = tests_of(
        fixture.dir.path(),
        &TestQuery::new(vec![fixture.parse.clone()]).at_depth(9),
    )?;
    assert_eq!(deep.depth, replen_base::replen_graph::tests::MAX_DEPTH);
    assert!(
        deep.clamped,
        "a depth past the bound is clamped and said so"
    );
    Ok(())
}

#[test]
fn a_test_that_reaches_nothing_always_runs() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    for symbol in [&fixture.parse, &fixture.save] {
        let selection = tests_of(fixture.dir.path(), &TestQuery::new(vec![symbol.clone()]))?;
        assert!(
            unattributed(&selection.unattributed).contains("spawns_the_binary"),
            "an unattributed test is in every answer: {:?}",
            selection.unattributed
        );
    }
    let selection = tests_of(
        fixture.dir.path(),
        &TestQuery::new(vec![fixture.parse.clone()]),
    )?;
    assert_eq!(selection.suite, 8, "seven attributed and one not");
    Ok(())
}

#[test]
fn a_dynamic_call_the_graph_cannot_see_is_unknown_not_absent() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let selection = tests_of(
        fixture.dir.path(),
        &TestQuery::new(vec![fixture.parse.clone()]),
    )?;
    assert!(
        !names(&selection.direct).contains("parse_via_dispatch"),
        "a reference is not a call, so the test is not claimed"
    );
    assert!(
        !names(&selection.transitive).contains("parse_via_dispatch"),
        "the dispatch test must not be claimed transitively either"
    );
    // The evidence artifact records the four classes the fixture produces.
    println!(
        "A6.23 fixture: direct={:?} transitive={:?} unattributed={:?} unknown={:?}",
        names(&selection.direct),
        names(&selection.transitive),
        unattributed(&selection.unattributed),
        selection
            .unknown
            .iter()
            .map(|spot| spot.kind.tag())
            .collect::<Vec<_>>()
    );
    let subjects = blind_spots(&selection, BlindSpotKind::DispatchTable);
    assert!(
        subjects.contains(&format!("symbol:{}", fixture.table)),
        "the table that holds `parse` is named: {subjects:?}"
    );
    assert!(
        selection.unknown.iter().any(|spot| {
            spot.kind == BlindSpotKind::DispatchTable
                && spot.detail.contains("parse")
                && spot.subject.as_deref() == Some(&format!("symbol:{}", fixture.table))
        }),
        "the blind spot names the reference: {:?}",
        selection.unknown
    );
    Ok(())
}

#[test]
fn every_answer_names_the_seven_blind_spots_and_the_gate_rule() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let selection = tests_of(
        fixture.dir.path(),
        &TestQuery::new(vec![fixture.parse.clone()]),
    )?;
    for kind in BlindSpotKind::ALWAYS {
        assert!(
            selection
                .unknown
                .iter()
                .any(|spot| spot.kind == *kind && spot.subject.is_none()),
            "the answer names `{kind}` as a blind spot that always applies"
        );
    }
    assert_eq!(selection.claim, CLAIM);
    assert!(CLAIM.contains("merge gate"));
    Ok(())
}

#[test]
fn a_stale_graph_is_refused_and_an_unrecorded_one_is_unknown() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let fresh = TestQuery::new(vec![fixture.parse.clone()]).at_head(INDEXED_AT);
    let selection = tests_of(fixture.dir.path(), &fresh)?;
    assert_eq!(selection.graph_commit.as_deref(), Some(INDEXED_AT));
    assert_eq!(selection.indexed_at_ms, Some(1_700_000_000_000));
    assert!(selection.age_ms.is_some());

    let stale = TestQuery::new(vec![fixture.parse.clone()]).at_head("2222");
    assert!(matches!(
        tests_of(fixture.dir.path(), &stale),
        Err(GraphError::StaleGraph { .. })
    ));

    // A graph whose indexer never stamped a commit is not known stale: it is
    // unknown, and the answer says so rather than refusing.
    let dir = TempDir::new("replen-graph-tests-unrecorded")?;
    let project = ProjectKey::parse(PROJECT)?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(
        project.clone(),
        "Synthetic",
        "crates/synth",
    )?);
    batch.file(FileSpec::new(&project, LIB, "rust", "hash")?);
    let parse = batch.symbol(SymbolDraft::new(
        &project,
        local_key(LIB, "parse"),
        "parse",
        SymbolKind::Function,
        LIB,
        Range::new(1, 0, 2, 1)?,
    )?)?;
    let mut graph = Graph::open_in(dir.path())?;
    graph.write(&batch)?;
    drop(graph);
    let answer = tests_of(dir.path(), &TestQuery::new(vec![parse]))?;
    assert!(
        blind_spots(&answer, BlindSpotKind::NoCommit).contains(&String::from("<all>")),
        "{:?}",
        answer.unknown
    );
    assert_eq!(answer.graph_commit, None);
    Ok(())
}

#[test]
fn the_row_cap_is_named_and_no_limit_warns_when_it_is_the_suite() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("replen-graph-tests-cap")?;
    let project = ProjectKey::parse(PROJECT)?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(
        project.clone(),
        "Synthetic",
        "crates/synth",
    )?);
    batch.file(FileSpec::new(&project, LIB, "rust", "hash")?);
    batch.file(FileSpec::new(&project, TESTS, "rust", "hash")?);
    let target = batch.symbol(SymbolDraft::new(
        &project,
        local_key(LIB, "parse"),
        "parse",
        SymbolKind::Function,
        LIB,
        Range::new(1, 0, 2, 1)?,
    )?)?;
    for index in 0..(MAX_TESTS + 5) {
        let test = batch.symbol(SymbolDraft::new(
            &project,
            local_key(TESTS, &format!("t{index}")),
            format!("t{index}"),
            SymbolKind::Test,
            TESTS,
            Range::new(fixture_line(index + 1)?, 0, fixture_line(index + 2)?, 1)?,
        )?)?;
        batch.edge(Edge::new(
            test,
            target.clone(),
            EdgeKind::Calls,
            EdgeSource::resolved(Provenance::Resolver),
        ));
    }
    let mut graph = Graph::open_in(dir.path())?;
    graph.write(&batch)?;
    drop(graph);

    let bounded = tests_of(dir.path(), &TestQuery::new(vec![target.clone()]))?;
    assert_eq!(bounded.direct.len(), MAX_TESTS);
    let cut = bounded.cut.ok_or("the bounded answer names its cut")?;
    assert_eq!(cut.reason, CutReason::RowCap);
    assert_eq!(cut.kept, MAX_TESTS);
    assert_eq!(cut.dropped, 5);
    assert!(bounded.warn.is_none(), "a bounded answer does not warn");

    let unlimited = tests_of(dir.path(), &TestQuery::new(vec![target]).unlimited())?;
    assert_eq!(unlimited.direct.len(), MAX_TESTS + 5);
    let warn = unlimited
        .warn
        .ok_or("no_limit warns when it is the suite")?;
    assert_eq!(warn.suite, MAX_TESTS + 5);
    assert!(warn.message.contains("whole suite"), "{}", warn.message);
    Ok(())
}

#[test]
fn the_diff_caps_with_its_own_named_cut() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("replen-graph-tests-diff-cap")?;
    let project = ProjectKey::parse(PROJECT)?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(
        project.clone(),
        "Synthetic",
        "crates/synth",
    )?);
    batch.file(FileSpec::new(&project, LIB, "rust", "hash-lib")?);
    batch.file(FileSpec::new(&project, TESTS, "rust", "hash-tests")?);
    let target = batch.symbol(SymbolDraft::new(
        &project,
        local_key(LIB, "parse"),
        "parse",
        SymbolKind::Function,
        LIB,
        Range::new(1, 0, 2, 1)?,
    )?)?;
    for index in 0..(replen_base::replen_graph::tests::MAX_DIFF_TESTS + 5) {
        let test = batch.symbol(SymbolDraft::new(
            &project,
            local_key(TESTS, &format!("t{index}")),
            format!("t{index}"),
            SymbolKind::Test,
            TESTS,
            Range::new(fixture_line(index + 1)?, 0, fixture_line(index + 2)?, 1)?,
        )?)?;
        batch.edge(Edge::new(
            test,
            target.clone(),
            EdgeKind::Calls,
            EdgeSource::resolved(Provenance::Resolver),
        ));
    }
    // One test with no edge at all: the diff cap must never drop it.
    batch.symbol(SymbolDraft::new(
        &project,
        local_key(TESTS, "spawns"),
        "spawns",
        SymbolKind::Test,
        TESTS,
        Range::new(10_000, 0, 10_001, 1)?,
    )?)?;
    let mut graph = Graph::open_in(dir.path())?;
    graph.write(&batch)?;
    drop(graph);

    let selection = tests_for_paths(dir.path(), &[String::from("crates/synth/src/lib.rs")], None)?;
    let cut = selection.cut.ok_or("the diff answer names its cut")?;
    assert_eq!(cut.reason, CutReason::DiffCap);
    assert_eq!(cut.kept, replen_base::replen_graph::tests::MAX_DIFF_TESTS);
    assert_eq!(cut.dropped, 5);
    assert_eq!(
        selection.direct.len(),
        replen_base::replen_graph::tests::MAX_DIFF_TESTS
    );
    assert!(
        unattributed(&selection.unattributed).contains("spawns"),
        "the cap never drops an unattributed test: {:?}",
        selection.unattributed
    );
    assert!(
        selection
            .cut
            .is_some_and(|cut| cut.reason != CutReason::RowCap),
        "the diff cap, not the single-symbol row cap, is the named cut"
    );
    Ok(())
}

#[test]
fn the_diff_call_unions_two_files_and_always_adds_the_unattributed() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let paths = vec![
        String::from("crates/synth/src/lib.rs"),
        String::from("crates/synth/src/store.rs"),
        String::from("crates/synth/Cargo.toml"),
    ];
    let selection = tests_for_paths(fixture.dir.path(), &paths, Some(INDEXED_AT))?;
    let direct = names(&selection.direct);
    assert!(direct.contains("parse_reads"), "{direct:?}");
    assert!(direct.contains("save_writes"), "{direct:?}");
    assert!(
        unattributed(&selection.unattributed).contains("spawns_the_binary"),
        "unattributed tests are always added to a diff selection"
    );
    let two_file = replen_base::replen_graph::tests::tests_for_paths(
        fixture.dir.path(),
        &[String::from(LIB), String::from(STORE)],
        Some(INDEXED_AT),
    )?;
    assert!(
        names(&two_file.direct).contains("save_writes"),
        "the second file is in the union"
    );
    let subjects = blind_spots(&selection, BlindSpotKind::Unindexed);
    assert!(
        subjects.contains(&String::from("crates/synth/Cargo.toml")),
        "a path the graph does not index is named, not skipped: {subjects:?}"
    );
    assert!(
        selection
            .unknown
            .iter()
            .any(|spot| spot.kind == BlindSpotKind::DataFile && spot.subject.is_none()),
        "the data-file blind spot is named"
    );
    Ok(())
}

#[test]
fn only_a_project_relative_path_names_the_same_file_twice() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let relative = tests_for_paths(fixture.dir.path(), &[String::from(LIB)], None)?;
    let rooted = tests_for_paths(
        fixture.dir.path(),
        &[String::from("crates/synth/src/lib.rs")],
        None,
    )?;
    assert_eq!(names(&relative.direct), names(&rooted.direct));
    Ok(())
}

#[test]
fn the_inverse_reads_the_same_edges_backwards() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let reach = symbols_of(
        fixture.dir.path(),
        &fixture.direct_test,
        DEFAULT_DEPTH,
        None,
    )?;
    assert!(!reach.unattributed);
    assert!(
        reach
            .reached
            .iter()
            .any(|row| row.symbol == fixture.parse && row.hops == 1 && row.via == EdgeKind::Calls),
        "{:?}",
        reach.reached
    );
    let deep = symbols_of(
        fixture.dir.path(),
        &fixture.helper_test,
        DEFAULT_DEPTH,
        None,
    )?;
    assert!(
        deep.reached
            .iter()
            .any(|row| row.symbol == fixture.parse && row.hops == 2),
        "a test reaches what its helper calls: {:?}",
        deep.reached
    );
    let nothing = symbols_of(
        fixture.dir.path(),
        &fixture.nothing_test,
        DEFAULT_DEPTH,
        None,
    )?;
    assert_eq!(nothing.reached, Vec::new());
    assert!(
        nothing.unattributed,
        "a test that reaches nothing always runs"
    );
    assert!(matches!(
        symbols_of(fixture.dir.path(), &fixture.parse, DEFAULT_DEPTH, None),
        Err(GraphError::NotATest { .. })
    ));
    Ok(())
}

#[test]
fn the_inverse_refuses_a_graph_from_another_commit() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    // The fixture index was stamped INDEXED_AT. Naming a tree at another
    // commit is refused rather than answered from the other tree's rows, and
    // naming the recorded commit answers - one freshness rule, both walks.
    let elsewhere = "2222222222222222222222222222222222222222";
    let refused = symbols_of(
        fixture.dir.path(),
        &fixture.direct_test,
        DEFAULT_DEPTH,
        Some(elsewhere),
    );
    let Err(error) = refused else {
        return Err(format!("a stale graph must refuse, got {refused:?}").into());
    };
    assert!(
        matches!(
            &error,
            GraphError::StaleGraph { indexed, head }
                if indexed == INDEXED_AT && head == elsewhere
        ),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("rebuild the index"),
        "the refusal names the fix: {error}"
    );
    let fresh = symbols_of(
        fixture.dir.path(),
        &fixture.direct_test,
        DEFAULT_DEPTH,
        Some(INDEXED_AT),
    )?;
    assert!(
        fresh.reached.iter().any(|row| row.symbol == fixture.parse),
        "a graph at the caller's commit still answers: {:?}",
        fresh.reached
    );
    Ok(())
}

/// Copy the fixture to a stable path, for the evidence artifact's live run.
///
/// Ignored by default: it writes outside the test's own directory and a test
/// suite must not need `REPLEN_A623_FIXTURE` to pass. The artifact runs it with the
/// variable set, then drives `replen tests` over the graph it wrote.
#[test]
#[ignore = "writes the fixture to REPLEN_A623_FIXTURE for the evidence run"]
fn evidence_writes_the_fixture() -> Result<(), Box<dyn Error>> {
    let Some(destination) = std::env::var_os("REPLEN_A623_FIXTURE") else {
        return Ok(());
    };
    let fixture = fixture()?;
    copy_tree(fixture.dir.path(), &std::path::PathBuf::from(destination))?;
    Ok(())
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[test]
fn the_selection_is_deterministic_apart_from_its_age() -> Result<(), Box<dyn Error>> {
    let fixture = fixture()?;
    let query = TestQuery::new(vec![fixture.parse.clone(), fixture.save.clone()]);
    let mut first = tests_of(fixture.dir.path(), &query)?;
    let mut second = tests_of(fixture.dir.path(), &query)?;
    first.age_ms = None;
    second.age_ms = None;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn a_selected_type_reaches_the_tests_of_its_members() -> Result<(), Box<dyn Error>> {
    // A container is expanded into its members before the walk: a change to a
    // type is seen by the tests that call its methods, and the method's test
    // row is what names them.
    let fixture = fixture()?;
    let project = ProjectKey::parse(PROJECT)?;
    let store = SymbolRef::new(&project, local_key(STORE, "Store"))?;
    let method = SymbolRef::new(&project, local_key(STORE, "Store::save"))?;
    let mut batch = Snapshot::new();
    batch.file(FileSpec::new(&project, STORE, "rust", "hash-store")?);
    let container = batch.symbol(SymbolDraft::new(
        &project,
        local_key(STORE, "Store"),
        "Store",
        SymbolKind::Type,
        STORE,
        Range::new(1, 0, 4, 1)?,
    )?)?;
    batch.symbol(
        SymbolDraft::new(
            &project,
            local_key(STORE, "Store::save"),
            "Store::save",
            SymbolKind::Method,
            STORE,
            Range::new(2, 0, 3, 1)?,
        )?
        .in_container(container),
    )?;
    let test = SymbolRef::new(&project, local_key(MORE_TESTS, "container_sees_save"))?;
    batch.file(FileSpec::new(&project, MORE_TESTS, "rust", "hash-tests")?);
    batch.symbol(
        SymbolDraft::new(
            &project,
            local_key(MORE_TESTS, "container_sees_save"),
            "container_sees_save",
            SymbolKind::Test,
            MORE_TESTS,
            Range::new(1, 0, 2, 1)?,
        )?
        .with_visibility(Visibility::Private),
    )?;
    batch.edge(Edge::new(
        test,
        method,
        EdgeKind::Calls,
        EdgeSource::resolved(Provenance::Resolver),
    ));
    let mut graph = Graph::open_in(fixture.dir.path())?;
    graph.write(&batch)?;
    drop(graph);
    let selection = tests_of(fixture.dir.path(), &TestQuery::new(vec![store]))?;
    assert!(
        names(&selection.direct).contains("container_sees_save"),
        "the container's member carries the test: {:?}",
        selection.direct
    );
    Ok(())
}
