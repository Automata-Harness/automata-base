//! Which tests can see a symbol, and how the harness knows.
//!
//! The question an agent asks after changing one definition is "which tests can
//! observe this", and the honest answer has four parts rather than one:
//!
//! - [`TestSelection::direct`] and [`TestSelection::transitive`]: the tests the
//!   static graph can attribute to the changed symbols, each row carrying the
//!   edge kind that starts the path and the number of hops.
//! - [`TestSelection::unattributed`]: every test the graph cannot attribute to
//!   any symbol. These always run. An integration test that spawns a binary, a
//!   fixture-driven suite, a test whose only call is through a table - none of
//!   them has a static edge, so none of them may be silently omitted.
//! - [`TestSelection::unknown`]: the blind spots a static graph cannot close.
//!   The seven that always apply are always named, and the ones this particular
//!   selection hit are named with their subject. A caller that reads this list
//!   knows exactly what the row set does not cover. A name a file wrote and its
//!   extractor could not resolve is one of those rows
//!   ([`BlindSpotKind::CrossFile`]): the extractor records it, and this module
//!   names the queried symbol when the name matches, so a test that calls a
//!   function in another file is `unknown` rather than silently uncovered.
//! - the envelope: [`TestSelection::graph_commit`], the index age, the depth,
//!   the cut and the suite size.
//!
//! # It shortens the loop, never the gate
//!
//! [`CLAIM`] is on every answer, in the result and in every renderer: **a
//! subset for iteration; the merge gate runs the full suite**. A false negative
//! that becomes a green merge is the failure this module exists to prevent, so
//! no surface built on it may present a selection as a replacement for the gate.
//!
//! # Stale is refused, unrecorded is unknown
//!
//! The graph records the commit it was built from in `meta` under
//! [`crate::replen_graph::graph::COMMIT_KEY`]. A caller that names the commit its tree is at
//! and disagrees with the recorded one gets [`GraphError::StaleGraph`]: the
//! answer is not merely cut, it is about a different tree, and a wrong test set
//! is worse than no test set. A graph that recorded no commit is not known to
//! be stale; it is unknown, and the answer carries the
//! [`BlindSpotKind::NoCommit`] row that says so. Refusing every graph whose
//! indexer has not stamped it would make the tool unusable until another item
//! lands; pretending it is fresh would be the lie.
//!
//! Two producers supply what this module reads: extraction marks the test
//! symbols and draws the attribution edges it can see inside one file, and a
//! full index pass stamps the commit it walked. A graph written by anything
//! else still answers honestly - an empty suite, or `no_commit` - which is why
//! the reader can be built before either producer exists and why neither is
//! trusted beyond what it wrote.
//!
//! # What counts as an attribution edge
//!
//! Only an edge that asserts a use: `calls`, `macro`, `reexports`, `fixture`,
//! `binds`, `tests`, `implements`, `extends`, `overrides`, `reads` and `writes`.
//! A `references` edge names a symbol without using it - a table holding it, a
//! type named in a signature - and is exactly the dynamic path the graph cannot
//! follow; it produces a [`BlindSpotKind::DispatchTable`] row instead of a test
//! row. `contains` is structural and is handled by expanding a selected
//! container into its members before the walk. `imports` makes a name available
//! and says nothing about use.
//!
//! # The one knob
//!
//! `depth` is the number of hops from the changed symbols to the test, and it
//! is the only depth. The idea this item started with had two - the depth of
//! indirect tests and the depth of the code that uses the symbol - and they
//! were one traversal in opposite directions: two numbers could be set to an
//! inconsistent pair and mean nothing. The default is two; `no_limit` raises
//! the row cap, not the depth.
//!
//! # Determinism
//!
//! Rows are sorted by test path, test name, hops and edge kind. Blind spots are
//! sorted by kind, subject and detail. The only field that changes between two
//! calls over the same graph is the age measured from the file's mtime and the
//! clock; everything else is the graph's.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::Serialize;

use crate::replen_graph::error::GraphError;
use crate::replen_graph::graph::path_in;
use crate::replen_graph::model::{Confidence, EdgeKind, ProjectKey, SymbolKind, SymbolRef};
use crate::replen_graph::queries;

/// The sentence every answer carries, and the one every renderer repeats.
///
/// It is deliberately one sentence and not a disclaimer: the selection is for
/// the inner loop, and the merge gate runs the full suite. A surface that drops
/// this string must not claim to answer the question at all.
pub const CLAIM: &str = "A subset for iteration; the merge gate runs the full suite.";

/// The hops a selection walks when the caller names none.
pub const DEFAULT_DEPTH: u32 = 2;

/// The deepest walk this module runs.
///
/// The same bound as [`queries::Budget::MAX_DEPTH`], for the same reason: a
/// dependency chain deeper than eight is a graph a person should ask about in
/// steps.
pub const MAX_DEPTH: u32 = queries::Budget::MAX_DEPTH;

/// The most direct and transitive rows one bounded answer carries.
///
/// [`unattributed`](TestSelection::unattributed) is not capped: those tests
/// always run, and an answer that hid them behind a page would be the silent
/// omission this module exists to refuse.
pub const MAX_TESTS: usize = 200;

/// The most attributed rows a diff selection carries.
///
/// Larger than [`MAX_TESTS`] because a change spanning several files unions
/// several walks, and still small enough to be a loop rather than a suite. The
/// cut is named [`CutReason::DiffCap`] and reports how many rows it dropped.
pub const MAX_DIFF_TESTS: usize = 500;

/// The share of the suite above which an unlimited selection is the suite.
///
/// One half. A selection that is already half the tests has stopped shortening
/// the loop, and `no_limit` must say so rather than return the suite in the
/// shape of a selection.
pub const WHOLE_SUITE_DENOMINATOR: usize = 2;

/// The most symbols one scan reads before it refuses.
///
/// [`crate::replen_graph::api::MAX_SCAN`] is the workspace's bound; this module needs every
/// symbol to tell a test from a helper, so a graph past it is refused rather
/// than answered from a page.
pub const MAX_SCAN: usize = crate::replen_graph::api::MAX_SCAN;

/// The test framework a file's language implies.
///
/// Derived from the indexed language, because the graph has no test-runner
/// column and a second table for one word is not worth a migration. A language
/// with no well-known runner is [`Runner::Unknown`], which says the harness
/// cannot name one and is not a guess.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Runner {
    /// `cargo test`, for Rust.
    Cargo,
    /// `pytest`, for Python.
    Pytest,
    /// The Node test runner, for TypeScript.
    Node,
    /// A runner this build cannot name.
    Unknown,
}

impl Runner {
    /// Every runner, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Cargo, Self::Pytest, Self::Node, Self::Unknown];

    /// The runner a language's tests use.
    #[must_use]
    pub fn of_language(language: &str) -> Self {
        match language {
            "rust" => Self::Cargo,
            "python" => Self::Pytest,
            "typescript" | "javascript" => Self::Node,
            _ => Self::Unknown,
        }
    }

    /// The word stored and sent.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Pytest => "pytest",
            Self::Node => "node",
            Self::Unknown => "unknown",
        }
    }
}

impl core::fmt::Display for Runner {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// A blind spot: a way a static answer can be wrong, named.
///
/// The first seven are the ones no static graph closes, and every answer names
/// all seven with no subject. The last two are observed for this answer and
/// carry the test, symbol or path they are about.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlindSpotKind {
    /// A dispatch table, or a value passed at run time: a reference, not a call.
    DispatchTable,
    /// Fixture and `conftest` code: setup that runs before the test body.
    Fixture,
    /// A data or configuration file the graph does not model as an edge.
    DataFile,
    /// An environment variable the changed code may branch on.
    EnvVar,
    /// A binary entry point an integration test spawns without an edge.
    CliEntry,
    /// A macro that generates the call, so the edge names the expansion only if
    /// the extractor saw it.
    GeneratedCall,
    /// Test order: a selection can pass alone and fail together.
    TestOrder,
    /// A language or path the graph does not index.
    Unindexed,
    /// A name a file wrote is not a definition in it, so no edge was drawn.
    ///
    /// The extractor cannot resolve across files; this row says which name it
    /// dropped and who wrote it, so a selection about that symbol is `unknown`
    /// rather than an empty answer that looks complete.
    CrossFile,
    /// A file wrote more unresolved names than the graph records, so one of
    /// them may be the name the caller asked about.
    ///
    /// The row names the project and how many files were capped; it is the
    /// honest answer for a bound, where silence would be a claim of
    /// completeness.
    UnresolvedTruncated,
    /// The index recorded no commit, so freshness is unknown rather than fresh.
    NoCommit,
}

impl BlindSpotKind {
    /// The seven blind spots every answer names.
    pub const ALWAYS: &'static [Self] = &[
        Self::DispatchTable,
        Self::Fixture,
        Self::DataFile,
        Self::EnvVar,
        Self::CliEntry,
        Self::GeneratedCall,
        Self::TestOrder,
    ];

    /// The word sent on the wire.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::DispatchTable => "dispatch_table",
            Self::Fixture => "fixture",
            Self::DataFile => "data_file",
            Self::EnvVar => "env_var",
            Self::CliEntry => "cli_entry",
            Self::GeneratedCall => "generated_call",
            Self::TestOrder => "test_order",
            Self::Unindexed => "unindexed",
            Self::CrossFile => "cross_file",
            Self::UnresolvedTruncated => "unresolved_truncated",
            Self::NoCommit => "no_commit",
        }
    }

    /// The sentence that says what the blind spot is, with no subject.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::DispatchTable => {
                "a dispatch table or a value passed at run time is a reference, not a call"
            }
            Self::Fixture => "fixture and conftest code runs through setup the graph may not model",
            Self::DataFile => "a data or configuration file is not an edge in the graph",
            Self::EnvVar => "an environment variable the changed code reads is not an edge",
            Self::CliEntry => "an integration test that spawns a binary reaches it without an edge",
            Self::GeneratedCall => {
                "a macro that generates the call is visible only if the expansion was indexed"
            }
            Self::TestOrder => {
                "test order and shared state: a subset can pass alone and fail together"
            }
            Self::Unindexed => "the path or language has no index, so nothing can be attributed",
            Self::CrossFile => {
                "a name written here is not a definition in the file, so no edge was drawn for it"
            }
            Self::UnresolvedTruncated => {
                "a file wrote more unresolved names than the graph records, so one may be missing"
            }
            Self::NoCommit => "the index recorded no commit, so its freshness is unknown",
        }
    }
}

impl core::fmt::Display for BlindSpotKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// One named blind spot, for this selection or for every static selection.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
pub struct BlindSpot {
    /// Which blind spot.
    pub kind: BlindSpotKind,
    /// The test, symbol or path it is about; `None` for a blind spot that
    /// applies to every static answer.
    pub subject: Option<String>,
    /// What the graph saw, or why nothing can be seen.
    pub detail: String,
}

impl BlindSpot {
    fn always(kind: BlindSpotKind) -> Self {
        Self {
            kind,
            subject: None,
            detail: kind.reason().to_owned(),
        }
    }

    fn observed(
        kind: BlindSpotKind,
        subject: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            subject: Some(subject.into()),
            detail: detail.into(),
        }
    }
}

/// Why an answer was cut.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CutReason {
    /// The bounded row cap was reached.
    RowCap,
    /// The diff call's cap was reached.
    DiffCap,
    /// `no_limit` was set and the selection is at least half the suite.
    SuiteShare,
}

impl CutReason {
    /// The word sent on the wire.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::RowCap => "row_cap",
            Self::DiffCap => "diff_cap",
            Self::SuiteShare => "suite_share",
        }
    }
}

/// A cut, named: what was kept and what the cap dropped.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
pub struct Cut {
    /// Which cap produced it.
    pub reason: CutReason,
    /// How many attributed rows the answer carries.
    pub kept: usize,
    /// How many attributed rows the cap dropped.
    pub dropped: usize,
}

/// The warning `no_limit` produces when the set stops being a selection.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct WholeSuite {
    /// How many attributed tests the answer carries.
    pub selected: usize,
    /// How many tests the graph holds.
    pub suite: usize,
    /// The sentence to print.
    pub message: String,
}

impl WholeSuite {
    fn new(selected: usize, suite: usize) -> Self {
        Self {
            selected,
            suite,
            message: format!(
                "{selected} of {suite} tests are selected; unlimited depth on a hub type is \
                 the whole suite, and running it is the safe direction"
            ),
        }
    }
}

/// A test, as the graph holds it: its file, its name and its runner.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
pub struct TestRef {
    /// The symbol identity the graph stores.
    pub symbol: SymbolRef,
    /// The file the test is defined in.
    pub file: String,
    /// The name a human calls it.
    pub name: String,
    /// The runner its language implies.
    pub runner: Runner,
}

impl TestRef {
    /// The node-style identity, `symbol:<project>:<key>`.
    #[must_use]
    pub fn id(&self) -> String {
        format!("symbol:{}", self.symbol)
    }
}

/// One attributed test: how it reaches the change and how far away it is.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
pub struct TestRow {
    /// The test.
    pub test: TestRef,
    /// The edge kind that starts the path, from the test towards the change.
    pub via: EdgeKind,
    /// How many edges lie between the test and the changed symbol.
    pub hops: u32,
    /// The worst confidence on that path.
    pub confidence: Confidence,
}

/// One symbol a test reaches, for the inverse question.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
pub struct SymbolRow {
    /// The symbol.
    pub symbol: SymbolRef,
    /// Its file.
    pub file: String,
    /// What a human calls it.
    pub name: String,
    /// Its symbol kind.
    pub kind: SymbolKind,
    /// The edge kind that leaves the test on the way to it.
    pub via: EdgeKind,
    /// How many edges lie between the test and the symbol.
    pub hops: u32,
    /// The worst confidence on that path.
    pub confidence: Confidence,
}

/// Everything one `tests_of` call answers.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct TestSelection {
    /// The tests one attributed edge from a changed symbol.
    pub direct: Vec<TestRow>,
    /// The tests further away, within the depth.
    pub transitive: Vec<TestRow>,
    /// The tests the graph attributes to nothing. These always run.
    pub unattributed: Vec<TestRef>,
    /// The blind spots this answer leaves open, named.
    pub unknown: Vec<BlindSpot>,
    /// The commit the index was built from, when it recorded one.
    pub graph_commit: Option<String>,
    /// When the graph file was last written, in epoch milliseconds.
    pub indexed_at_ms: Option<u64>,
    /// How old the graph file is, in milliseconds, measured at the call.
    pub age_ms: Option<u64>,
    /// The depth the walk used.
    pub depth: u32,
    /// Whether the caller's depth was clamped to this module's bound.
    pub clamped: bool,
    /// Whether the caller raised the row cap.
    pub no_limit: bool,
    /// How many tests the graph holds.
    pub suite: usize,
    /// The named cut, when one applied.
    pub cut: Option<Cut>,
    /// The warning `no_limit` produces when the set is most of the suite.
    pub warn: Option<WholeSuite>,
    /// The sentence every answer carries.
    pub claim: &'static str,
}

impl TestSelection {
    /// Every test the answer names, attributed and not.
    #[must_use]
    pub const fn all_tests(&self) -> usize {
        self.direct.len() + self.transitive.len() + self.unattributed.len()
    }

    /// The attributed tests, direct and transitive.
    #[must_use]
    pub const fn attributed(&self) -> usize {
        self.direct.len() + self.transitive.len()
    }
}

/// Everything one `symbols_of` call answers.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct TestReach {
    /// The test whose reach was read.
    pub test: TestRef,
    /// The symbols it reaches within the depth, nearest first.
    pub reached: Vec<SymbolRow>,
    /// Whether the graph attributes nothing to this test, so it always runs.
    pub unattributed: bool,
    /// The blind spots this answer leaves open, named.
    pub unknown: Vec<BlindSpot>,
    /// The commit the index was built from, when it recorded one.
    pub graph_commit: Option<String>,
    /// When the graph file was last written, in epoch milliseconds.
    pub indexed_at_ms: Option<u64>,
    /// How old the graph file is, in milliseconds, measured at the call.
    pub age_ms: Option<u64>,
    /// The depth the walk used.
    pub depth: u32,
    /// The sentence every answer carries.
    pub claim: &'static str,
}

/// What `tests_of` is asked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TestQuery {
    /// The changed symbols.
    pub symbols: Vec<SymbolRef>,
    /// How many hops from the changed symbols a test may be.
    pub depth: u32,
    /// Whether to raise the row cap.
    pub no_limit: bool,
    /// The commit the caller's tree is at, or `None` when it cannot name one.
    ///
    /// A recorded index commit that differs is [`GraphError::StaleGraph`].
    pub head: Option<String>,
}

impl TestQuery {
    /// A query over these symbols at the default depth and cap.
    #[must_use]
    pub const fn new(symbols: Vec<SymbolRef>) -> Self {
        Self {
            symbols,
            depth: DEFAULT_DEPTH,
            no_limit: false,
            head: None,
        }
    }

    /// Walk `depth` hops.
    #[must_use]
    pub const fn at_depth(mut self, depth: u32) -> Self {
        self.depth = depth;
        self
    }

    /// Raise the row cap, explicitly.
    #[must_use]
    pub const fn unlimited(mut self) -> Self {
        self.no_limit = true;
        self
    }

    /// Require the graph to have been built at `head`.
    #[must_use]
    pub fn at_head(mut self, head: impl Into<String>) -> Self {
        self.head = Some(head.into());
        self
    }
}

// ------------------------------------------------------------------ reading

/// One symbol row, as this module needs it.
#[derive(Clone)]
struct Node {
    symbol: SymbolRef,
    human: String,
    kind: SymbolKind,
    path: String,
    language: String,
    container: Option<i64>,
}

/// Every symbol the graph holds, by row id, with the containment tree.
struct Nodes {
    by_id: BTreeMap<i64, Node>,
    by_ref: BTreeMap<SymbolRef, i64>,
    children: BTreeMap<i64, Vec<i64>>,
}

impl Nodes {
    fn load(conn: &Connection) -> Result<Self, GraphError> {
        let mut statement = conn.prepare(SYMBOLS)?;
        let mut rows = statement.query(params![i64_of(MAX_SCAN, "scan")?])?;
        let mut by_id = BTreeMap::new();
        let mut by_ref = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let project = ProjectKey::parse(&row.get::<_, String>(1)?)?;
            let key: String = row.get(2)?;
            let symbol = SymbolRef::new(&project, key)?;
            let node = Node {
                symbol: symbol.clone(),
                human: row.get(3)?,
                kind: SymbolKind::parse(&row.get::<_, String>(4)?)?,
                path: row.get(5)?,
                language: row.get(6)?,
                container: row.get(7)?,
            };
            by_id.insert(id, node);
            by_ref.insert(symbol, id);
        }
        if by_id.len() >= MAX_SCAN {
            return Err(GraphError::ScanCapped { cap: MAX_SCAN });
        }
        let mut children: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for (id, node) in &by_id {
            if let Some(parent) = node.container {
                children.entry(parent).or_default().push(*id);
            }
        }
        Ok(Self {
            by_id,
            by_ref,
            children,
        })
    }

    fn test_ids(&self) -> BTreeSet<i64> {
        self.by_id
            .iter()
            .filter_map(|(id, node)| (node.kind == SymbolKind::Test).then_some(*id))
            .collect()
    }

    fn suite(&self) -> usize {
        self.by_id
            .values()
            .filter(|node| node.kind == SymbolKind::Test)
            .count()
    }

    /// A selected symbol and every symbol it contains, transitively.
    fn members(&self, seed: i64) -> BTreeSet<i64> {
        let mut found = BTreeSet::new();
        let mut frontier = vec![seed];
        while let Some(id) = frontier.pop() {
            if !found.insert(id) {
                continue;
            }
            if let Some(children) = self.children.get(&id) {
                frontier.extend(children.iter().copied());
            }
        }
        found
    }

    fn test_ref(&self, id: i64) -> Option<TestRef> {
        let node = self.by_id.get(&id)?;
        Some(TestRef {
            symbol: node.symbol.clone(),
            file: node.path.clone(),
            name: node.human.clone(),
            runner: Runner::of_language(&node.language),
        })
    }
}

/// The commit the index recorded, if any.
fn recorded_commit(conn: &Connection) -> Result<Option<String>, GraphError> {
    Ok(conn
        .query_row(
            COMMIT,
            params![crate::replen_graph::graph::COMMIT_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()?)
}

/// The graph file's modification time, in epoch milliseconds.
fn graph_mtime_ms(root: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path_in(root)).ok()?.modified().ok()?;
    let since = modified.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_millis()).ok()
}

/// When the index was built: the recorded stamp, or the file's mtime.
fn indexed_at_ms(conn: &Connection, root: &Path) -> Result<Option<u64>, GraphError> {
    let stamped: Option<String> = conn
        .query_row(
            COMMIT,
            params![crate::replen_graph::graph::BUILT_AT_KEY],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(stamp) = stamped
        && let Ok(at) = stamp.parse::<u64>()
    {
        return Ok(Some(at));
    }
    Ok(graph_mtime_ms(root))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

/// The envelope's freshness fields: the recorded commit, the build time, the age.
struct Freshness {
    commit: Option<String>,
    indexed_at: Option<u64>,
    age: Option<u64>,
}

/// Read the freshness fields, and refuse a disagreement about the commit.
fn freshness(conn: &Connection, root: &Path, head: Option<&str>) -> Result<Freshness, GraphError> {
    let commit = recorded_commit(conn)?;
    if let (Some(head), Some(recorded)) = (head, commit.as_deref())
        && head != recorded
    {
        return Err(GraphError::StaleGraph {
            indexed: recorded.to_owned(),
            head: head.to_owned(),
        });
    }
    let indexed_at = indexed_at_ms(conn, root)?;
    let age = indexed_at.map(|at| now_ms().saturating_sub(at));
    Ok(Freshness {
        commit,
        indexed_at,
        age,
    })
}

/// Whether an edge asserts a use, so the walk may follow it.
const fn attributes(kind: EdgeKind) -> bool {
    matches!(
        kind,
        EdgeKind::Calls
            | EdgeKind::Macro
            | EdgeKind::Reexports
            | EdgeKind::Fixture
            | EdgeKind::Binds
            | EdgeKind::Tests
            | EdgeKind::Implements
            | EdgeKind::Extends
            | EdgeKind::Overrides
            | EdgeKind::Reads
            | EdgeKind::Writes
    )
}

/// Whether an edge names a symbol without using it.
const fn names_only(kind: EdgeKind) -> bool {
    matches!(kind, EdgeKind::References)
}

fn i64_of(value: usize, field: &'static str) -> Result<i64, GraphError> {
    i64::try_from(value).map_err(|_| GraphError::Number { field })
}

/// One traversable edge, read from the graph.
#[derive(Clone, Copy)]
struct Link {
    src: i64,
    dst: i64,
    kind: EdgeKind,
    confidence: Confidence,
}

/// Edges leaving these symbols, in one round trip per chunk.
fn links_from(conn: &Connection, sources: &BTreeSet<i64>) -> Result<Vec<Link>, GraphError> {
    let mut found = Vec::new();
    let ids: Vec<i64> = sources.iter().copied().collect();
    for chunk in ids.chunks(500) {
        let list = vec!["?"; chunk.len()].join(",");
        let sql = format!("SELECT src, dst, kind, confidence FROM edges WHERE src IN ({list})");
        let mut statement = conn.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(chunk.iter().copied()))?;
        while let Some(row) = rows.next()? {
            found.push(Link {
                src: row.get(0)?,
                dst: row.get(1)?,
                kind: EdgeKind::parse(&row.get::<_, String>(2)?)?,
                confidence: Confidence::parse(&row.get::<_, String>(3)?)?,
            });
        }
    }
    Ok(found)
}

/// Edges entering these symbols, in one round trip per chunk.
fn links_into(conn: &Connection, targets: &BTreeSet<i64>) -> Result<Vec<Link>, GraphError> {
    let mut found = Vec::new();
    let ids: Vec<i64> = targets.iter().copied().collect();
    for chunk in ids.chunks(500) {
        let list = vec!["?"; chunk.len()].join(",");
        let sql = format!("SELECT src, dst, kind, confidence FROM edges WHERE dst IN ({list})");
        let mut statement = conn.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(chunk.iter().copied()))?;
        while let Some(row) = rows.next()? {
            found.push(Link {
                src: row.get(0)?,
                dst: row.get(1)?,
                kind: EdgeKind::parse(&row.get::<_, String>(2)?)?,
                confidence: Confidence::parse(&row.get::<_, String>(3)?)?,
            });
        }
    }
    Ok(found)
}

/// The worse of two confidences, in the enum's rank order.
fn worst(left: Confidence, right: Confidence) -> Confidence {
    if right > left { right } else { left }
}

/// The tests that no symbol can claim.
///
/// A test is unattributed when no attributing edge leaves it for a non-test
/// symbol. That is the static shape of an integration test that spawns a
/// binary, of a fixture-driven suite and of a test whose only dispatch is a
/// table: the graph has nothing to say about what it exercises, so it says
/// "run this" instead of "not selected".
fn unattributed_tests(conn: &Connection, nodes: &Nodes) -> Result<BTreeSet<i64>, GraphError> {
    let tests = nodes.test_ids();
    let mut attributed: BTreeSet<i64> = BTreeSet::new();
    for link in links_from(conn, &tests)? {
        if !attributes(link.kind) {
            continue;
        }
        let Some(target) = nodes.by_id.get(&link.dst) else {
            continue;
        };
        if target.kind != SymbolKind::Test {
            attributed.insert(link.src);
        }
    }
    Ok(tests.difference(&attributed).copied().collect())
}

/// One node reached by the reverse walk, with the path's weakest edge.
#[derive(Clone, Copy)]
struct Reached {
    hops: u32,
    worst: Confidence,
}

/// Walk backwards from the seeds, collecting the tests that reach them.
///
/// The walk is breadth-first, so the first time a test is seen is the fewest
/// hops it can have. A test is terminal: the walk never continues through one,
/// because "a test reaches a test" is not a test of the changed symbol.
fn walk(
    conn: &Connection,
    nodes: &Nodes,
    seeds: &BTreeSet<i64>,
    depth: u32,
) -> Result<(Vec<TestRow>, BTreeMap<i64, Reached>), GraphError> {
    let tests = nodes.test_ids();
    let mut rows: BTreeMap<i64, TestRow> = BTreeMap::new();
    let mut reached: BTreeMap<i64, Reached> = BTreeMap::new();
    for seed in seeds {
        reached.insert(
            *seed,
            Reached {
                hops: 0,
                worst: Confidence::Exact,
            },
        );
    }
    let mut layer: BTreeSet<i64> = seeds.clone();
    for hop in 1..=depth {
        if layer.is_empty() {
            break;
        }
        let mut next: BTreeSet<i64> = BTreeSet::new();
        let mut best: BTreeMap<i64, (Confidence, EdgeKind)> = BTreeMap::new();
        for link in links_into(conn, &layer)? {
            if !attributes(link.kind) {
                continue;
            }
            let Some(state) = reached.get(&link.dst).copied() else {
                continue;
            };
            let path_worst = worst(state.worst, link.confidence);
            if tests.contains(&link.src) {
                if let Some(existing) = rows.get(&link.src)
                    && existing.hops <= hop
                {
                    continue;
                }
                let entry = best.entry(link.src).or_insert((path_worst, link.kind));
                if (path_worst, link.kind) < *entry {
                    *entry = (path_worst, link.kind);
                }
                continue;
            }
            let candidate = Reached {
                hops: hop,
                worst: path_worst,
            };
            match reached.get(&link.src) {
                Some(existing) if existing.hops < hop => {}
                Some(existing) if existing.hops == hop && existing.worst <= candidate.worst => {}
                _ => {
                    reached.insert(link.src, candidate);
                    next.insert(link.src);
                }
            }
        }
        for (test, (confidence, via)) in best {
            let Some(reference) = nodes.test_ref(test) else {
                continue;
            };
            rows.insert(
                test,
                TestRow {
                    test: reference,
                    via,
                    hops: hop,
                    confidence,
                },
            );
        }
        layer = next;
    }
    let mut found: Vec<TestRow> = rows.into_values().collect();
    found.sort_by(row_order);
    Ok((found, reached))
}

fn row_order(left: &TestRow, right: &TestRow) -> std::cmp::Ordering {
    (
        left.test.file.as_str(),
        left.test.name.as_str(),
        left.hops,
        left.via.tag(),
    )
        .cmp(&(
            right.test.file.as_str(),
            right.test.name.as_str(),
            right.hops,
            right.via.tag(),
        ))
}

fn sort_refs(refs: &mut [TestRef]) {
    refs.sort_by(|left, right| {
        (left.file.as_str(), left.name.as_str(), left.runner).cmp(&(
            right.file.as_str(),
            right.name.as_str(),
            right.runner,
        ))
    });
}

/// The always-open blind spots, plus the ones the graph can observe here.
///
/// Every answer names the seven that no static graph closes; that is the whole
/// point of the list, and an empty `unknown` would be a claim of completeness.
fn blind_spots(
    nodes: &Nodes,
    seeds: &BTreeSet<i64>,
    reached: &BTreeMap<i64, Reached>,
    commit: Option<&str>,
) -> Vec<BlindSpot> {
    let mut spots: Vec<BlindSpot> = BlindSpotKind::ALWAYS
        .iter()
        .copied()
        .map(BlindSpot::always)
        .collect();
    if commit.is_none() {
        spots.push(BlindSpot::always(BlindSpotKind::NoCommit));
    }
    for (id, node) in &nodes.by_id {
        if !seeds.contains(id) && !reached.contains_key(id) {
            continue;
        }
        if node.language.is_empty() || node.language == "unknown" {
            spots.push(BlindSpot::observed(
                BlindSpotKind::Unindexed,
                format!("symbol:{}", node.symbol),
                format!(
                    "`{}` has no indexed language, so its edges are absent",
                    node.path
                ),
            ));
        }
        if is_binary_entry(&node.path) {
            spots.push(BlindSpot::observed(
                BlindSpotKind::CliEntry,
                format!("symbol:{}", node.symbol),
                format!(
                    "`{}` is a binary entry point; a test that spawns the binary reaches it \
                     without an edge",
                    node.path
                ),
            ));
        }
        if node.kind == SymbolKind::Macro {
            spots.push(BlindSpot::observed(
                BlindSpotKind::GeneratedCall,
                format!("symbol:{}", node.symbol),
                "the changed symbol is a macro; the call it generates is not an edge".to_owned(),
            ));
        }
    }
    spots.sort();
    spots.dedup();
    spots
}

/// One name a file wrote and its extractor could not resolve.
struct UnresolvedName {
    /// The project the writer belongs to, parsed from the key.
    project: String,
    name: String,
    from: String,
}

/// The unresolved names of the projects a query is about, and the files whose
/// set was capped.
///
/// The key is `unresolved.<project>:<path>`, so the query is a range over one
/// prefix per project rather than a scan of every project's rows: a workspace
/// with four projects pays for the one the caller asked about. The range ends at
/// the byte after `:` because a project slug cannot contain it.
#[derive(Default)]
struct Unresolved {
    /// The names that were recorded, with the project they belong to.
    names: Vec<UnresolvedName>,
    /// `(project, file key)` of a file whose set was capped.
    truncated: Vec<(String, String)>,
}

fn unresolved_for(conn: &Connection, projects: &BTreeSet<&str>) -> Result<Unresolved, GraphError> {
    let mut found = Unresolved::default();
    for project in projects {
        let low = format!(
            "{}{project}:",
            crate::replen_graph::graph::UNRESOLVED_PREFIX
        );
        let high = format!(
            "{}{project};",
            crate::replen_graph::graph::UNRESOLVED_PREFIX
        );
        let mut statement = conn.prepare(UNRESOLVED)?;
        let mut rows = statement.query(params![low, high])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let body: String = row.get(1)?;
            let capped = body
                .lines()
                .next()
                .is_some_and(|line| line == crate::replen_graph::graph::UNRESOLVED_TRUNCATED);
            if capped {
                found.truncated.push(((*project).to_owned(), key));
            }
            for line in body.lines().skip(usize::from(capped)) {
                let Some((name, from)) = line.split_once('\t') else {
                    continue;
                };
                found.names.push(UnresolvedName {
                    project: (*project).to_owned(),
                    name: name.to_owned(),
                    from: from.to_owned(),
                });
            }
        }
    }
    Ok(found)
}

/// The blind spots a queried symbol leaves open because its name is unresolved.
///
/// The match is on the last segment: `Store::open` answers to `open`, and the
/// record says only that some file wrote `open` without a definition for it.
/// Matching more tightly needs the resolver this tier does not have, and
/// matching less tightly would name every symbol whose name appears anywhere.
/// Only the queried symbol's own project is read, because a cross-project edge
/// needs the resolver's declared dependency and this tier draws none.
fn cross_file_for_seeds(
    nodes: &Nodes,
    seeds: &BTreeSet<i64>,
    unresolved: &Unresolved,
) -> Vec<BlindSpot> {
    let mut spots = Vec::new();
    for seed in seeds {
        let Some(node) = nodes.by_id.get(seed) else {
            continue;
        };
        let name = last_segment(&node.human);
        for row in &unresolved.names {
            if row.name == name {
                spots.push(BlindSpot::observed(
                    BlindSpotKind::CrossFile,
                    format!("symbol:{}", node.symbol),
                    format!(
                        "`{}:{}` names `{}`, which is not a definition in its file; the \
                         graph cannot say whether it is this symbol",
                        row.project, row.from, row.name
                    ),
                ));
            }
        }
    }
    spots
}

/// The blind spots the per-file cap leaves open for the queried projects.
///
/// A capped file wrote more names than the graph records, so a name that would
/// have matched may be missing. The row says how many files were capped and
/// what the bound is; it is one row per project rather than one per file, so a
/// workspace with many large test files still gets a readable answer.
fn truncated_for_seeds(
    nodes: &Nodes,
    seeds: &BTreeSet<i64>,
    unresolved: &Unresolved,
) -> Vec<BlindSpot> {
    let projects: BTreeSet<&str> = seeds
        .iter()
        .filter_map(|seed| nodes.by_id.get(seed))
        .map(|node| node.symbol.project().as_str())
        .collect();
    let mut spots = Vec::new();
    for project in projects {
        let capped = unresolved
            .truncated
            .iter()
            .filter(|(owner, _)| owner == project)
            .count();
        if capped > 0 {
            spots.push(BlindSpot::observed(
                BlindSpotKind::UnresolvedTruncated,
                format!("project:{project}"),
                format!(
                    "{capped} file(s) in this project wrote more unresolved names than the \
                     {} the graph records; a name that would have matched may be missing",
                    crate::replen_graph::graph::UNRESOLVED_LIMIT
                ),
            ));
        }
    }
    spots
}

/// The projects the seeds belong to.
fn seed_projects<'a>(nodes: &'a Nodes, seeds: &BTreeSet<i64>) -> BTreeSet<&'a str> {
    seeds
        .iter()
        .filter_map(|seed| nodes.by_id.get(seed))
        .map(|node| node.symbol.project().as_str())
        .collect()
}

/// The last segment of a qualified human key, under either separator.
fn last_segment(qualified: &str) -> &str {
    qualified
        .rsplit("::")
        .next()
        .unwrap_or(qualified)
        .rsplit('.')
        .next()
        .unwrap_or(qualified)
}

/// The reference edges into the walked set, for the dispatch-table blind spot.
fn reference_edges_into(
    conn: &Connection,
    seeds: &BTreeSet<i64>,
    reached: &BTreeMap<i64, Reached>,
) -> Result<Vec<(i64, i64, EdgeKind)>, GraphError> {
    let mut targets = seeds.clone();
    targets.extend(reached.keys().copied());
    let mut found = Vec::new();
    for link in links_into(conn, &targets)? {
        if names_only(link.kind) {
            found.push((link.src, link.dst, link.kind));
        }
    }
    Ok(found)
}

fn is_binary_entry(path: &str) -> bool {
    matches!(
        path.rsplit('/').next().unwrap_or(path),
        "main.rs" | "main.py" | "main.go" | "cli.rs"
    )
}

// ------------------------------------------------------------------ queries

/// Which tests can see these symbols, and what the graph cannot say.
///
/// The default depth is [`DEFAULT_DEPTH`] and the default row cap is
/// [`MAX_TESTS`]; [`TestQuery::unlimited`] raises the cap explicitly and the
/// answer warns when the set is at least half the suite. A recorded index
/// commit that disagrees with [`TestQuery::head`] is
/// [`GraphError::StaleGraph`] - the answer describes another tree.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`] when a requested symbol is not in the graph,
/// [`GraphError::StaleGraph`] when the index and the caller name different
/// commits, [`GraphError::ScanCapped`] when the graph holds more symbols than
/// one scan reads, and the reader's own refusals.
pub fn tests_of(root: impl AsRef<Path>, query: &TestQuery) -> Result<TestSelection, GraphError> {
    let root = root.as_ref();
    let conn = queries::reader(root)?;
    let nodes = Nodes::load(&conn)?;
    let fresh = freshness(&conn, root, query.head.as_deref())?;
    let cap = if query.no_limit {
        None
    } else {
        Some(MAX_TESTS)
    };
    let warn = if query.no_limit {
        HalfSuiteWarning::Enabled
    } else {
        HalfSuiteWarning::Disabled
    };
    select(&conn, &nodes, query, fresh, cap, warn)
}

/// The selection over an open reader, shared by `tests_of` and the diff call.
#[derive(Clone, Copy)]
enum HalfSuiteWarning {
    Enabled,
    Disabled,
}

fn select(
    conn: &Connection,
    nodes: &Nodes,
    query: &TestQuery,
    fresh: Freshness,
    cap: Option<usize>,
    warn: HalfSuiteWarning,
) -> Result<TestSelection, GraphError> {
    let warn_at_half = matches!(warn, HalfSuiteWarning::Enabled);
    let mut seeds: BTreeSet<i64> = BTreeSet::new();
    for symbol in &query.symbols {
        let id = match nodes.by_ref.get(symbol) {
            Some(id) => *id,
            None => {
                return Err(GraphError::UnknownSymbol {
                    project: symbol.project().to_string(),
                    key: symbol.key().to_owned(),
                });
            }
        };
        seeds.extend(nodes.members(id));
    }

    let depth = query.depth.clamp(1, MAX_DEPTH);
    let clamped = depth != query.depth;
    let (rows, reached) = walk(conn, nodes, &seeds, depth)?;
    let (mut direct, mut transitive): (Vec<TestRow>, Vec<TestRow>) =
        rows.into_iter().partition(|row| row.hops == 1);
    let suite = nodes.suite();

    let mut cut = None;
    if let Some(cap) = cap {
        let total = direct.len() + transitive.len();
        if total > cap {
            let keep_direct = direct.len().min(cap);
            let keep_transitive = cap - keep_direct;
            direct.truncate(keep_direct);
            transitive.truncate(keep_transitive);
            cut = Some(Cut {
                reason: CutReason::RowCap,
                kept: cap,
                dropped: total - cap,
            });
        }
    }

    let attributed = direct.len() + transitive.len();
    let warn =
        if warn_at_half && suite > 0 && attributed.saturating_mul(WHOLE_SUITE_DENOMINATOR) >= suite
        {
            Some(WholeSuite::new(attributed, suite))
        } else {
            None
        };

    let claimed: BTreeSet<&SymbolRef> = direct
        .iter()
        .chain(transitive.iter())
        .map(|row| &row.test.symbol)
        .collect();
    let mut unattributed: Vec<TestRef> = Vec::new();
    for id in unattributed_tests(conn, nodes)? {
        if let Some(reference) = nodes.test_ref(id)
            && !claimed.contains(&reference.symbol)
        {
            unattributed.push(reference);
        }
    }
    sort_refs(&mut unattributed);

    let mut spots = blind_spots(nodes, &seeds, &reached, fresh.commit.as_deref());
    let unresolved = unresolved_for(conn, &seed_projects(nodes, &seeds))?;
    spots.extend(cross_file_for_seeds(nodes, &seeds, &unresolved));
    spots.extend(truncated_for_seeds(nodes, &seeds, &unresolved));
    for (source, target, _kind) in reference_edges_into(conn, &seeds, &reached)? {
        let (Some(source_node), Some(target_node)) =
            (nodes.by_id.get(&source), nodes.by_id.get(&target))
        else {
            continue;
        };
        spots.push(BlindSpot::observed(
            BlindSpotKind::DispatchTable,
            format!("symbol:{}", source_node.symbol),
            format!(
                "`{}` names `{}` through a reference, not a call",
                source_node.human, target_node.human
            ),
        ));
    }
    spots.sort();
    spots.dedup();

    Ok(TestSelection {
        direct,
        transitive,
        unattributed,
        unknown: spots,
        graph_commit: fresh.commit,
        indexed_at_ms: fresh.indexed_at,
        age_ms: fresh.age,
        depth,
        clamped,
        no_limit: query.no_limit,
        suite,
        cut,
        warn,
        claim: CLAIM,
    })
}

/// Which tests can see a set of changed paths.
///
/// The documented entry point for a change. Each path is resolved to the
/// symbols of the file it names - a workspace-relative path joined through the
/// project's root, or a project-relative path when it names exactly one file -
/// and the union of those symbols is walked once. Unattributed tests are
/// always added, the attributed rows are capped at [`MAX_DIFF_TESTS`] with
/// [`CutReason::DiffCap`], and a path the graph does not hold is a named
/// [`BlindSpotKind::Unindexed`] row rather than a silent skip: a data file or a
/// language with no index is exactly how a change reaches a test without an
/// edge.
///
/// Without line information the whole file is the changed set. That is the
/// conservative direction: a symbol the diff did not touch may add rows, and a
/// row too many is a test that runs.
///
/// # Errors
///
/// As [`tests_of`], and the reader's own refusals.
pub fn tests_for_paths(
    root: impl AsRef<Path>,
    paths: &[String],
    head: Option<&str>,
) -> Result<TestSelection, GraphError> {
    let root = root.as_ref();
    let conn = queries::reader(root)?;
    let nodes = Nodes::load(&conn)?;
    let fresh = freshness(&conn, root, head)?;

    let mut symbols: Vec<SymbolRef> = Vec::new();
    let mut extra: Vec<BlindSpot> = Vec::new();
    for path in paths {
        let files = files_for_path(&conn, path)?;
        if files.is_empty() {
            extra.push(BlindSpot::observed(
                BlindSpotKind::Unindexed,
                path.clone(),
                "the path is not a file the graph indexed; a data file, a config file or a \
                 language with no index cannot be attributed"
                    .to_owned(),
            ));
            continue;
        }
        for file in files {
            for id in symbols_in_file(&conn, file)? {
                if let Some(node) = nodes.by_id.get(&id) {
                    symbols.push(node.symbol.clone());
                }
            }
        }
    }
    symbols.sort();
    symbols.dedup();

    // The diff has its own cap, so the per-symbol row cap is not applied: a
    // union of several files would otherwise be cut at the single-symbol bound
    // before the diff bound could name itself.
    let query = TestQuery::new(symbols);
    let mut selection = select(
        &conn,
        &nodes,
        &query,
        fresh,
        None,
        HalfSuiteWarning::Disabled,
    )?;
    selection.unknown.extend(extra);
    selection.unknown.sort();
    selection.unknown.dedup();

    let total = selection.direct.len() + selection.transitive.len();
    if total > MAX_DIFF_TESTS {
        let keep_direct = selection.direct.len().min(MAX_DIFF_TESTS);
        let keep_transitive = MAX_DIFF_TESTS - keep_direct;
        selection.direct.truncate(keep_direct);
        selection.transitive.truncate(keep_transitive);
        selection.cut = Some(Cut {
            reason: CutReason::DiffCap,
            kept: MAX_DIFF_TESTS,
            dropped: total - MAX_DIFF_TESTS,
        });
        selection.warn = None;
    }
    Ok(selection)
}

/// The file rows one changed path names.
fn files_for_path(conn: &Connection, path: &str) -> Result<Vec<i64>, GraphError> {
    let mut found = Vec::new();
    let mut statement = conn.prepare(FILES_FOR_PATH)?;
    let mut rows = statement.query(params![path])?;
    while let Some(row) = rows.next()? {
        found.push(row.get(0)?);
    }
    if !found.is_empty() {
        return Ok(found);
    }
    let mut statement = conn.prepare(FILES_FOR_ROOTED_PATH)?;
    let mut rows = statement.query(params![path])?;
    while let Some(row) = rows.next()? {
        found.push(row.get(0)?);
    }
    Ok(found)
}

fn symbols_in_file(conn: &Connection, file: i64) -> Result<Vec<i64>, GraphError> {
    let mut statement = conn.prepare(SYMBOLS_IN_FILE)?;
    let mut rows = statement.query(params![file])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(row.get(0)?);
    }
    Ok(found)
}

/// The symbols a test reaches, breadth-first, and the edge that left it.
///
/// `depth` is already clamped by the caller. The walk is breadth-first so the
/// first time a symbol is seen is the shortest route to it, and a test is
/// terminal: "a test reaches a test" is not a fact about what it exercises.
fn reach_from(
    conn: &Connection,
    nodes: &Nodes,
    id: i64,
    depth: u32,
) -> Result<Vec<SymbolRow>, GraphError> {
    // (hops, worst confidence, the edge kind that left the test)
    let mut state: BTreeMap<i64, (u32, Confidence, EdgeKind)> = BTreeMap::new();
    state.insert(id, (0, Confidence::Exact, EdgeKind::Calls));
    let mut layer: BTreeSet<i64> = BTreeSet::from([id]);
    for hop in 1..=depth {
        if layer.is_empty() {
            break;
        }
        let mut next: BTreeSet<i64> = BTreeSet::new();
        for link in links_from(conn, &layer)? {
            if !attributes(link.kind) {
                continue;
            }
            let Some(target) = nodes.by_id.get(&link.dst) else {
                continue;
            };
            if target.kind == SymbolKind::Test {
                continue;
            }
            let Some((_, parent_worst, first)) = state.get(&link.src).copied() else {
                continue;
            };
            let via = if link.src == id { link.kind } else { first };
            let candidate = (hop, worst(parent_worst, link.confidence), via);
            match state.get(&link.dst) {
                Some(existing) if (existing.0, existing.1) <= (candidate.0, candidate.1) => {}
                _ => {
                    state.insert(link.dst, candidate);
                    next.insert(link.dst);
                }
            }
        }
        layer = next;
    }
    let mut reached = Vec::new();
    for (symbol_id, (hops, confidence, via)) in state {
        if symbol_id == id {
            continue;
        }
        let Some(node) = nodes.by_id.get(&symbol_id) else {
            continue;
        };
        reached.push(SymbolRow {
            symbol: node.symbol.clone(),
            file: node.path.clone(),
            name: node.human.clone(),
            kind: node.kind,
            via,
            hops,
            confidence,
        });
    }
    reached.sort_by(|left, right| {
        (
            left.hops,
            left.file.as_str(),
            left.name.as_str(),
            left.via.tag(),
        )
            .cmp(&(
                right.hops,
                right.file.as_str(),
                right.name.as_str(),
                right.via.tag(),
            ))
    });
    Ok(reached)
}

/// The blind spots this test's reach leaves open.
fn reach_blind_spots(
    conn: &Connection,
    nodes: &Nodes,
    id: i64,
    reference: &TestRef,
    commit: Option<&str>,
) -> Result<Vec<BlindSpot>, GraphError> {
    let mut spots = blind_spots(nodes, &BTreeSet::from([id]), &BTreeMap::new(), commit);
    // The inverse question: what did *this test* name that the graph could not
    // place. The seed here is the test, so a name match would answer about the
    // test's own name; the writer's key is the honest join, and the project is
    // compared too because the key alone is project-local: two projects can
    // both hold `src/lib.rs#tests::t`.
    let project = reference.symbol.project().as_str();
    let unresolved = unresolved_for(conn, &BTreeSet::from([project]))?;
    for row in &unresolved.names {
        if row.project == project && row.from == reference.symbol.key() {
            spots.push(BlindSpot::observed(
                BlindSpotKind::CrossFile,
                format!("symbol:{}", reference.symbol),
                format!(
                    "this test names `{}`, which is not a definition the graph holds",
                    row.name
                ),
            ));
        }
    }
    // A capped file of this test's own says the answer may be missing a name.
    let file = reference.symbol.key().split('#').next().unwrap_or_default();
    for (owner, key) in &unresolved.truncated {
        let path = key
            .strip_prefix(crate::replen_graph::graph::UNRESOLVED_PREFIX)
            .and_then(|rest| rest.split_once(':'))
            .map_or("", |(_, path)| path);
        if owner == project && path == file {
            spots.push(BlindSpot::observed(
                BlindSpotKind::UnresolvedTruncated,
                format!("symbol:{}", reference.symbol),
                format!(
                    "`{file}` wrote more unresolved names than the {} the graph records; a \
                     name that would have matched may be missing",
                    crate::replen_graph::graph::UNRESOLVED_LIMIT
                ),
            ));
        }
    }
    for link in links_from(conn, &BTreeSet::from([id]))? {
        if !names_only(link.kind) {
            continue;
        }
        let Some(named) = nodes.by_id.get(&link.dst) else {
            continue;
        };
        spots.push(BlindSpot::observed(
            BlindSpotKind::DispatchTable,
            format!("symbol:{}", reference.symbol),
            format!(
                "`{}` names `{}` through a reference, not a call",
                reference.name, named.human
            ),
        ));
    }
    spots.sort();
    spots.dedup();
    Ok(spots)
}

/// The symbols one test reaches, read forwards from the test.
///
/// The inverse of [`tests_of`], for triage: a test failed, and this is what the
/// graph says it exercises. The test must be a [`SymbolKind::Test`] symbol;
/// anything else is [`GraphError::NotATest`] rather than an empty answer,
/// because "this function's reach" is a different question.
///
/// `head` is the commit the caller's tree is at, compared exactly as
/// [`tests_of`] compares it: a recorded index commit that differs is
/// [`GraphError::StaleGraph`], because a reach read from another tree is a
/// wrong answer about this one. `None` is unknown freshness, not a skip of a
/// check that could have run.
///
/// # Errors
///
/// [`GraphError::UnknownSymbol`], [`GraphError::NotATest`],
/// [`GraphError::StaleGraph`] when the index and the caller name different
/// commits, and the reader's own refusals.
pub fn symbols_of(
    root: impl AsRef<Path>,
    test: &SymbolRef,
    depth: u32,
    head: Option<&str>,
) -> Result<TestReach, GraphError> {
    let root = root.as_ref();
    let conn = queries::reader(root)?;
    let nodes = Nodes::load(&conn)?;
    let fresh = freshness(&conn, root, head)?;
    let Some(id) = nodes.by_ref.get(test).copied() else {
        return Err(GraphError::UnknownSymbol {
            project: test.project().to_string(),
            key: test.key().to_owned(),
        });
    };
    let Some(node) = nodes.by_id.get(&id) else {
        return Err(GraphError::UnknownSymbol {
            project: test.project().to_string(),
            key: test.key().to_owned(),
        });
    };
    if node.kind != SymbolKind::Test {
        return Err(GraphError::NotATest {
            symbol: test.to_string(),
        });
    }
    let Some(reference) = nodes.test_ref(id) else {
        return Err(GraphError::UnknownSymbol {
            project: test.project().to_string(),
            key: test.key().to_owned(),
        });
    };

    let depth = depth.clamp(1, MAX_DEPTH);
    let reached = reach_from(&conn, &nodes, id, depth)?;
    let spots = reach_blind_spots(&conn, &nodes, id, &reference, fresh.commit.as_deref())?;
    let unattributed = !links_from(&conn, &BTreeSet::from([id]))?
        .iter()
        .any(|link| {
            attributes(link.kind)
                && nodes
                    .by_id
                    .get(&link.dst)
                    .is_some_and(|target| target.kind != SymbolKind::Test)
        });

    Ok(TestReach {
        test: reference,
        reached,
        unattributed,
        unknown: spots,
        graph_commit: fresh.commit,
        indexed_at_ms: fresh.indexed_at,
        age_ms: fresh.age,
        depth,
        claim: CLAIM,
    })
}

const SYMBOLS: &str = "
SELECT s.id, s.project_id, s.key, s.human_key, s.kind, f.path, f.language, s.container
FROM symbols s JOIN files f ON f.id = s.file_id
ORDER BY s.project_id, f.path, s.start_line, s.key
LIMIT ?1";

const COMMIT: &str = "SELECT value FROM meta WHERE key = ?1";

const UNRESOLVED: &str = "SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2 ORDER BY key";

const FILES_FOR_PATH: &str = "SELECT id FROM files WHERE path = ?1 ORDER BY project_id";

const FILES_FOR_ROOTED_PATH: &str = "
SELECT f.id FROM files f JOIN projects p ON p.id = f.project_id
WHERE f.path = ?1
   OR p.root || '/' || f.path = ?1
   OR f.path = substr(?1, length(p.root) + 2)
ORDER BY f.project_id";

const SYMBOLS_IN_FILE: &str = "SELECT id FROM symbols WHERE file_id = ?1 ORDER BY id";
