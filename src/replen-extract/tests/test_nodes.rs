//! The rows `tests_of` reads, as the extractor produces them.
//!
//! # What this proves, and where the loop lives
//!
//! `replen-graph::tests` answers with four kinds of row - direct, transitive,
//! unattributed and unknown - and three facts about the file: the suite size,
//! the commit the index recorded and the age. This test builds a real workspace
//! under the approved temporary directory, writes the extractor's rows into the
//! graph that workspace keeps under the marker at `index/graph.db`, stamps the commit the
//! a full index pass does, and then asks the reader. It is the producer half of
//! the pair: `replen-index`'s own tests prove the pass rewrites the same rows and
//! stamps the same commit, and neither crate can depend on the other (the census
//! fixes both dependency sets), so the seam between them is a test on each side.
//!
//! # The fixture is a workspace, not a mock
//!
//! The four files are copied from `tests/fixtures/testnodes/` into a directory
//! outside the checkout and indexed at their workspace-relative paths. The
//! fixture is never compiled: what is under test is what the extractor reads,
//! and a fixture that the workspace's own `cargo test` compiled would be a
//! second test suite rather than a shape.
//!
//! # The before graph
//!
//! Half the point of this item is that a graph built by the row shape that
//! existed before it answers `suite=0` and `no_commit`. The report printed here
//! shows that first, from the same fixture, so the difference in the artifact is
//! the marking and the edges rather than a different workspace.

#[path = "common/tests_dir.rs"]
mod tests_dir;

use std::error::Error;
use std::fmt::Write as _;
use std::path::Path;

use replen_base::replen_extract::{Language, extract};
use replen_base::replen_graph::tests::{
    BlindSpotKind, TestQuery, TestSelection, symbols_of, tests_of,
};
use replen_base::replen_graph::{
    EdgeKind, FileSpec, Graph, ProjectKey, ProjectSpec, Range, Snapshot, SymbolDraft, SymbolKind,
    SymbolRef, UNRESOLVED_LIMIT, local_key,
};
use replen_base::replen_testkit::TempDir;

/// The commit a full index pass stamps.
const COMMIT: &str = "3d1f0b6c9a2e4f8d7c5b1a0e9f3d2c4b6a8e0f1d";

/// The clock the stamp carries.
const AT_MS: u64 = 1_764_000_000_000;

/// One fixture file: where it lands, where its bytes are, and its grammar.
struct FixtureFile {
    /// The workspace-relative path the file is indexed under.
    path: &'static str,
    /// The path of the committed fixture, under `tests/`.
    source: &'static str,
    /// The grammar that reads it.
    language: Language,
}

/// The fixture workspace, in the order the reader's rows are expected.
const FILES: &[FixtureFile] = &[
    FixtureFile {
        path: "src/lib.rs",
        source: "fixtures/testnodes/rust/lib.rs",
        language: Language::Rust,
    },
    FixtureFile {
        // The cross-file half of the witness: a definition no test in `lib.rs`
        // can see from its own outline.
        path: "src/other.rs",
        source: "fixtures/testnodes/rust/other.rs",
        language: Language::Rust,
    },
    FixtureFile {
        path: "tests/test_math.py",
        source: "fixtures/testnodes/python/test_math.py",
        language: Language::Python,
    },
    FixtureFile {
        path: "conftest.py",
        source: "fixtures/testnodes/python/conftest.py",
        language: Language::Python,
    },
    FixtureFile {
        path: "web/math.test.ts",
        source: "fixtures/testnodes/typescript/math.test.ts",
        language: Language::TypeScript,
    },
];

/// Copy the committed fixture files into a workspace under the shared root.
///
/// The root is `replen_base::replen_testkit::tempdir`'s - `REPLEN_TEST_TMPDIR`, or `/tmp/opencode`
/// on this host - never the checkout: a fixture inside a git repository
/// inherits its `.git`, and the graph would find a repository where the test
/// means there is none. The guard removes the directory when the test ends and
/// raises if it cannot, so a leaked fixture fails the test that leaked it.
fn workspace() -> Result<TempDir, Box<dyn Error>> {
    let dir = TempDir::new("extract-nodes")?;
    for file in FILES {
        let from = tests_dir::tests_dir().join(file.source);
        let to = dir.join(file.path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&from, &to).map_err(|error| format!("{}: {error}", from.display()))?;
    }
    Ok(dir)
}

/// The project every fixture file belongs to.
fn project() -> Result<ProjectKey, Box<dyn Error>> {
    Ok(ProjectKey::parse("fixture")?)
}

/// Index the workspace: the files, the extractor's rows, and the commit stamp.
///
/// This is the write half of a full pass, in the same order `replen-index` writes
/// it: project, file, definitions, occurrences, edges. The walk and the hash
/// comparison are `replen-index`'s and are proven there; here the question is
/// whether the rows the extractor produces are the rows the reader needs.
fn index(
    root: &Path,
    files: &[FixtureFile],
    commit: &str,
    at_ms: u64,
) -> Result<Graph, Box<dyn Error>> {
    let project = project()?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(project.clone(), "Fixture", ".")?);
    let mut unresolved: Vec<(&str, Vec<(String, String)>)> = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(root.join(file.path))?;
        let outline = extract(file.language, file.path, &text)?;
        let spec = FileSpec::new(
            &project,
            file.path,
            file.language.name(),
            format!("hash-{}", file.path),
        )?;
        let drafts = outline.drafts(&project)?;
        let rows: Vec<(String, String)> = drafts
            .unresolved
            .iter()
            .map(|row| (row.name.clone(), row.from.key().to_owned()))
            .collect();
        unresolved.push((file.path, rows));
        drafts.append_to(&mut batch, &spec);
    }
    let mut graph = Graph::open_in(root)?;
    graph.write(&batch)?;
    // The names no edge could draw, exactly as the indexer records them: the
    // reader names a `cross_file` blind spot from these rows.
    for (path, rows) in unresolved {
        graph.record_unresolved(&project, path, &rows)?;
    }
    graph.record_commit(commit, at_ms)?;
    Ok(graph)
}

/// The row shape before this item: no test mark, containment edges only.
///
/// Written from the same outlines so the "before" answer in the artifact is the
/// same fixture through the old vocabulary, rather than a different workspace.
fn index_before(root: &Path) -> Result<Graph, Box<dyn Error>> {
    let project = project()?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(project.clone(), "Fixture", ".")?);
    for file in FILES {
        let text = std::fs::read_to_string(root.join(file.path))?;
        let outline = extract(file.language, file.path, &text)?;
        let drafts = outline.drafts(&project)?;
        batch.file(FileSpec::new(
            &project,
            file.path,
            file.language.name(),
            format!("hash-{}", file.path),
        )?);
        for symbol in &outline.symbols {
            let mut draft = SymbolDraft::new(
                &project,
                local_key(file.path, &symbol.qualified),
                symbol.qualified.clone(),
                // The old vocabulary had no test kind in use.
                SymbolKind::Function,
                file.path,
                symbol.range,
            )?
            .with_visibility(symbol.visibility);
            if let Some(container) = symbol.container.and_then(|at| outline.symbols.get(at)) {
                draft = draft.in_container(SymbolRef::new(
                    &project,
                    local_key(file.path, &container.qualified),
                )?);
            }
            batch.symbol(draft)?;
        }
        for occurrence in &drafts.occurrences {
            batch.occurrence(occurrence.clone());
        }
        for edge in &drafts.edges {
            if edge.kind() == EdgeKind::Contains {
                batch.edge(edge.clone());
            }
        }
    }
    let mut graph = Graph::open_in(root)?;
    graph.write(&batch)?;
    // No stamp: before this item nothing recorded a commit, so the reader has no
    // fact to compare and answers with the `no_commit` blind spot.
    Ok(graph)
}

fn symbol(path: &str, qualified: &str) -> Result<SymbolRef, Box<dyn Error>> {
    Ok(SymbolRef::new(&project()?, local_key(path, qualified))?)
}

fn select(root: &Path, target: &SymbolRef) -> Result<TestSelection, Box<dyn Error>> {
    Ok(tests_of(root, &TestQuery::new(vec![target.clone()]))?)
}

/// One attributed row, spelled for a report or an assertion.
fn row(row: &replen_base::replen_graph::tests::TestRow) -> String {
    format!(
        "{}#{} runner={} via={} hops={} confidence={}",
        row.test.file,
        row.test.name,
        row.test.runner.tag(),
        row.via.tag(),
        row.hops,
        row.confidence.tag()
    )
}

#[test]
fn a_test_carries_the_runner_its_language_names() -> Result<(), Box<dyn Error>> {
    // The producer's half of the runner contract: the graph stores no runner
    // column, so the language has to answer, and both tiers derive it the same
    // way. The rows in the next test are the graph's half.
    for (language, path, expected) in [
        (
            Language::Rust,
            "src/a.rs",
            replen_base::replen_graph::tests::Runner::Cargo,
        ),
        (
            Language::Python,
            "tests/a.py",
            replen_base::replen_graph::tests::Runner::Pytest,
        ),
        (
            Language::TypeScript,
            "web/a.test.ts",
            replen_base::replen_graph::tests::Runner::Node,
        ),
    ] {
        let outline = extract(language, path, "")?;
        assert_eq!(outline.runner(), expected, "{path}");
    }
    Ok(())
}

#[test]
fn every_edge_kind_reaches_the_reader_and_a_lonely_test_is_unattributed()
-> Result<(), Box<dyn Error>> {
    let scratch = workspace()?;
    let graph = index(scratch.path(), FILES, COMMIT, AT_MS)?;
    drop(graph);

    let root = scratch.path();
    check_calls(root)?;
    check_macro(root)?;
    check_fixture(root)?;
    check_node_case(root)?;
    check_cross_file(root)?;
    check_unattributed(root)?;
    check_conftest(root)
}

/// The call, re-export and binding edges, and the suite size.
fn check_calls(root: &Path) -> Result<(), Box<dyn Error>> {
    // --- a call -----------------------------------------------------------
    let selection = select(root, &symbol("src/lib.rs", "greet")?)?;
    assert_eq!(selection.graph_commit.as_deref(), Some(COMMIT));
    // Six Rust cases, two pytest cases and two Node cases. The `describe` block
    // is not one of them: it is a scope that qualifies `math.through a call`,
    // and counting it would name a body no runner executes as a test.
    assert_eq!(
        selection.suite, 10,
        "every fixture case is a node, no scope is"
    );
    assert_eq!(selection.direct.len(), 3, "{selection:?}");
    let direct: Vec<String> = selection.direct.iter().map(row).collect();
    assert!(
        direct.contains(
            &"src/lib.rs#tests::through_call runner=cargo via=calls hops=1 confidence=heuristic"
                .to_owned()
        ),
        "the call row is missing: {direct:?}"
    );
    assert!(
        direct.contains(
            &"src/lib.rs#tests::through_reexport runner=cargo via=reexports hops=1 \
              confidence=heuristic"
                .to_owned()
        ),
        "the re-export row is missing: {direct:?}"
    );
    assert!(
        direct.contains(
            &"src/lib.rs#tests::through_binding runner=cargo via=binds hops=1 \
              confidence=heuristic"
                .to_owned()
        ),
        "the binding row is missing: {direct:?}"
    );
    Ok(())
}

/// A macro call is its own edge kind, not a function call.
fn check_macro(root: &Path) -> Result<(), Box<dyn Error>> {
    // --- a macro ----------------------------------------------------------
    let selection = select(root, &symbol("src/lib.rs", "twice")?)?;
    assert_eq!(selection.direct.len(), 1, "{selection:?}");
    assert_eq!(
        row(&selection.direct[0]),
        "src/lib.rs#tests::through_macro runner=cargo via=macro hops=1 confidence=heuristic"
    );
    Ok(())
}

/// A fixture reached directly and through the setup it calls.
fn check_fixture(root: &Path) -> Result<(), Box<dyn Error>> {
    // --- a fixture, directly and through the setup it calls ----------------
    let selection = select(root, &symbol("tests/test_math.py", "database")?)?;
    assert_eq!(selection.direct.len(), 1, "{selection:?}");
    assert_eq!(
        row(&selection.direct[0]),
        "tests/test_math.py#test_reads runner=pytest via=fixture hops=1 confidence=heuristic"
    );

    let selection = select(root, &symbol("tests/test_math.py", "open_db")?)?;
    assert_eq!(selection.transitive.len(), 1, "{selection:?}");
    assert_eq!(
        row(&selection.transitive[0]),
        "tests/test_math.py#test_reads runner=pytest via=fixture hops=2 confidence=heuristic"
    );
    Ok(())
}

/// A Node case, whose name is the string beside the callback.
fn check_node_case(root: &Path) -> Result<(), Box<dyn Error>> {
    // --- a Node case ------------------------------------------------------
    let selection = select(root, &symbol("web/math.test.ts", "greet")?)?;
    assert_eq!(selection.direct.len(), 1, "{selection:?}");
    assert_eq!(
        row(&selection.direct[0]),
        "web/math.test.ts#math.through a call runner=node via=calls hops=1 confidence=heuristic"
    );
    Ok(())
}

/// One call in the file and one outside it: the second is a named blind spot.
fn check_cross_file(root: &Path) -> Result<(), Box<dyn Error>> {
    // --- one call in the file, one outside it -----------------------------
    //
    // The witness the reviewer asked for: the same test calls `local`, whose
    // definition is in `lib.rs`, and `external`, whose definition is in
    // `other.rs`. The first is a direct row; the second cannot be an edge, and
    // the answer for that symbol must name the blind spot instead of returning
    // an empty, complete-looking set.
    let local = select(root, &symbol("src/lib.rs", "local")?)?;
    assert_eq!(local.direct.len(), 1, "{local:?}");
    assert_eq!(
        row(&local.direct[0]),
        "src/lib.rs#tests::mixed_in_file_and_cross_file runner=cargo via=calls hops=1 \
         confidence=heuristic"
    );

    let external = select(root, &symbol("src/other.rs", "external")?)?;
    assert!(
        external.direct.is_empty() && external.transitive.is_empty(),
        "no edge exists across the two files: {external:?}"
    );
    let named: Vec<&replen_base::replen_graph::tests::BlindSpot> = external
        .unknown
        .iter()
        .filter(|spot| spot.kind == BlindSpotKind::CrossFile)
        .collect();
    assert_eq!(
        named.len(),
        1,
        "one blind spot for the one name: {external:?}"
    );
    assert_eq!(
        named[0].subject.as_deref(),
        Some("symbol:fixture:src/other.rs#external"),
        "the blind spot names the queried symbol"
    );
    assert!(
        named[0]
            .detail
            .contains("`fixture:src/lib.rs#tests::mixed_in_file_and_cross_file` names `external`"),
        "the blind spot names the project, the writer and the name: {}",
        named[0].detail
    );
    Ok(())
}

/// The test that reaches nothing is a symbol, but unattributed.
fn check_unattributed(root: &Path) -> Result<(), Box<dyn Error>> {
    // --- the test that reaches nothing ------------------------------------
    let selection = select(root, &symbol("src/lib.rs", "greet")?)?;
    let unattributed: Vec<&str> = selection
        .unattributed
        .iter()
        .map(|test| test.name.as_str())
        .collect();
    assert!(
        selection
            .unattributed
            .iter()
            .any(|test| test.name == "tests::reaches_nothing" && test.file == "src/lib.rs"),
        "{unattributed:?}"
    );
    assert!(
        selection
            .unattributed
            .iter()
            .any(|test| test.name == "test_reaches_nothing" && test.file == "tests/test_math.py"),
        "{unattributed:?}"
    );
    assert!(
        selection
            .unattributed
            .iter()
            .any(|test| test.name == "math.reaches nothing" && test.file == "web/math.test.ts"),
        "{unattributed:?}"
    );
    assert!(
        selection
            .unknown
            .iter()
            .all(|spot| spot.kind != BlindSpotKind::NoCommit),
        "a stamped graph must not carry the no_commit blind spot"
    );
    Ok(())
}

/// The conftest fixture's own setup call, and the blind spot it leaves.
fn check_conftest(root: &Path) -> Result<(), Box<dyn Error>> {
    // --- the conftest fixture's own setup call ----------------------------
    let graph = Graph::open_in(root)?;
    let connect = symbol("conftest.py", "connect")?;
    let into = graph.references_to(&connect, EdgeKind::Calls)?;
    assert_eq!(into.len(), 1, "{into:?}");
    assert_eq!(into[0].src, symbol("conftest.py", "database")?);
    // And no test row: the test that would request it is in another file, which
    // is the reader's blind spot rather than an edge the producer invents.
    let selection = select(root, &connect)?;
    assert!(selection.direct.is_empty() && selection.transitive.is_empty());
    assert!(
        selection
            .unknown
            .iter()
            .any(|spot| spot.kind == BlindSpotKind::Fixture),
        "the fixture blind spot is always named"
    );
    Ok(())
}

#[test]
fn a_second_pass_on_an_unchanged_tree_is_the_same_graph() -> Result<(), Box<dyn Error>> {
    let scratch = workspace()?;
    let first = index(scratch.path(), FILES, COMMIT, AT_MS)?;
    let first_fingerprint = first.canonical_fingerprint()?;
    let first_rows = select(scratch.path(), &symbol("src/lib.rs", "greet")?)?;
    drop(first);

    // A second full pass over the same bytes, with a later clock: the rows are
    // the same and the stamp is rewritten, so the row fingerprint must not move.
    let second = index(scratch.path(), FILES, COMMIT, AT_MS + 1_000)?;
    let second_fingerprint = second.canonical_fingerprint()?;
    assert_eq!(first_fingerprint, second_fingerprint);
    let second_rows = select(scratch.path(), &symbol("src/lib.rs", "greet")?)?;
    assert_eq!(first_rows.direct, second_rows.direct);
    assert_eq!(first_rows.transitive, second_rows.transitive);
    assert_eq!(first_rows.unattributed, second_rows.unattributed);
    assert_eq!(first_rows.suite, second_rows.suite);
    assert_eq!(first_rows.graph_commit, second_rows.graph_commit);
    Ok(())
}

/// A file under the workspace root, for a fixture generated in the test.
fn write(root: &Path, path: &str, text: &str) -> Result<(), Box<dyn Error>> {
    let to = root.join(path);
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&to, text)?;
    Ok(())
}

#[test]
fn symbols_of_keeps_the_project_of_an_unresolved_name() -> Result<(), Box<dyn Error>> {
    let scratch = workspace()?;
    let mut graph = index(scratch.path(), FILES, COMMIT, AT_MS)?;
    // A second project repeats the writer key the fixture's Rust test uses. A
    // key is project-local, so a comparison on it alone would name project B's
    // unresolved `external` for project A's test.
    let other = ProjectKey::parse("other")?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(other.clone(), "Other", "other")?);
    batch.file(FileSpec::new(&other, "src/lib.rs", "rust", "hash-other")?);
    batch.symbol(SymbolDraft::new(
        &other,
        local_key("src/lib.rs", "tests::through_call"),
        "tests::through_call",
        SymbolKind::Test,
        "src/lib.rs",
        Range::point(1, 0),
    )?)?;
    graph.write(&batch)?;
    graph.record_unresolved(
        &other,
        "src/lib.rs",
        &[(
            "external".to_owned(),
            "src/lib.rs#tests::through_call".to_owned(),
        )],
    )?;

    let fixture_test = symbol("src/lib.rs", "tests::through_call")?;
    let a = symbols_of(scratch.path(), &fixture_test, 2, None)?;
    assert!(
        a.unknown
            .iter()
            .all(|spot| !spot.detail.contains("names `external`")),
        "project A must not carry project B's name: {a:?}"
    );

    let other_test = SymbolRef::new(&other, local_key("src/lib.rs", "tests::through_call"))?;
    let b = symbols_of(scratch.path(), &other_test, 2, None)?;
    println!("== two-project witness");
    println!(
        "fixture test cross_file={}",
        a.unknown
            .iter()
            .filter(|spot| spot.kind == BlindSpotKind::CrossFile)
            .count()
    );
    for spot in b
        .unknown
        .iter()
        .filter(|spot| spot.kind == BlindSpotKind::CrossFile)
    {
        println!("other test: {}", spot.detail);
    }
    assert!(
        b.unknown.iter().any(|spot| {
            spot.kind == BlindSpotKind::CrossFile
                && spot
                    .detail
                    .contains("this test names `external`, which is not a definition")
        }),
        "project B's own test carries the name: {b:?}"
    );
    Ok(())
}

#[test]
fn a_capped_file_answers_unknown_with_the_truncation_blind_spot() -> Result<(), Box<dyn Error>> {
    let scratch = TempDir::new("extract-truncated")?;
    // One more name than the graph keeps, so the last one is dropped.
    let dropped = UNRESOLVED_LIMIT + 3;
    let mut many = String::from(
        "pub fn entry() -> u64 {\n    0\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn many() {\n        entry();\n",
    );
    for at in 0..=dropped {
        // Writing to a `String` cannot fail; the result exists for `io::Write`.
        let _ = writeln!(many, "        external_{at}();");
    }
    many.push_str("    }\n}\n");
    write(&scratch, "src/many.rs", &many)?;
    write(
        &scratch,
        "src/defs.rs",
        &format!(
            "pub fn external_0() -> u64 {{\n    0\n}}\n\npub fn external_{dropped}() -> u64 {{\n    0\n}}\n"
        ),
    )?;
    let files = [
        FixtureFile {
            path: "src/many.rs",
            source: "",
            language: Language::Rust,
        },
        FixtureFile {
            path: "src/defs.rs",
            source: "",
            language: Language::Rust,
        },
    ];
    let _graph = index(&scratch, &files, COMMIT, AT_MS)?;

    // The kept name still answers `cross_file`.
    let kept = select(&scratch, &symbol("src/defs.rs", "external_0")?)?;
    assert_eq!(kept.suite, 1);
    assert!(
        kept.unknown
            .iter()
            .any(|spot| spot.kind == BlindSpotKind::CrossFile
                && spot.detail.contains("names `external_0`")),
        "{kept:?}"
    );

    // The dropped name has no row of its own, and the truncation row is the
    // answer: capped, not silent.
    let lost = select(
        &scratch,
        &symbol("src/defs.rs", &format!("external_{dropped}"))?,
    )?;
    assert!(
        lost.unknown
            .iter()
            .all(|spot| spot.kind != BlindSpotKind::CrossFile),
        "{lost:?}"
    );
    let capped: Vec<&replen_base::replen_graph::tests::BlindSpot> = lost
        .unknown
        .iter()
        .filter(|spot| spot.kind == BlindSpotKind::UnresolvedTruncated)
        .collect();
    println!("== truncation witness (bound {UNRESOLVED_LIMIT})");
    for spot in kept
        .unknown
        .iter()
        .filter(|spot| spot.kind == BlindSpotKind::CrossFile)
    {
        println!("kept: {}", spot.detail);
    }
    for spot in &capped {
        println!("dropped: {}", spot.detail);
    }
    assert_eq!(capped.len(), 1, "{lost:?}");
    assert_eq!(capped[0].subject.as_deref(), Some("project:fixture"));
    assert!(
        capped[0].detail.contains("1 file(s)"),
        "the row says how many files were capped: {}",
        capped[0].detail
    );

    // The inverse question says it too: the test lives in the capped file, so
    // its reach is an answer with a bound rather than a complete one.
    let reach = symbols_of(
        scratch.path(),
        &symbol("src/many.rs", "tests::many")?,
        2,
        None,
    )?;
    let bounded: Vec<&replen_base::replen_graph::tests::BlindSpot> = reach
        .unknown
        .iter()
        .filter(|spot| spot.kind == BlindSpotKind::UnresolvedTruncated)
        .collect();
    assert_eq!(bounded.len(), 1, "{reach:?}");
    assert_eq!(
        bounded[0].subject.as_deref(),
        Some("symbol:fixture:src/many.rs#tests::many")
    );
    Ok(())
}

/// The artifact `target/evidence/A6.38/test-nodes.txt`: the reader's rows from
/// the same fixture before and after this item.
///
/// Prints rather than writes: a test that overwrites its own expectations
/// passes no matter what, so the evidence file is captured from
/// `--nocapture` output by the command that ran it.
#[test]
fn report_the_test_rows_before_and_after() -> Result<(), Box<dyn Error>> {
    let before = workspace()?;
    let _graph = index_before(before.path())?;
    let legacy = select(before.path(), &symbol("src/lib.rs", "greet")?)?;
    println!("== before: the pre-A6.38 row shape (no test mark, containment only)");
    println!(
        "suite={} direct={} transitive={} unattributed={} graph_commit={:?}",
        legacy.suite,
        legacy.direct.len(),
        legacy.transitive.len(),
        legacy.unattributed.len(),
        legacy.graph_commit,
    );
    println!(
        "unknown={:?}",
        legacy
            .unknown
            .iter()
            .map(|spot| spot.kind.tag())
            .collect::<Vec<_>>()
    );

    let after = workspace()?;
    let _graph = index(after.path(), FILES, COMMIT, AT_MS)?;
    println!("== after: this extraction");
    for (label, target) in [
        ("src/lib.rs#greet", symbol("src/lib.rs", "greet")?),
        ("src/lib.rs#twice", symbol("src/lib.rs", "twice")?),
        (
            "tests/test_math.py#database",
            symbol("tests/test_math.py", "database")?,
        ),
        (
            "tests/test_math.py#open_db",
            symbol("tests/test_math.py", "open_db")?,
        ),
        (
            "web/math.test.ts#greet",
            symbol("web/math.test.ts", "greet")?,
        ),
        ("conftest.py#connect", symbol("conftest.py", "connect")?),
    ] {
        let selection = select(after.path(), &target)?;
        println!(
            "{label}: suite={} direct={} transitive={} unattributed={} commit={:?}",
            selection.suite,
            selection.direct.len(),
            selection.transitive.len(),
            selection.unattributed.len(),
            selection.graph_commit,
        );
        for found in selection.direct.iter().chain(selection.transitive.iter()) {
            println!("  {}", row(found));
        }
        for test in &selection.unattributed {
            println!(
                "  unattributed {}#{} runner={}",
                test.file,
                test.name,
                test.runner.tag()
            );
        }
    }
    println!("== stamp");
    let graph = Graph::open_in(after.path())?;
    println!("graph_commit={COMMIT}");
    println!("canonical_fingerprint={}", graph.canonical_fingerprint()?);
    drop(graph);

    // A second pass over the same bytes, a second later: the rows are the same
    // and the stamp is rewritten, so the fingerprint must not move.
    let _ = index(after.path(), FILES, COMMIT, AT_MS + 1_000)?;
    let graph = Graph::open_in(after.path())?;
    println!("second_pass_fingerprint={}", graph.canonical_fingerprint()?);
    Ok(())
}
