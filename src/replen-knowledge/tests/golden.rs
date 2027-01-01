//! The golden retrieval corpus: a fixed index over committed source trees, and
//! the questions a human would ask of it.
//!
//! # Why a golden and not an assertion
//!
//! "The graph finds the symbol" is not falsifiable in isolation. A test that
//! asserts `search_symbols("store open")` returns one row passes for the wrong
//! row, passes after the query is quietly weakened, and passes while three
//! other queries have gone blind. So the corpus is committed, the questions are
//! committed, the expected answers are committed, and the measured numbers are
//! committed: a change in any of them is a diff a reviewer reads.
//!
//! # The measurement is the answer a caller gets
//!
//! The gate used to call `Graph::search_symbols` directly, which stopped being
//! honest the day `replen-knowledge` started ranking on top of it: the fusion's
//! tier cut cleared the three floors this file was waiting on, and the gate
//! still reported them as expected failures because it measured the raw search.
//! An improvement the gate cannot see is not measured. So [`measure_one`] calls
//! [`context_for_task`] on a scratch workspace built from the corpus and keeps
//! its symbol signal in answer order: the numbers below are the harness's
//! answer, cut at `K`, and a change to the fusion moves them.
//!
//! # Expected answers are symbol keys, never line numbers
//!
//! A symbol's identity is `project:path#qualified-name` - what
//! [`replen_base::replen_graph::SymbolRef`] displays and what the graph stores as
//! `(project_id, key)`. A line number would fail on every unrelated edit above
//! the definition and would say nothing about whether the right symbol was
//! found. A key survives the edit and names the thing.
//!
//! # Ambiguity is recorded, not resolved
//!
//! A query may legitimately have several answers - `open` names a method on two
//! types - so `expected` is a set. When the graph returns the whole set, recall
//! and precision are both 1.0 and the golden has pinned *which* candidates
//! survive. A query whose set shrinks or grows is a red gate, because the graph
//! is allowed to be ambiguous and is not allowed to be silently arbitrary.
//!
//! A query with an empty `expected` is the strongest claim in the file: the
//! graph must answer nothing. `legacy-migration-hook` names a symbol that only
//! a comment mentions, so a hit is a hit on a comment rather than on a
//! definition.
//!
//! # Precision and recall are reported separately, per query and in aggregate
//!
//! Recall is `found / expected`; precision is `found / returned`. A query that
//! returns forty symbols of which three are right has recall 1.0 and precision
//! 0.075, and a gate that printed only "pass" would hide it. `stray` lists what
//! precision paid for, and `ranks` records where in the result list each
//! expected symbol landed, so a retrieval change that demotes an answer is
//! visible even when it stays inside `k`.
//!
//! # What the baseline is
//!
//! `fixtures/golden/baseline.json` is the measured report of the last reviewed
//! run: per query `expected`, `found`, `returned`, `recall`, `precision`,
//! `ranks`, `missing`, `stray`, and the same totals in aggregate. The gate
//! fails on a *miss* (an expected symbol the graph did not return) and on any
//! difference from the baseline - a regression or an improvement, because both
//! are a change in what the graph answers and both must be reviewed. Regenerate
//! with
//!
//! ```text
//! cargo test -p replen-knowledge --test golden -- --ignored regenerate
//! ```
//!
//! and review the diff, exactly as `replen-extract`'s outlines are regenerated.
//!
//! The drift check is itself tested, because it is the whole ratchet: a
//! baseline nothing compares against is just a file. The control doctors one
//! committed *value* - not the measurement - and requires the finding to name
//! the query it moved, so deleting the comparison is a red suite rather than a
//! silent loss of the gate.
//!
//! # A floor per query, because a baseline can only see movement
//!
//! The baseline catches drift in both directions and it cannot tell a good
//! position from a bad one. A change that makes an answer worse, followed by a
//! regenerate, produces a new baseline, a green gate, and no record that
//! anything decayed: a ratchet with no floor records a slow decay as the new
//! normal.
//!
//! So every query carries `min_precision` and `min_recall` - what the graph
//! *should* answer, not what it answers today. The floor lives in
//! `queries.jsonl` and not in the baseline, so regenerating the baseline cannot
//! move it; `regenerate` refuses outright when a measured score is below a
//! floor, names the query, and writes nothing. The baseline may move. The floor
//! is a promise.
//!
//! Where today's score is below its floor the query is `xfail`, and its
//! `floor_note` says what would raise it. An `xfail` query is reported in the
//! digest and does not fail the gate until that work lands, and it is not
//! deleted, because a deleted query is a question nobody asks any more. An
//! `xfail` that starts meeting its floor is a red gate, so the marker cannot
//! become a hiding place either.
//!
//! # The index is built in a scratch workspace, from the corpus, every run
//!
//! There is no cached index and no fixture directory under `target/`: the
//! corpus under `fixtures/golden/corpus/` is real source, `replen-extract` reads
//! it, and the graph is written from the outlines in one batch. That is the
//! same row-producing path the indexer uses (`Outline::drafts`), so a golden
//! cannot pass on rows a real index would never write. `replen-index` itself is
//! not involved because it needs a workspace registry, and this gate is about
//! retrieval quality rather than about discovery.
//!
//! The graph is opened in a scratch workspace the test kit owns, and the corpus
//! is copied under it, because the measurement is the fused answer:
//! [`context_for_task`] reads the graph through a second connection and reads
//! excerpts from the workspace, so the answer the gate scores is the answer a
//! caller would get.
//!
//! # What the corpus covers, and what it cannot
//!
//! Three projects in three languages: `core` (Rust), `tooling` (Python) and
//! `web` (TypeScript). The shapes are the ones that break naive retrieval:
//!
//! - an overloaded name (`open` on two types), answered as a candidate set;
//! - a name that appears only in a comment, answered with nothing;
//! - a symbol reached through an import (`summarize` imported by `runner.py`,
//!   `send` imported by `client.ts`), where the answer is the definition in the
//!   other file and not the mention;
//! - a symbol in a second project (`render` in two projects), answered as a
//!   candidate set that spans both.
//!
//! Two limits are recorded rather than hidden. The graph's search is `ANDed`
//! token prefixes over a symbol's human key and signature, so a golden query is
//! task vocabulary ("store open"), not a sentence: a sentence's stopwords are
//! `ANDed` too and match nothing. And a golden records where each expected symbol
//! landed in the fused answer's symbol signal, not a fused score: the score
//! sums `1 / (60 + rank)` over signals, so it is not comparable across queries,
//! and the floor is about whether the definition is in the answer.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};

use replen_base::replen_extract::extract_path;
use replen_base::replen_graph::{FileSpec, Graph, ProjectKey, ProjectSpec, Snapshot};
use replen_base::replen_knowledge::context::{Budget, Filters, Signal, context_for_task};
use replen_base::replen_testkit::TempDir;
use serde::{Deserialize, Serialize};

/// How many results a query may return, for recall@k and precision@k.
const K: usize = 10;

/// How many tokens the fused answer is given while the golden measures ranking.
///
/// The golden measures ordering, not truncation: a budget small enough to cut
/// the answer would turn a ranking floor into a budget floor. `context.rs` owns
/// the envelope tests; here the answer is whole.
const ANSWER_BUDGET: usize = 100_000;

/// The corpus directory, under `fixtures/golden/`.
const CORPUS: &str = "corpus";

/// The query set, one JSON object per line.
const QUERIES: &str = "queries.jsonl";

/// The measured report of the last reviewed run.
const BASELINE: &str = "baseline.json";

/// The categories a query may carry.
///
/// Closed on purpose: a new category is a decision about what the corpus
/// measures, and it belongs in this list and in a diff rather than in a typo.
const CATEGORIES: &[&str] = &["ambiguous", "comment", "cross-project", "import", "task"];

/// One question in the corpus, as `queries.jsonl` spells it.
#[derive(Clone, Debug, Deserialize)]
struct Query {
    /// Stable name, used by every failure message.
    id: String,
    /// Which retrieval shape the query exercises.
    category: String,
    /// The language the answer is written in.
    language: String,
    /// The words a task would search for.
    #[serde(rename = "query")]
    text: String,
    /// The symbol keys a human would name, as `project:path#qualified`.
    #[serde(default)]
    expected: Vec<String>,
    /// The precision this query must reach, as a decision about what the graph
    /// should answer rather than a recording of what it answers. `found /
    /// returned`, on the same four-decimal scale the report prints.
    min_precision: f64,
    /// The recall this query must reach: `found / expected`.
    min_recall: f64,
    /// Whether the floor is unmet today, with the item that would meet it not
    /// yet landed. An `xfail` query is reported and does not fail the gate; it
    /// is never deleted, and it fails the gate the day it starts meeting its
    /// floor, because then the marker is stale.
    #[serde(default)]
    xfail: bool,
    /// Why the floor is what it is, and what would raise the score to it.
    /// Required for an `xfail`, where the answer is the whole point: a marker
    /// without a reason is an excuse.
    #[serde(default)]
    floor_note: String,
    /// Why the query is in the corpus.
    #[serde(default)]
    note: String,
}

/// What one query measured.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Measured {
    id: String,
    category: String,
    language: String,
    query: String,
    expected: usize,
    found: usize,
    returned: usize,
    recall: String,
    precision: String,
    /// Where each expected symbol landed, 1-based. Absent means it was not
    /// returned at all, which `missing` also says.
    ranks: BTreeMap<String, usize>,
    /// Expected symbols the graph did not return. Any entry is a red gate.
    missing: Vec<String>,
    /// Returned symbols nobody expected. Precision paid for them; they are a
    /// red gate only for a query that expected nothing.
    stray: Vec<String>,
}

/// The corpus-wide totals.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Totals {
    queries: usize,
    expected: usize,
    found: usize,
    returned: usize,
    recall: String,
    precision: String,
}

/// The committed report: every query, in file order, and the totals.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Baseline {
    k: usize,
    regenerate: String,
    queries: Vec<Measured>,
    total: Totals,
}

/// One file the harness indexes.
struct Fixture {
    /// The project slug, which is the corpus directory's name.
    project: String,
    /// The project-relative, slash-separated path the graph stores.
    path: String,
    /// The absolute path to read.
    file: PathBuf,
}

/// The built corpus: the scratch workspace, and the graph over it.
///
/// The workspace is kept alive for the whole test because it is where the
/// fused answer reads its sources from; dropping it would turn every excerpt
/// into a missing file and quietly change the answer the gate measures.
struct Corpus {
    /// The workspace the graph lives in, under the test kit's scratch root.
    workspace: TempDir,
    /// The graph the fused answer searches.
    graph: Graph,
}

// The test names carry a `golden_` prefix because the item's evidence command
// filters on it: `cargo test -p replen-knowledge -- golden`. A filter that matches
// no test is a green run that executed nothing, which is the same lie as a
// skip; `scripts/gates/retrieval.sh` refuses a run that printed no totals for
// exactly that reason.

#[test]
fn golden_corpus_answers_the_queries() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let measured = measure(&corpus, &queries)?;
    report(&measured, &queries)?;

    let committed = read_baseline()?;
    let findings = findings(&committed, &measured, &queries)?;
    assert!(
        findings.is_empty(),
        "the golden retrieval corpus does not hold:\n  {}",
        findings.join("\n  ")
    );
    Ok(())
}

/// The control: the harness must go red when an expectation is wrong.
///
/// A gate that cannot fail is worse than no gate, so the failure mode is a test
/// rather than a demonstration in a report. Two ways of being wrong are planted:
/// an expected symbol that does not exist, and a query that expected nothing
/// but returns something.
#[test]
fn golden_control_a_wrong_expectation_is_red() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let committed = read_baseline()?;

    let mut wrong = queries.clone();
    let planted = wrong
        .iter_mut()
        .find(|query| query.id == "store-open")
        .ok_or("the corpus has no `store-open` query to plant an error in")?;
    planted.expected = vec!["core:src/store.rs#NoSuchSymbol".to_owned()];
    let measured = measure(&corpus, &wrong)?;
    let problems = findings(&committed, &measured, &queries)?;
    assert!(
        problems
            .iter()
            .any(|finding| finding.contains("store-open") && finding.contains("NoSuchSymbol")),
        "a wrong expectation was not reported as a miss: {problems:?}"
    );

    let mut straying = queries.clone();
    let planted = straying
        .iter_mut()
        .find(|query| query.id == "legacy-migration-hook")
        .ok_or("the corpus has no empty query to plant an error in")?;
    planted.expected = Vec::new();
    planted.text = "store".to_owned();
    let measured = measure(&corpus, &straying)?;
    let problems = findings(&committed, &measured, &queries)?;
    assert!(
        problems
            .iter()
            .any(|finding| finding.contains("legacy-migration-hook")
                && finding.contains("expected nothing")),
        "a query that returned answers against an empty expectation was not reported: {problems:?}"
    );
    Ok(())
}

/// The control: the harness must go red when the committed baseline is wrong.
///
/// The other control plants a wrong *answer*, which proves the miss is
/// reported. It says nothing about the drift check, and the drift check is the
/// half that makes the corpus a ratchet: without it the measurement can change
/// and the suite stays green, which is a gate that has stopped reading its own
/// baseline. So this plants a wrong *baseline* - one committed value, moved -
/// and requires the finding to name the query it moved.
#[test]
fn golden_control_a_wrong_baseline_is_red() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let measured = measure(&corpus, &queries)?;
    let committed = read_baseline()?;

    // The committed report agrees with the measurement, so the only red this
    // control can produce is the one it plants.
    assert!(
        findings(&committed, &measured, &queries)?.is_empty(),
        "the committed baseline is already red, so this control proves nothing"
    );

    // One value, and only one: the baseline claims `flush-pending` returned two
    // rows where the measurement returns one, and says what precision that is.
    // The row stays internally consistent, so the red can only be the drift.
    let mut doctored = committed;
    let row = row_of(&mut doctored, "flush-pending")?;
    assert_eq!(row.returned, 1, "the corpus moved under this control");
    row.returned = 2;
    row.precision = precision(row.found, row.expected, row.returned);
    assert_eq!(row.precision, "0.5000");

    let problems = findings(&doctored, &measured, &queries)?;
    assert!(
        problems
            .iter()
            .any(|finding| finding.contains("differs from") && finding.contains("flush-pending")),
        "a baseline that disagrees with the measurement was not reported as drift: {problems:?}"
    );
    Ok(())
}

/// The control: a baseline doctored in `ranks` alone must name both ranks.
///
/// `golden_control_a_wrong_baseline_is_red` moves `returned`, which the drift
/// message printed. This one moves a *rank* and nothing else, which is the case
/// the message got wrong: recall, precision and returned are all unchanged, so a
/// message that prints them and not the rank reported
/// "recall 1.0000 -> 1.0000, precision 1.0000 -> 1.0000, returned 1 -> 1" -
/// three numbers that did not move, and the one that did, absent. The assertion
/// is two-sided: the finding must name both ranks, and it must not print a score
/// that did not change.
#[test]
fn golden_control_a_rank_only_drift_names_the_rank() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let measured = measure(&corpus, &queries)?;
    let committed = read_baseline()?;

    // The committed report agrees with the measurement, so the only red this
    // control can produce is the one it plants.
    assert!(
        findings(&committed, &measured, &queries)?.is_empty(),
        "the committed baseline is already red, so this control proves nothing"
    );

    // One value, and only one: where the answer landed. The counts and the
    // scores are the measurement's, so nothing but the rank can explain the red.
    let key = "core:src/store.rs#Store::open".to_owned();
    let mut doctored = committed;
    let row = row_of(&mut doctored, "store-open")?;
    assert_eq!(
        row.ranks.get(&key),
        Some(&1),
        "the corpus moved under this control"
    );
    row.ranks.insert(key.clone(), 3);

    let problems = findings(&doctored, &measured, &queries)?;
    let drift = problems
        .iter()
        .find(|finding| finding.contains("differs from") && finding.contains("store-open"))
        .ok_or_else(|| {
            format!("a baseline doctored in `ranks` alone was not reported as drift: {problems:?}")
        })?;
    assert!(
        drift.contains(&key),
        "the drift finding does not name the symbol whose rank moved: {drift}"
    );
    // The left value is the committed baseline's rank and the right is the
    // measurement's: the baseline claims 3, the run answered 1.
    assert!(
        drift.contains("3 -> 1"),
        "the drift finding does not name both ranks: {drift}"
    );
    assert!(
        !drift.contains("1.0000 -> 1.0000"),
        "the drift finding prints a score that did not move: {drift}"
    );
    Ok(())
}

/// The floor is a promise the baseline cannot see.
///
/// The baseline detects movement, so a decay that has already been regenerated
/// is invisible to it: the baseline moved and the gate is green. This plants a
/// *score*, not a baseline - the row is doctored and scored by the same
/// arithmetic the report uses, and the floor check, which is handed no baseline
/// at all, goes red on it.
#[test]
fn golden_floor_a_planted_score_below_its_floor_is_red() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let mut measured = measure(&corpus, &queries)?;

    // A query that meets its floor today, so nothing but the floor can explain
    // the red. One more stray takes `flush-pending` from 1.0000 to 0.5000.
    let row = row_of(&mut measured, "flush-pending")?;
    assert_eq!(
        row.precision, "1.0000",
        "the corpus moved under this control"
    );
    plant_decay(row, 1);
    assert_eq!(row.precision, "0.5000");

    let breaches = floor_breaches(&queries, &measured)?;
    assert!(
        breaches
            .iter()
            .any(|breach| breach.contains("flush-pending") && breach.contains("0.5000")),
        "a score below its own floor was not reported: {breaches:?}"
    );

    // The baseline is blind to it by construction: a regenerate would have
    // written exactly this report, so there is nothing left to drift from.
    let regenerated = measured.clone();
    assert!(
        drift_findings(&regenerated, &measured).is_empty(),
        "the drift check saw the planted score, so this control proves nothing about the floor"
    );
    // The gate as a whole is still red, and the floor is what caught it.
    let problems = findings(&regenerated, &measured, &queries)?;
    assert!(
        problems
            .iter()
            .any(|finding| finding.contains("flush-pending")),
        "the gate stayed green over a planted decay: {problems:?}"
    );

    // And the committed corpus is untouched: the planting lived in this scope.
    let clean = measure(&corpus, &queries)?;
    assert!(
        floor_breaches(&queries, &clean)?.is_empty(),
        "the corpus itself is below a floor, so this control proves nothing"
    );
    Ok(())
}

/// An unmet floor on an `xfail` query is reported, and does not fail the gate.
///
/// Two claims, one on each side of the marker. The committed corpus's `xfail`
/// queries are honest - below their floor today, with a `floor_note` saying
/// what would raise them - and the mechanism itself is proved by planting a
/// marker on a decayed row: the same row is red until the query records the
/// gap, and green afterwards, which is what "reported, not hidden" means.
#[test]
fn golden_floor_an_xfail_query_is_reported_not_deleted() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let measured = measure(&corpus, &queries)?;

    for query in queries.iter().filter(|query| query.xfail) {
        assert!(
            !query.floor_note.trim().is_empty(),
            "query `{}` is `xfail` and does not say what would raise it",
            query.id
        );
        let row = measured
            .queries
            .iter()
            .find(|row| row.id == query.id)
            .ok_or_else(|| format!("query `{}` has no measured row", query.id))?;
        assert_eq!(
            standing(query, row)?,
            Standing::ExpectedFailure,
            "query `{}` is marked `xfail` but is not below its floor (recall {} precision {}), \
             so the marker is stale and must go",
            query.id,
            row.recall,
            row.precision
        );
    }

    // The mechanism, planted. One more stray takes `flush-pending` below its
    // floor; the query is not `xfail`, so the gate is red and names it.
    let mut decayed = measured;
    plant_decay(row_of(&mut decayed, "flush-pending")?, 1);
    let row = decayed
        .queries
        .iter()
        .find(|row| row.id == "flush-pending")
        .ok_or("the doctored report lost `flush-pending`")?;
    let query = queries
        .iter()
        .find(|query| query.id == "flush-pending")
        .ok_or("the corpus has no `flush-pending` query")?;
    assert_eq!(standing(query, row)?, Standing::Below);
    assert!(
        floor_breaches(&queries, &decayed)?
            .iter()
            .any(|breach| breach.contains("flush-pending")),
        "a score below its floor was not a breach"
    );

    // Record the gap in the query, and the same row stops failing the gate:
    // it reports, it does not pass silently, and it is not deleted.
    let mut marked = queries;
    let planted = marked
        .iter_mut()
        .find(|query| query.id == "flush-pending")
        .ok_or("the corpus has no `flush-pending` query")?;
    planted.xfail = true;
    planted.floor_note = "planted by the control".to_owned();
    assert_eq!(standing(planted, row)?, Standing::ExpectedFailure);
    assert!(
        floor_breaches(&marked, &decayed)?.is_empty(),
        "an `xfail` query still failed the gate"
    );
    assert!(
        stale_xfails(&marked, &decayed)?.is_empty(),
        "a marker on a query that is genuinely below its floor was called stale"
    );
    // The doctored report is its own baseline, so the only thing that could be
    // red here is the floor - and it is green, because the gap is recorded.
    assert!(
        findings(&decayed, &decayed, &marked)?.is_empty(),
        "a recorded gap still failed the gate"
    );
    Ok(())
}

/// A stale `xfail` is red, and the finding names the query.
///
/// `golden_floor_an_xfail_query_is_reported_not_deleted` proves the marker is
/// *not* called stale while the query is genuinely below its floor - which an
/// empty `stale_xfails` satisfies. The other half is what makes `xfail` a loan
/// rather than a hiding place: the day the score reaches the floor the marker
/// has to go, so this marks a query that already meets its floor and requires
/// the report to name it.
#[test]
fn golden_floor_a_stale_xfail_is_red() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let measured = measure(&corpus, &queries)?;

    // `cache-evict` meets its floor at 1.0000, so the marker planted here is
    // the only thing wrong with it.
    let mut marked = queries;
    let planted = marked
        .iter_mut()
        .find(|query| query.id == "cache-evict")
        .ok_or("the corpus has no `cache-evict` query")?;
    planted.xfail = true;
    planted.floor_note = "planted by the control".to_owned();

    let stale = stale_xfails(&marked, &measured)?;
    assert_eq!(
        stale.len(),
        1,
        "one marker was planted and {stale:?} were reported"
    );
    assert!(
        stale[0].contains("cache-evict"),
        "a stale `xfail` was reported without naming the query: {stale:?}"
    );

    // And the gate as a whole goes red on it, so the marker cannot be kept
    // while the score passes.
    let problems = findings(&measured, &measured, &marked)?;
    assert!(
        problems
            .iter()
            .any(|finding| finding.contains("cache-evict")),
        "a stale `xfail` left the gate green: {problems:?}"
    );
    Ok(())
}

/// A regenerate may move the baseline. It may not move a floor.
///
/// The test drives [`write_baseline`] itself, at a path under the fixture root,
/// rather than calling the guard and trusting that the ignored `regenerate` uses
/// it: a guard the writer does not consult is a promise nobody keeps. Two halves,
/// so neither can pass for the wrong reason - an accepted report is written
/// (otherwise "wrote nothing" is satisfied by a function that does nothing), and
/// a decayed one is refused by name with the path still empty.
#[test]
fn golden_floor_a_regenerate_cannot_lower_one() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let fixture = replen_base::replen_testkit::TempDir::new("golden-regenerate")?;
    let accepted = fixture.join("accepted.json");
    let refused = fixture.join("refused.json");

    // The committed corpus regenerates cleanly: an `xfail` is a recorded gap,
    // not a wedge in the gate.
    let committed = measure(&corpus, &queries)?;
    write_baseline(&queries, &committed, &accepted)?;
    let written = std::fs::read_to_string(&accepted)
        .map_err(|error| format!("the writer accepted the corpus and wrote nothing: {error}"))?;
    assert!(
        written.contains("\"flush-pending\"") && written.ends_with("}\n"),
        "the writer accepted the corpus and did not write the report"
    );

    // A decayed measurement is refused, by name, and nothing is written.
    let mut decayed = measure(&corpus, &queries)?;
    plant_decay(row_of(&mut decayed, "flush-pending")?, 1);
    let Some(refusal) = write_baseline(&queries, &decayed, &refused).err() else {
        return Err("a regenerate accepted a score below the floor it promises".into());
    };
    let message = refusal.to_string();
    assert!(
        message.contains("flush-pending"),
        "the refusal does not name the query it refused: {message}"
    );
    assert!(
        message.contains("0.5000"),
        "the refusal does not say what it measured: {message}"
    );
    assert!(
        !refused.exists(),
        "the regenerate refused the decay and wrote the baseline anyway: {}",
        refused.display()
    );
    Ok(())
}

/// The index is built from the corpus, not from anything the host holds.
#[test]
fn golden_corpus_index_is_deterministic() -> Result<(), Box<dyn Error>> {
    let (first, _) = corpus()?;
    let (second, _) = corpus()?;
    assert_eq!(
        first.graph.canonical_fingerprint()?,
        second.graph.canonical_fingerprint()?,
        "two builds of the same corpus produced different graphs"
    );
    Ok(())
}

/// Every query is well formed, and the corpus it asks about is the corpus here.
#[test]
fn golden_every_query_is_well_formed() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    let mut languages: BTreeSet<String> = BTreeSet::new();
    for fixture in fixtures()? {
        if let Some(language) = replen_base::replen_extract::Language::from_path(&fixture.path) {
            languages.insert(language.name().to_owned());
        }
    }
    for query in &queries {
        assert!(ids.insert(&query.id), "duplicate query id `{}`", query.id);
        assert!(
            CATEGORIES.contains(&query.category.as_str()),
            "query `{}` has category `{}`, which is not one of {CATEGORIES:?}",
            query.id,
            query.category
        );
        assert!(
            languages.contains(&query.language),
            "query `{}` names language `{}`, which the corpus does not hold ({languages:?})",
            query.id,
            query.language
        );
        assert!(
            !query.text.trim().is_empty(),
            "query `{}` has no words to search for",
            query.id
        );
        assert!(
            !query.note.trim().is_empty(),
            "query `{}` does not say why it is in the corpus",
            query.id
        );
        // A floor of zero is not a floor: it is the absence of one, spelled
        // like a decision.
        for (name, floor) in [
            ("min_precision", query.min_precision),
            ("min_recall", query.min_recall),
        ] {
            assert!(
                floor > 0.0 && floor <= 1.0,
                "query `{}` has `{name}` {floor}, which is not a score above 0 and at most 1",
                query.id
            );
        }
        assert!(
            !query.xfail || !query.floor_note.trim().is_empty(),
            "query `{}` is `xfail` and its `floor_note` does not say what would raise it, \
             so the marker is an excuse rather than a decision",
            query.id
        );
        for key in &query.expected {
            assert!(
                SymbolKey::parse(key).is_ok(),
                "query `{}` expects `{key}`, which is not a `project:path#qualified` key",
                query.id
            );
        }
    }
    assert!(
        queries.len() >= 10,
        "the corpus is too thin to measure anything: {} queries",
        queries.len()
    );
    assert!(
        queries.iter().any(|query| query.expected.is_empty()),
        "the corpus has no query whose expected answer is empty, so nothing proves \
         the gate can fail on a hit it did not want"
    );
    assert!(
        queries
            .iter()
            .any(|query| query.category == "ambiguous" && query.expected.len() > 1),
        "the corpus has no ambiguous query with more than one candidate"
    );
    // A search that returns nothing is a query the answer cannot serve at all,
    // and a corpus full of them would measure the harness's optimism.
    for query in &queries {
        let returned = symbol_answer(&corpus, &query.text)?;
        assert!(
            !returned.is_empty() || query.expected.is_empty(),
            "query `{}` (`{}`) returns nothing at all, so it measures no retrieval",
            query.id,
            query.text
        );
    }
    Ok(())
}

/// Rewrite the baseline from the current tree. Ignored: it is a deliberate act,
/// and the diff it produces is the review.
///
/// It rewrites `baseline.json` and never `queries.jsonl`, so it cannot lower a
/// floor by construction. What it can do is record a decayed score as the new
/// normal, so [`write_baseline`] refuses when a measured score is below a floor
/// and names the query: the baseline may move, the floor is a promise. Lowering
/// a floor is a reviewed edit to the query, which is the only place it lives.
#[test]
#[ignore = "rewrites the committed baseline; run it on purpose and review the diff"]
fn regenerate() -> Result<(), Box<dyn Error>> {
    let (corpus, queries) = corpus()?;
    let measured = measure(&corpus, &queries)?;
    write_baseline(&queries, &measured, &golden_dir().join(BASELINE))
}

/// Write `measured` to `path` as the new baseline, unless it records a decay.
///
/// The guard lives inside the writer rather than beside its one caller, so "a
/// regenerate cannot lower a floor" is a property of writing a baseline at all:
/// a second caller added later cannot skip it, and the test that proves the
/// refusal drives the same function the ignored `regenerate` does. A guard that
/// only the ignored path consults is a guard no test can see.
fn write_baseline(
    queries: &[Query],
    measured: &Baseline,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    refuse_to_lower_a_floor(queries, measured)?;
    let text = format!("{}\n", serde_json::to_string_pretty(measured)?);
    std::fs::write(path, text)?;
    Ok(())
}

/// The regenerate guard: refuse to write a baseline that falls below a floor.
///
/// An `xfail` query is a gap somebody has already written down, so it does not
/// block a regenerate; a query that is not `xfail` and measures below its floor
/// is a decay nobody has agreed to.
fn refuse_to_lower_a_floor(queries: &[Query], measured: &Baseline) -> Result<(), Box<dyn Error>> {
    let breaches = floor_breaches(queries, measured)?;
    if breaches.is_empty() {
        return Ok(());
    }
    Err(format!(
        "refusing to write {BASELINE}: {} query/queries measure below the floor they \
         promise, and writing them would record the decay as the new normal.\n  {}\n\
         Fix the retrieval, or lower the floor in {QUERIES} in a reviewed diff: a \
         regenerate may move the baseline and may not move a promise.",
        breaches.len(),
        breaches.join("\n  ")
    )
    .into())
}

/// The corpus directory, beside this crate.
fn golden_dir() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-knowledge"))
        .join("../../fixtures/golden")
}

/// Read the query set.
fn read_queries() -> Result<Vec<Query>, Box<dyn Error>> {
    let path = golden_dir().join(QUERIES);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut queries = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let query: Query = serde_json::from_str(line)
            .map_err(|error| format!("{}:{}: {error}", path.display(), number + 1))?;
        queries.push(query);
    }
    Ok(queries)
}

/// Read the committed baseline.
fn read_baseline() -> Result<Baseline, Box<dyn Error>> {
    let path = golden_dir().join(BASELINE);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(serde_json::from_str(&text)?)
}

/// Every file in the corpus, ordered by project and then by path.
///
/// An unknown extension is an error, not a skip: a fixture nobody indexes is a
/// fixture whose expectations would fail for a reason that looks like a
/// retrieval defect.
fn fixtures() -> Result<Vec<Fixture>, Box<dyn Error>> {
    let root = golden_dir().join(CORPUS);
    let mut projects: Vec<PathBuf> = std::fs::read_dir(&root)
        .map_err(|error| format!("cannot read {}: {error}", root.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    projects.sort();
    assert!(
        projects.len() >= 2,
        "the corpus needs a second project: a symbol in another project is one of \
         the shapes this gate exists to measure"
    );

    let mut found = Vec::new();
    for project in projects {
        let Some(slug) = project.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let mut files = Vec::new();
        walk(&project, "", &mut files)?;
        assert!(!files.is_empty(), "project `{slug}` has no files to index");
        for (path, file) in files {
            found.push(Fixture {
                project: slug.to_owned(),
                path,
                file,
            });
        }
    }
    Ok(found)
}

/// Collect `(relative path, absolute path)` pairs under `directory`.
fn walk(
    directory: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), Box<dyn Error>> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(directory)
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    for entry in entries {
        let Some(name) = entry.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let relative = format!("{prefix}{name}");
        if entry.is_dir() {
            walk(&entry, &format!("{relative}/"), out)?;
        } else {
            out.push((relative, entry));
        }
    }
    Ok(())
}

/// Build the corpus into a scratch workspace, and read the query set.
///
/// The project root is the project slug and each source is written under it,
/// because [`context_for_task`] joins a project root and a graph path to read
/// an excerpt: a graph with no source beneath its roots would answer without
/// the code leg, and the gate would measure a thinner answer than a caller
/// gets.
fn corpus() -> Result<(Corpus, Vec<Query>), Box<dyn Error>> {
    let fixtures = fixtures()?;
    let workspace = TempDir::new("golden-corpus")?;
    let mut batch = Snapshot::new();
    let mut projects: BTreeSet<String> = BTreeSet::new();

    for fixture in &fixtures {
        let language =
            replen_base::replen_extract::Language::from_path(&fixture.path).ok_or_else(|| {
                format!(
                    "{} has an extension no extractor reads, so nothing indexes it",
                    fixture.path
                )
            })?;
        let project = ProjectKey::parse(&fixture.project)?;
        if projects.insert(fixture.project.clone()) {
            batch.project(ProjectSpec::new(
                project.clone(),
                fixture.project.clone(),
                fixture.project.clone(),
            )?);
        }
        let source = std::fs::read_to_string(&fixture.file)
            .map_err(|error| format!("cannot read {}: {error}", fixture.file.display()))?;
        let outline = extract_path(&fixture.path, &source)?;
        assert_eq!(
            outline.language,
            language,
            "{} was read as {} but names itself {}",
            fixture.path,
            language.name(),
            outline.language.name()
        );
        assert_eq!(
            outline.errors, 0,
            "{} has {} syntax errors, so its outline is a partial answer",
            fixture.path, outline.errors
        );
        let destination = workspace.join(&fixture.project).join(&fixture.path);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&destination, &source)?;
        let file = FileSpec::new(
            &project,
            fixture.path.clone(),
            outline.language.name(),
            content_hash(&source),
        )?
        .sized(source.len() as u64)?;
        outline.drafts(&project)?.append_to(&mut batch, &file);
    }

    let mut graph = Graph::open_in(workspace.path())?;
    let counts = graph.write(&batch)?;
    assert!(counts.symbols > 0, "the corpus produced no symbols");
    Ok((Corpus { workspace, graph }, read_queries()?))
}

/// The symbol keys the fused answer returns for `query`, best first, at most
/// `K`.
///
/// The symbol signal is the one the corpus actually expected answers from: a
/// note, a code excerpt or a neighbour the walk reached is a different claim,
/// and counting one as a symbol hit would let a graph edge satisfy a query
/// about a name. The answer order is the fused order, so a symbol the walk also
/// reached sorts above a symbol only the search found.
fn symbol_answer(corpus: &Corpus, query: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let answer = context_for_task(
        &corpus.graph,
        corpus.workspace.path(),
        query,
        &Filters::new(),
        Budget::new(ANSWER_BUDGET),
    )?;
    Ok(answer
        .items
        .iter()
        .filter(|item| item.why.iter().any(|why| why.signal == Signal::Symbol))
        .take(K)
        .map(|item| item.id.clone())
        .collect())
}

/// Run every query against the fused answer.
fn measure(corpus: &Corpus, queries: &[Query]) -> Result<Baseline, Box<dyn Error>> {
    let mut measured = Vec::new();
    for query in queries {
        measured.push(measure_one(corpus, query)?);
    }
    let expected: usize = measured.iter().map(|one| one.expected).sum();
    let found: usize = measured.iter().map(|one| one.found).sum();
    let returned: usize = measured.iter().map(|one| one.returned).sum();
    Ok(Baseline {
        k: K,
        regenerate: "cargo test -p replen-knowledge --test golden -- --ignored regenerate"
            .to_owned(),
        total: Totals {
            queries: measured.len(),
            expected,
            found,
            returned,
            recall: recall(found, expected, returned),
            precision: precision(found, expected, returned),
        },
        queries: measured,
    })
}

/// Run one query and score it against the fused answer.
fn measure_one(corpus: &Corpus, query: &Query) -> Result<Measured, Box<dyn Error>> {
    let expected: BTreeSet<&str> = query.expected.iter().map(String::as_str).collect();
    let returned = symbol_answer(corpus, &query.text)?;

    let mut ranks = BTreeMap::new();
    for (position, key) in returned.iter().enumerate() {
        if expected.contains(key.as_str()) {
            ranks.insert(key.clone(), position + 1);
        }
    }
    let found = ranks.len();
    let missing: Vec<String> = expected
        .iter()
        .filter(|key| !ranks.contains_key(**key))
        .map(|key| (*key).to_owned())
        .collect();
    let stray: Vec<String> = returned
        .iter()
        .filter(|key| !expected.contains(key.as_str()))
        .cloned()
        .collect();

    Ok(Measured {
        id: query.id.clone(),
        category: query.category.clone(),
        language: query.language.clone(),
        query: query.text.clone(),
        expected: expected.len(),
        found,
        returned: returned.len(),
        recall: recall(found, expected.len(), returned.len()),
        precision: precision(found, expected.len(), returned.len()),
        ranks,
        missing,
        stray,
    })
}

/// A count as an `f64`, saturating rather than silently losing mantissa bits.
///
/// The corpus counts are far below the point where the conversion matters;
/// writing it out keeps the ratio's arithmetic exact for every count a corpus
/// can hold.
fn count_as_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

/// `found / expected`, with the empty cases named rather than divided by zero.
///
/// An expectation of nothing is satisfied only by a return of nothing: the
/// graph must not answer for a name no file defines.
fn recall(found: usize, expected: usize, returned: usize) -> String {
    if expected == 0 {
        return if returned == 0 {
            "1.0000".to_owned()
        } else {
            "0.0000".to_owned()
        };
    }
    format!("{:.4}", count_as_f64(found) / count_as_f64(expected))
}

/// `found / returned`. A return of nothing is perfect only when nothing was
/// expected.
fn precision(found: usize, expected: usize, returned: usize) -> String {
    if returned == 0 {
        return if expected == 0 {
            "1.0000".to_owned()
        } else {
            "0.0000".to_owned()
        };
    }
    format!("{:.4}", count_as_f64(found) / count_as_f64(returned))
}

/// What is wrong with `measured`, against the committed baseline and the floors.
///
/// Empty means the gate is green. The order is the order of severity: a miss is
/// a defect, a floor breach is a promise broken, a stale `xfail` is a marker
/// that has to go, and drift from the baseline is a change nobody has reviewed
/// yet.
fn findings(
    committed: &Baseline,
    measured: &Baseline,
    queries: &[Query],
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut found = answer_findings(measured);
    found.extend(floor_breaches(queries, measured)?);
    found.extend(stale_xfails(queries, measured)?);
    found.extend(drift_findings(committed, measured));
    Ok(found)
}

/// The findings that read the measurement alone: a miss, and an answer where
/// nothing was expected.
fn answer_findings(measured: &Baseline) -> Vec<String> {
    let mut found = Vec::new();
    for query in &measured.queries {
        for key in &query.missing {
            found.push(format!(
                "query `{}` (`{}`) is missing `{key}`; it returned [{}]",
                query.id,
                query.query,
                query.stray.join(", ")
            ));
        }
        if query.expected == 0 && !query.stray.is_empty() {
            found.push(format!(
                "query `{}` (`{}`) expected nothing and returned [{}]",
                query.id,
                query.query,
                query.stray.join(", ")
            ));
        }
    }
    found
}

/// Every query that measures below its own floor, and is not `xfail`.
///
/// This is the check the baseline cannot do. It reads the query set and the
/// measurement, and it is handed no baseline at all, so a score that was
/// regenerated into the baseline is still a breach here.
fn floor_breaches(queries: &[Query], measured: &Baseline) -> Result<Vec<String>, Box<dyn Error>> {
    let mut found = Vec::new();
    for query in queries {
        let row = measured
            .queries
            .iter()
            .find(|row| row.id == query.id)
            .ok_or_else(|| {
                format!(
                    "query `{}` has a floor and the report has no row for it",
                    query.id
                )
            })?;
        if standing(query, row)? != Standing::Below {
            continue;
        }
        let precision_floor = floor_units(query.min_precision)?;
        let recall_floor = floor_units(query.min_recall)?;
        found.push(format!(
            "query `{}` (`{}`) measured recall {} precision {} below its floor \
             recall {} precision {}; it returned [{}]",
            query.id,
            query.text,
            row.recall,
            row.precision,
            format_score(recall_floor),
            format_score(precision_floor),
            row.stray.join(", ")
        ));
    }
    Ok(found)
}

/// The `xfail` markers that have gone stale, because the score reached the
/// floor they were waiting for.
///
/// An `xfail` is a recorded gap, not a permanent exemption: the day the ranking
/// lands, the marker must be removed and the floor becomes a gate like any
/// other. Without this, `xfail` would be the next place to hide a decay.
fn stale_xfails(queries: &[Query], measured: &Baseline) -> Result<Vec<String>, Box<dyn Error>> {
    let mut found = Vec::new();
    for query in queries.iter().filter(|query| query.xfail) {
        let row = measured
            .queries
            .iter()
            .find(|row| row.id == query.id)
            .ok_or_else(|| format!("query `{}` has no measured row", query.id))?;
        if standing(query, row)? != Standing::Met {
            continue;
        }
        found.push(format!(
            "query `{}` is marked `xfail` but meets its floor (recall {} precision {} \
             against its floor recall {} precision {}); remove the marker and its \
             `floor_note`, or the marker becomes a place to hide a query that now passes",
            query.id,
            row.recall,
            row.precision,
            format_score(floor_units(query.min_recall)?),
            format_score(floor_units(query.min_precision)?)
        ));
    }
    Ok(found)
}

/// Whether one measured row reaches its query's floors, and what that means.
///
/// One function decides this, and the digest, the breach check and the stale
/// `xfail` check all read it, so they cannot disagree about whether a query is
/// passing, excused, or red.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// At or above both floors.
    Met,
    /// Below a floor, with the gap recorded in the query as `xfail`.
    ExpectedFailure,
    /// Below a floor with nothing recording it. A red gate.
    Below,
}

impl Standing {
    /// How the digest prints it.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Met => "ok",
            Self::ExpectedFailure => "xfail",
            Self::Below => "BELOW FLOOR",
        }
    }
}

/// Where `row` stands against its query's floors.
fn standing(query: &Query, row: &Measured) -> Result<Standing, Box<dyn Error>> {
    let met = score(&row.precision)? >= floor_units(query.min_precision)?
        && score(&row.recall)? >= floor_units(query.min_recall)?;
    Ok(match (met, query.xfail) {
        (true, _) => Standing::Met,
        (false, true) => Standing::ExpectedFailure,
        (false, false) => Standing::Below,
    })
}

/// The drift findings: the measured report is not the committed one.
fn drift_findings(committed: &Baseline, measured: &Baseline) -> Vec<String> {
    if committed == measured {
        return Vec::new();
    }
    vec![
        format!(
            "the measured report differs from {}: {}",
            BASELINE,
            first_difference(committed, measured)
        ),
        "run `cargo test -p replen-knowledge --test golden -- --ignored regenerate` and \
         review the diff"
            .to_owned(),
    ]
}

/// A printed score as a count of ten-thousandths.
///
/// Integer arithmetic, because the report prints four decimals and a floor is
/// written to the same scale: `0.5000` against a floor of `0.5` must be an
/// exact tie, and `0.1428` must not pass a floor of `0.1429` on a float
/// comparison that rounds in the wrong direction.
fn score(text: &str) -> Result<i64, Box<dyn Error>> {
    let Some((whole, fraction)) = text.split_once('.') else {
        return Err(format!("`{text}` is not a score").into());
    };
    let whole: i64 = whole
        .parse()
        .map_err(|_| format!("`{text}` is not a score"))?;
    let mut scaled = 0i64;
    let mut digits = fraction.chars();
    for _ in 0..4 {
        let digit = digits
            .next()
            .and_then(|digit| digit.to_digit(10))
            .unwrap_or(0);
        scaled = scaled * 10 + i64::from(digit);
    }
    Ok(whole * 10_000 + scaled)
}

/// A floor, on the same scale as a printed score.
fn floor_units(value: f64) -> Result<i64, Box<dyn Error>> {
    score(&format!("{value:.4}"))
}

/// A score from its ten-thousandths, so a message prints what it compared.
fn format_score(units: i64) -> String {
    format!("{}.{:04}", units / 10_000, units % 10_000)
}

/// Plant a decay in one measured row: `extra` more stray symbols, and the score
/// the report would print for them.
///
/// The row stays internally consistent - `returned`, `stray` and `precision`
/// agree with each other - so the only thing that can explain a red is the
/// floor, and not an arithmetic contradiction the reader has to guess at.
fn plant_decay(row: &mut Measured, extra: usize) {
    for index in 0..extra {
        row.stray.push(format!("planted:src/decay.rs#Stray{index}"));
    }
    row.returned += extra;
    row.precision = precision(row.found, row.expected, row.returned);
}

/// One measured row, by query id.
fn row_of<'a>(measured: &'a mut Baseline, id: &str) -> Result<&'a mut Measured, Box<dyn Error>> {
    measured
        .queries
        .iter_mut()
        .find(|row| row.id == id)
        .ok_or_else(|| format!("the report has no row for query `{id}`").into())
}

/// Name the first place two reports differ, so a regression names its query.
///
/// Only the fields that moved are printed. This used to print `recall`,
/// `precision` and `returned` unconditionally, so a baseline doctored in `ranks`
/// alone - one query's expected symbol moved from rank 1 to rank 3, with every
/// count and score untouched - produced
///
/// ```text
/// query `store-open` recall 1.0000 -> 1.0000, precision 1.0000 -> 1.0000, returned 1 -> 1
/// ```
///
/// three numbers that did not change, and the one field that did, absent. A
/// drift finding that names nothing that moved sends the reader to diff the
/// baseline by hand to learn what the gate already knew. So a field is printed
/// only when its two values differ, and a field this message has no shape for is
/// printed as its name and both values rather than left out.
fn first_difference(committed: &Baseline, measured: &Baseline) -> String {
    if committed.total != measured.total {
        return format!(
            "total {}",
            moved_totals(&committed.total, &measured.total).join(", ")
        );
    }
    for (before, after) in committed.queries.iter().zip(&measured.queries) {
        if before != after {
            let mut moved = moved_row(before, after);
            if moved.is_empty() {
                // A field `moved_row` does not know about. It cannot happen with
                // the fields `Measured` has today; a field added later lands here
                // rather than printing an empty finding, and both rows are shown
                // so the reader can see what moved.
                moved.push(format!("{before:?} -> {after:?}"));
            }
            return format!("query `{}` {}", after.id, moved.join(", "));
        }
    }
    if committed.queries.len() != measured.queries.len() {
        return format!(
            "{} queries -> {} queries",
            committed.queries.len(),
            measured.queries.len()
        );
    }
    let mut moved = Vec::new();
    if committed.k != measured.k {
        moved.push(format!("k {} -> {}", committed.k, measured.k));
    }
    note_change(
        &mut moved,
        "regenerate",
        &committed.regenerate,
        &measured.regenerate,
    );
    if moved.is_empty() {
        "the header differs".to_owned()
    } else {
        moved.join(", ")
    }
}

/// Push `name before -> after` for one field, when its two values differ.
///
/// A field that did not move is not printed: the finding's job is to name the
/// change, and a list that carries the unchanged values buries it.
fn note_change(moved: &mut Vec<String>, name: &str, before: &str, after: &str) {
    if before != after {
        moved.push(format!("{name} {before} -> {after}"));
    }
}

/// The totals that moved, each as `name before -> after`.
fn moved_totals(before: &Totals, after: &Totals) -> Vec<String> {
    let mut moved = Vec::new();
    note_change(
        &mut moved,
        "queries",
        &before.queries.to_string(),
        &after.queries.to_string(),
    );
    note_change(
        &mut moved,
        "expected",
        &before.expected.to_string(),
        &after.expected.to_string(),
    );
    note_change(
        &mut moved,
        "found",
        &before.found.to_string(),
        &after.found.to_string(),
    );
    note_change(
        &mut moved,
        "returned",
        &before.returned.to_string(),
        &after.returned.to_string(),
    );
    note_change(&mut moved, "recall", &before.recall, &after.recall);
    note_change(&mut moved, "precision", &before.precision, &after.precision);
    moved
}

/// The fields of one row that moved, each as `name before -> after`.
///
/// `ranks` is reported per expected symbol, because the map is where a
/// retrieval change that stays inside `k` shows up: an answer that is still
/// returned but demoted moves one number, and printing the map whole would make
/// the reader find it.
fn moved_row(before: &Measured, after: &Measured) -> Vec<String> {
    let mut moved = Vec::new();
    note_change(&mut moved, "id", &before.id, &after.id);
    note_change(&mut moved, "category", &before.category, &after.category);
    note_change(&mut moved, "language", &before.language, &after.language);
    note_change(&mut moved, "query", &before.query, &after.query);
    note_change(
        &mut moved,
        "expected",
        &before.expected.to_string(),
        &after.expected.to_string(),
    );
    note_change(
        &mut moved,
        "found",
        &before.found.to_string(),
        &after.found.to_string(),
    );
    note_change(
        &mut moved,
        "returned",
        &before.returned.to_string(),
        &after.returned.to_string(),
    );
    note_change(&mut moved, "recall", &before.recall, &after.recall);
    note_change(&mut moved, "precision", &before.precision, &after.precision);
    note_change(
        &mut moved,
        "missing",
        &before.missing.join(", "),
        &after.missing.join(", "),
    );
    note_change(
        &mut moved,
        "stray",
        &before.stray.join(", "),
        &after.stray.join(", "),
    );
    let mut keys: BTreeSet<&str> = before.ranks.keys().map(String::as_str).collect();
    keys.extend(after.ranks.keys().map(String::as_str));
    for key in keys {
        let old = before.ranks.get(key);
        let new = after.ranks.get(key);
        if old != new {
            moved.push(format!(
                "rank {key} {} -> {}",
                rank_text(old),
                rank_text(new)
            ));
        }
    }
    moved
}

/// A rank as the finding prints it: the position, or `absent` for a symbol that
/// is no longer returned.
fn rank_text(rank: Option<&usize>) -> String {
    rank.map_or_else(|| "absent".to_owned(), usize::to_string)
}

/// Print the digest the gate shows: one line per query with its floor and where
/// it stands against it, then the totals.
///
/// The floor is printed next to the score on purpose. A digest that printed
/// only the score would show a query at 0.1429 and leave the reader to guess
/// whether that is the target or the defect; a query below its floor says so in
/// words, and an `xfail` says so too, so an unmet floor is reported and never
/// silently passes.
fn report(measured: &Baseline, queries: &[Query]) -> Result<(), Box<dyn Error>> {
    let mut met = 0;
    let mut expected_failures = 0;
    let mut breaches = 0;
    for row in &measured.queries {
        let query = queries
            .iter()
            .find(|query| query.id == row.id)
            .ok_or_else(|| format!("query `{}` is measured but not declared", row.id))?;
        let standing = standing(query, row)?;
        match standing {
            Standing::Met => met += 1,
            Standing::ExpectedFailure => expected_failures += 1,
            Standing::Below => breaches += 1,
        }
        println!(
            "retrieval query {:<28} recall {} precision {} returned {} ranks {} \
             floor recall {} precision {} {}",
            row.id,
            row.recall,
            row.precision,
            row.returned,
            if row.ranks.is_empty() {
                "-".to_owned()
            } else {
                row.ranks
                    .values()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            },
            format_score(floor_units(query.min_recall)?),
            format_score(floor_units(query.min_precision)?),
            standing.as_str()
        );
    }
    println!(
        "retrieval total recall {} precision {} queries {} expected {} found {} returned {} \
         floors met {} xfail {} below {}",
        measured.total.recall,
        measured.total.precision,
        measured.total.queries,
        measured.total.expected,
        measured.total.found,
        measured.total.returned,
        met,
        expected_failures,
        breaches
    );
    Ok(())
}

/// A symbol key as `queries.jsonl` spells it: `project:path#qualified`.
struct SymbolKey;

impl SymbolKey {
    /// Whether `text` has the shape of a key. The graph is the authority on
    /// whether the symbol exists; this is the authority on the spelling.
    fn parse(text: &str) -> Result<(), String> {
        let Some((project, key)) = text.split_once(':') else {
            return Err(format!("`{text}` has no `project:` prefix"));
        };
        let Some((path, qualified)) = key.split_once('#') else {
            return Err(format!("`{text}` has no `path#qualified` body"));
        };
        if ProjectKey::parse(project).is_err() {
            return Err(format!("`{project}` is not a project slug"));
        }
        if path.is_empty() || qualified.is_empty() {
            return Err(format!("`{text}` has an empty path or name"));
        }
        Ok(())
    }
}

/// A deterministic content hash, which the graph stores and never computes.
///
/// FNV-1a rather than blake3: the graph only needs a non-empty identity for the
/// row, and this gate measures retrieval, not hashing.
fn content_hash(source: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in source.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}
