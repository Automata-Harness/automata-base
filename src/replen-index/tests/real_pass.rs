//! A full index pass over real sources, with the real extractor.
//!
//! # Why this file exists
//!
//! `replen-extract` can mark every test in the tree and the graph reader can count
//! them, and the feature is still unusable if the loop between them is a test
//! double: an indexer wired to `Lines` writes `suite = 0` for a real workspace,
//! and a stamp on that graph is worse than no stamp because the answer looks
//! fresh. So this test builds a workspace of real Rust, Python and TypeScript,
//! hands the indexer [`OutlineExtractor`] - the production adapter - and asks
//! the reader what it found.
//!
//! It also pins the two rules the stamp depends on: a pass that lost a file to
//! the extractor withholds the commit, and a second pass over unchanged bytes
//! produces the same graph.

#[path = "common/real_pass.rs"]
mod common;

use std::error::Error;
use std::path::Path;

use replen_base::replen_graph::tests::{BlindSpotKind, Runner, TestQuery, TestSelection, tests_of};
use replen_base::replen_graph::{
    EdgeKind, Graph, LabelProjector, NodeFacts, NodeLabelSpec, ProjectKey, ProjectionError,
    SymbolRef,
};
use replen_base::replen_index::{
    Cancel, FullReason, IndexSettings, Indexer, OutlineExtractor, Silent, extraction_version,
};

use replen_base::replen_workspace::Registry;

use common::{Fixture, MULTI_MANIFEST, RootFixture, TestResult};

/// The commit the pass stamps.
const COMMIT: &str = "3d1f0b6c9a2e4f8d7c5b1a0e9f3d2c4b6a8e0f1d";

/// A projector that labels nothing.
struct NoLabels;

impl LabelProjector for NoLabels {
    fn facets(&self) -> Vec<String> {
        Vec::new()
    }

    fn vocabulary(&self) -> Result<Vec<replen_base::replen_graph::LabelSpec>, ProjectionError> {
        Ok(Vec::new())
    }

    fn project(&self, _facts: &NodeFacts) -> Result<Vec<NodeLabelSpec>, ProjectionError> {
        Ok(Vec::new())
    }
}

fn settings(head: Option<&str>) -> IndexSettings {
    IndexSettings {
        head: head.map(str::to_owned),
        ..IndexSettings::default()
    }
}

fn project() -> Result<ProjectKey, Box<dyn Error>> {
    Ok(ProjectKey::parse("core")?)
}

fn symbol(path: &str, qualified: &str) -> Result<SymbolRef, Box<dyn Error>> {
    Ok(SymbolRef::new(
        &project()?,
        replen_base::replen_graph::local_key(path, qualified),
    )?)
}

fn select(fixture: &Fixture, target: &SymbolRef) -> Result<TestSelection, Box<dyn Error>> {
    Ok(tests_of(
        fixture.root(),
        &TestQuery::new(vec![target.clone()]),
    )?)
}

/// One test per runner, each reaching something the real extractor can see.
///
/// The files are real source for the three languages the test readers care
/// about, and the fixture registry declares all three so discovery hands them
/// to the extractor instead of skipping them as undeclared.
fn sources() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "src/lib.rs",
            r"
/// A function a test calls.
pub fn local() -> u64 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn through_call() {
        assert_eq!(local(), 1);
        assert_eq!(external(), 2);
    }
}
",
        ),
        (
            // The cross-file half: `lib.rs`'s test calls this, and one file's
            // outline cannot see the definition.
            "src/other.rs",
            r"
/// A function the test in `lib.rs` calls across files.
pub fn external() -> u64 {
    2
}
",
        ),
        (
            "tests/test_math.py",
            r"
import pytest


def value():
    return 1


@pytest.fixture
def database():
    return value()


def test_reads(database):
    assert database == 1
",
        ),
        (
            "web/math.test.ts",
            r#"
export function greet(): string {
  return "hi";
}

describe("math", () => {
  it("through a call", () => {
    expect(greet()).toBe("hi");
  });
});
"#,
        ),
    ]
}

fn multi(files: &[(&'static str, &'static str)]) -> Result<Fixture, Box<dyn Error>> {
    Fixture::with_manifest(files, MULTI_MANIFEST)
}

#[test]
fn a_full_pass_over_real_sources_produces_the_test_rows() -> TestResult {
    let fixture = multi(&sources())?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(OutlineExtractor),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
    );
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;

    assert!(
        report.failed.is_empty(),
        "the fixtures all parse: {:?}",
        report.failed
    );
    assert_eq!(
        report.parsed.len(),
        4,
        "three languages and the cross-file half"
    );
    assert!(report.unresolved >= 1, "the cross-file call is recorded");
    assert_eq!(indexer.extractor_version(), extraction_version());
    assert_eq!(report.commit.as_deref(), Some(COMMIT));

    // The Rust case: the real extractor marked it, and the call is an edge.
    let rust = select(&fixture, &symbol("src/lib.rs", "local")?)?;
    assert_eq!(rust.suite, 3, "one test per runner: {rust:?}");
    assert_eq!(rust.direct.len(), 1, "{rust:?}");
    assert_eq!(rust.direct[0].via, EdgeKind::Calls);
    assert_eq!(rust.direct[0].test.name, "tests::through_call");
    assert_eq!(rust.direct[0].test.runner, Runner::Cargo);
    assert_eq!(rust.graph_commit.as_deref(), Some(COMMIT));

    // The pytest case: the test names the fixture, and the fixture calls the
    // function, so the reach is two hops through a real fixture edge.
    let python = select(&fixture, &symbol("tests/test_math.py", "value")?)?;
    assert_eq!(python.transitive.len(), 1, "{python:?}");
    assert_eq!(python.transitive[0].via, EdgeKind::Fixture);
    assert_eq!(python.transitive[0].hops, 2);
    assert_eq!(python.transitive[0].test.runner, Runner::Pytest);

    // The Node case: a describe block qualifies the case and is not counted.
    let node = select(&fixture, &symbol("web/math.test.ts", "greet")?)?;
    assert_eq!(node.direct.len(), 1, "{node:?}");
    assert_eq!(node.direct[0].test.name, "math.through a call");
    assert_eq!(node.direct[0].test.runner, Runner::Node);

    // The cross-file call the same Rust test writes: the adapter records the
    // name, the pass writes it, and the answer for that symbol is `unknown`
    // with the blind spot rather than an empty set. This is the production
    // path from the file on disk to the reader's answer.
    let external = select(&fixture, &symbol("src/other.rs", "external")?)?;
    assert!(
        external.direct.is_empty() && external.transitive.is_empty(),
        "{external:?}"
    );
    assert_eq!(external.suite, 3);
    assert!(
        external.unknown.iter().any(|spot| {
            spot.kind == BlindSpotKind::CrossFile
                && spot.subject.as_deref() == Some("symbol:core:src/other.rs#external")
                && spot.detail.contains("external")
        }),
        "the real pass records the named blind spot: {external:?}"
    );
    Ok(())
}

/// The artifact `target/evidence/A6.38/test-nodes.txt`: a full pass with the
/// production extractor, and the rows the reader makes of it.
///
/// Prints rather than writes, for the same reason the extractor's report does:
/// the evidence file is captured from `--nocapture` output by the command that
/// ran it, so a test cannot rewrite its own expectations.
#[test]
fn report_the_real_pass_rows() -> TestResult {
    let fixture = multi(&sources())?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(OutlineExtractor),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
    );
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;
    println!(
        "== real index pass (OutlineExtractor, replen-extract {})",
        extraction_version()
    );
    println!(
        "parsed={} skipped={} failed={} unresolved={} commit={:?} built_at_ms={:?}",
        report.parsed.len(),
        report.skipped.len(),
        report.failed.len(),
        report.unresolved,
        report.commit,
        report.built_at_ms,
    );
    for (label, target) in [
        ("src/lib.rs#local", symbol("src/lib.rs", "local")?),
        (
            "tests/test_math.py#value",
            symbol("tests/test_math.py", "value")?,
        ),
        (
            "web/math.test.ts#greet",
            symbol("web/math.test.ts", "greet")?,
        ),
        ("src/other.rs#external", symbol("src/other.rs", "external")?),
    ] {
        let selection = select(&fixture, &target)?;
        println!(
            "{label}: suite={} direct={} transitive={} unattributed={} commit={:?}",
            selection.suite,
            selection.direct.len(),
            selection.transitive.len(),
            selection.unattributed.len(),
            selection.graph_commit,
        );
        for spot in &selection.unknown {
            if spot.kind == BlindSpotKind::CrossFile {
                println!(
                    "  cross_file subject={} detail={}",
                    spot.subject.as_deref().unwrap_or("-"),
                    spot.detail
                );
            }
        }
        for row in selection.direct.iter().chain(selection.transitive.iter()) {
            println!(
                "  {}#{} runner={} via={} hops={} confidence={}",
                row.test.file,
                row.test.name,
                row.test.runner.tag(),
                row.via.tag(),
                row.hops,
                row.confidence.tag()
            );
        }
    }
    let first = indexer.sink().canonical_fingerprint()?;
    indexer.full_pass(FullReason::Requested, &Cancel::new(), &mut Silent)?;
    println!(
        "fingerprint={first} second_pass={}",
        indexer.sink().canonical_fingerprint()?
    );
    Ok(())
}

/// A workspace whose single project root **is** the workspace root.
///
/// This is the shape `.replen/projects.toml` in this repository declares
/// (`root = "."`), and the one the pass used to refuse: stripping the workspace
/// root left an empty relative root and `ProjectSpec::new` rejected it, after
/// every file had been parsed. The fixture keeps the shape in the suite so the
/// repository does not have to discover it again.
#[test]
fn a_project_rooted_at_the_workspace_root_stamps_and_answers() -> TestResult {
    let fixture = RootFixture::with(&[(
        "src/lib.rs",
        "/// A function a test calls.\npub fn local() -> u64 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn through_call() {\n        assert_eq!(local(), 1);\n    }\n}\n",
    )])?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(OutlineExtractor),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
    );
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.parsed.len(), 1);
    assert_eq!(report.commit.as_deref(), Some(COMMIT));

    // The project row keeps the graph's spelling of the workspace root.
    let dump = indexer.sink().canonical_dump()?;
    assert!(
        dump.lines().any(|line| line == "self\u{1f}Self\u{1f}."),
        "the project row must carry root \".\": {dump}"
    );

    let project = ProjectKey::parse("self")?;
    let local = SymbolRef::new(&project, "src/lib.rs#local")?;
    let selection = tests_of(fixture.root(), &TestQuery::new(vec![local]).at_head(COMMIT))?;
    assert_eq!(selection.suite, 1);
    assert_eq!(selection.direct.len(), 1, "{selection:?}");
    assert_eq!(selection.direct[0].via, EdgeKind::Calls);
    assert_eq!(selection.graph_commit.as_deref(), Some(COMMIT));
    Ok(())
}

/// A full pass over *this* checkout, with its own registry.
///
/// Ignored because it is a minutes-long walk of the real tree rather than a
/// fixture; the evidence runs it with `--ignored`. `REPLEN_CHECKOUT_HEAD` names
/// the commit the checkout is at, which is the value a daemon would resolve.
/// The graph it builds lives under `.replen/index/`, which is derived and ignored.
#[test]
#[ignore = "walks this checkout; the evidence runs it with --ignored"]
fn the_checkout_stamps_and_answers() -> TestResult {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-index"))
        .join("../..")
        .canonicalize()?;
    let head = std::env::var("REPLEN_CHECKOUT_HEAD")
        .map_err(|_| "REPLEN_CHECKOUT_HEAD must name the checkout's commit")?;
    let registry = Registry::load(&root)?;
    let mut indexer = Indexer::new(
        &registry,
        Graph::open_in(&root)?,
        Box::new(OutlineExtractor),
        Box::new(NoLabels),
        settings(Some(&head)),
    );
    let started = std::time::Instant::now();
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;
    let elapsed = started.elapsed();
    let dump = indexer.sink().canonical_dump()?;
    let row = dump
        .lines()
        .find(|line| line.starts_with("replen\u{1f}"))
        .unwrap_or("-");
    println!("== full pass over this checkout");
    println!(
        "parsed={} skipped={} failed={} unresolved={} commit={:?} elapsed_ms={}",
        report.parsed.len(),
        report.skipped.len(),
        report.failed.len(),
        report.unresolved,
        report.commit,
        elapsed.as_millis(),
    );
    println!("project_row={row:?}");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(!report.parsed.is_empty(), "the checkout has source");
    assert_eq!(report.commit.as_deref(), Some(head.as_str()));
    assert_eq!(row, "replen\u{1f}replen\u{1f}.");

    // A symbol this item's own test file calls from its tests: the suite is
    // global, and the rows show the reader answering about real source.
    let project = ProjectKey::parse("replen")?;
    let select_fn = SymbolRef::new(&project, "crates/replen-index/tests/real_pass.rs#select")?;
    let selection = tests_of(&root, &TestQuery::new(vec![select_fn]).at_head(&head))?;
    println!(
        "suite={} direct={} transitive={} unattributed={} cross_file={} index_age_ms={:?}",
        selection.suite,
        selection.direct.len(),
        selection.transitive.len(),
        selection.unattributed.len(),
        selection
            .unknown
            .iter()
            .filter(|spot| spot.kind == BlindSpotKind::CrossFile)
            .count(),
        selection.age_ms,
    );
    for row in &selection.direct {
        println!(
            "  {}#{} runner={} via={} hops={}",
            row.test.file,
            row.test.name,
            row.test.runner.tag(),
            row.via.tag(),
            row.hops
        );
    }
    for spot in selection
        .unknown
        .iter()
        .filter(|spot| spot.kind == BlindSpotKind::UnresolvedTruncated)
    {
        println!("  unresolved_truncated: {}", spot.detail);
    }
    assert!(selection.suite > 0, "the checkout has tests");
    assert_eq!(selection.graph_commit.as_deref(), Some(head.as_str()));
    Ok(())
}

#[test]
fn the_extractor_version_names_the_runtime_it_composes() {
    let version = extraction_version();
    assert!(version.starts_with("replen-extract/"), "{version}");
    assert!(
        version.contains(&format!(
            "treesitter-{}",
            replen_base::replen_extract::TREE_SITTER_VERSION
        )),
        "a runtime bump must move the recorded version: {version}"
    );
    // The pin itself: the same 0.25.10 `crates/replen-extract/src/language.rs`
    // records, so a bump is a reviewed change on both sides rather than a
    // silent re-parse trigger.
    assert_eq!(version, "replen-extract/1+treesitter-0.25.10");
}

#[test]
fn a_second_pass_over_unchanged_bytes_is_the_same_graph() -> TestResult {
    let fixture = multi(&sources())?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(OutlineExtractor),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
    );
    indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;
    let first = indexer.sink().canonical_fingerprint()?;
    let first_rows = select(&fixture, &symbol("src/lib.rs", "local")?)?;

    let report = indexer.full_pass(FullReason::Requested, &Cancel::new(), &mut Silent)?;
    assert_eq!(report.parsed.len(), 0, "the hashes matched");
    assert_eq!(report.commit.as_deref(), Some(COMMIT));
    assert_eq!(indexer.sink().canonical_fingerprint()?, first);

    let second_rows = select(&fixture, &symbol("src/lib.rs", "local")?)?;
    assert_eq!(first_rows.direct, second_rows.direct);
    assert_eq!(first_rows.unattributed, second_rows.unattributed);
    assert_eq!(first_rows.unknown, second_rows.unknown);
    assert_eq!(first_rows.suite, second_rows.suite);
    Ok(())
}

#[test]
fn a_file_the_extractor_refuses_withholds_the_stamp() -> TestResult {
    // `typescript` is declared, so discovery hands the `.tsx` file to the
    // extractor; this build has no TSX grammar, so the extractor refuses it.
    let files = sources()
        .into_iter()
        .chain([("web/broken.tsx", "export const value = 1;\n")])
        .collect::<Vec<(&'static str, &'static str)>>();
    let fixture = multi(&files)?;
    let mut indexer = Indexer::new(
        &fixture.registry,
        Graph::open_in(fixture.root())?,
        Box::new(OutlineExtractor),
        Box::new(NoLabels),
        settings(Some(COMMIT)),
    );
    let report = indexer.full_pass(FullReason::Startup, &Cancel::new(), &mut Silent)?;

    assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
    assert_eq!(report.failed[0].key.path(), "web/broken.tsx");
    assert!(
        report.commit.is_none() && report.built_at_ms.is_none(),
        "a pass that lost a file cannot claim the tree"
    );

    // The files it did parse still produced rows, and the reader says the
    // freshness is unknown rather than fresh.
    let selection = select(&fixture, &symbol("src/lib.rs", "local")?)?;
    assert_eq!(selection.suite, 3);
    assert_eq!(selection.graph_commit, None);
    assert!(
        selection
            .unknown
            .iter()
            .any(|spot| spot.kind == BlindSpotKind::NoCommit),
        "the answer carries no_commit: {selection:?}"
    );

    // And a later pass that resolves the failure stamps the graph.
    std::fs::remove_file(fixture.root().join("core/web/broken.tsx"))?;
    let report = indexer.full_pass(FullReason::Requested, &Cancel::new(), &mut Silent)?;
    assert_eq!(report.failed.len(), 0);
    assert_eq!(report.commit.as_deref(), Some(COMMIT));
    let selection = select(&fixture, &symbol("src/lib.rs", "local")?)?;
    assert_eq!(selection.graph_commit.as_deref(), Some(COMMIT));
    Ok(())
}
