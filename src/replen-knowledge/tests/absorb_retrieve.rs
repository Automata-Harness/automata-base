//! The corpus retrieval answers with ranks, provenance and a stated budget
//! (X7.9c).
//!
//! Every test is named `absorb_retrieve_*` so the item's evidence command -
//! `cargo test -p replen-knowledge --locked -- absorb_retrieve` - selects exactly
//! this suite. A filter that matches no test is a green run that executed
//! nothing, which is the same lie as a skip.
//!
//! # What the suite claims, and how each claim can go red
//!
//! - a query answers with excerpts whose path, anchor, line and hash are the
//!   ones the index recorded, and whose text is the section's;
//! - the best coverage tier wins, so the sections that carry one of two query
//!   words do not dilute the answer, and what the cut removed is counted;
//! - a budget is a prefix of the ranking and names every excerpt it cut, proved
//!   by a budget that is too small for the ranking it is given;
//! - a document whose bytes the store does not hold is flagged stale rather
//!   than served as current;
//! - the store is read through [`CorpusIndex::load`], so another revision is
//!   refused and a workspace with no store is told to build one;
//! - a store's directory that is a dangling symbolic link is refused, and the
//!   recovery that every refusal names cannot act through it either - the
//!   check-then-act door X7.9b's reviewer opened;
//! - a file reached through two roots is answered once, because the index keys
//!   a document by its content hash;
//! - one document's surplus sections are demoted, not dropped;
//! - an id-shaped query is a lookup and outranks every match;
//! - two searches over one corpus answer the same bytes;
//! - the thirteen committed golden questions are answered by *this* retrieval
//!   over the committed golden corpus, at document granularity, with the
//!   numbers printed rather than asserted away.
//!
//! # The golden set, and why it is measured at document granularity
//!
//! `fixtures/golden/queries.jsonl` is `H8.2`'s set: thirteen questions whose
//! expected answers are symbol keys (`project:path#qualified-name`), scored by
//! `scripts/gates/retrieval.sh` against `context_for_task`'s fusion over a code
//! graph. This retrieval's unit is a document section, so it cannot answer a
//! symbol key: `legacy_migration_hook` is named in a comment and defines
//! nothing, and a document index cannot tell that mention from a definition -
//! only the code graph can. So the golden is answered here at the granularity
//! this retrieval has: every expected symbol's **document** must be found, and
//! the recall and precision that produces are printed, with the symbol-level
//! floor beside them. A document-level precision below a symbol-level floor is
//! reported, never fixed by lowering the floor: the floor is the fusion's
//! promise and this suite does not own it.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};

use replen_base::replen_knowledge::absorb_corpus::{Corpus, CorpusDeclaration};
use replen_base::replen_knowledge::absorb_index::{CorpusIndex, IndexDefect};
use replen_base::replen_knowledge::absorb_retrieve::{
    Answer, ID_SCORE, RetrievalDefect, retrieve, search,
};
use replen_base::replen_knowledge::context::Budget;
use replen_base::replen_testkit::TempDir;
use serde::Deserialize;

type Fallible<T> = Result<T, Box<dyn Error>>;

/// The revision the fixture stores are built at.
const REVISION: &str = "rev-1";

/// A budget large enough that nothing is cut, for the tests that measure the
/// ranking rather than the bound.
const OPEN_BUDGET: usize = 100_000;

/// A declaration shaped like `corpus.json` under the marker, over two roots.
const DECLARATION: &str = r#"{
  "version": 1,
  "derived_index": "index",
  "roots": [
    {"id": "records", "path": "records", "kind": "adr",
     "include": ["**/*.md"], "exclude": []},
    {"id": "docs", "path": "docs", "kind": "wiki",
     "include": ["**/*.md"], "exclude": []}
  ]
}"#;

/// The same declaration with a third root that is a link to `records`, so one
/// file is reached under two ids - the case X7.9b's index answers by content
/// hash.
const DECLARATION_WITH_ALIAS: &str = r#"{
  "version": 1,
  "derived_index": "index",
  "roots": [
    {"id": "records", "path": "records", "kind": "adr",
     "include": ["**/*.md"], "exclude": []},
    {"id": "alias", "path": "docs/alias", "kind": "adr",
     "include": ["**/*.md"], "exclude": []},
    {"id": "docs", "path": "docs", "kind": "wiki",
     "include": ["**/*.md"], "exclude": []}
  ]
}"#;

/// A decision record: two sections, both about the store, one of them carrying
/// a second query word.
const RECORD: &str = "\
# ADR-0001: The store

## Context

The store is one file on disk.

## Decision

The store is written whole, and a rebuild writes it again.
";

/// A page whose sections are the three shapes the ranking has to tell apart: a
/// heading that names the query's subject, a body that carries both words, and
/// a section that carries only one.
const GUIDE: &str = "\
# The retrieval guide

## Budget

A budget says what it dropped, and the answer names every excerpt it cut.

## Ranking

Coverage is the tier, and the tier is decided before any rank is assigned.

## Store

The store is read once, through the index.
";

/// One document with five sections that all carry one word, so the per-document
/// cap has a surplus to demote.
const MANY: &str = "\
# Alpha

## Alpha one

Alpha.

## Alpha two

Alpha.

## Alpha three

Alpha.

## Alpha four

Alpha.
";

/// A second document with one section that carries the same word, ranked after
/// every section of [`MANY`] by the path tie-break.
const ZULU: &str = "\
# Alpha

Alpha.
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

/// A workspace holding the record and the guide.
fn fixture(label: &str) -> Fallible<(TempDir, CorpusDeclaration)> {
    let fixture = TempDir::new(label)?;
    write(fixture.path(), "records/0001-a.md", RECORD)?;
    write(fixture.path(), "docs/guide.md", GUIDE)?;
    Ok((fixture, CorpusDeclaration::parse(DECLARATION)?))
}

/// Builds and stores the index for a fixture, and answers it.
fn indexed(
    fixture: &TempDir,
    declaration: &CorpusDeclaration,
    revision: &str,
) -> Fallible<CorpusIndex> {
    let corpus = Corpus::read(fixture.path(), declaration)?;
    let index = CorpusIndex::build(&corpus, revision);
    index.store(fixture.path(), declaration)?;
    Ok(index)
}

/// One query against a fixture, through the store's own load path.
fn answer(
    fixture: &TempDir,
    declaration: &CorpusDeclaration,
    query: &str,
    budget: usize,
) -> Fallible<Answer> {
    Ok(retrieve(
        fixture.path(),
        declaration,
        REVISION,
        query,
        Budget::new(budget),
    )?)
}

#[test]
fn absorb_retrieve_a_query_answers_with_provenance() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-retrieve-provenance")?;
    indexed(&fixture, &declaration, REVISION)?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let answer = answer(&fixture, &declaration, "budget dropped", OPEN_BUDGET)?;

    assert!(!answer.excerpts.is_empty(), "{}", answer.digest());
    let first = &answer.excerpts[0];
    assert_eq!(first.id, "docs/guide.md#budget");
    assert_eq!(first.rank, 1);
    assert_eq!(first.provenance.path, "docs/guide.md");
    assert_eq!(first.provenance.anchor, "budget");
    assert_eq!(
        first.provenance.id(),
        first.id,
        "the provenance's id is the excerpt's"
    );
    assert_eq!(answer.revision, REVISION);

    // The line and the hash are the ones the source has, and the store recorded
    // - the answer is not guessing them from a path at query time.
    let document = corpus
        .document("docs/guide.md")
        .ok_or("the corpus lost the guide")?;
    let section = document
        .section("budget")
        .ok_or("the corpus lost the budget section")?;
    assert_eq!(first.provenance.line, section.line);
    assert_eq!(first.provenance.content_hash, document.content_hash);
    assert_eq!(
        first.provenance,
        document.provenance(section),
        "a current excerpt's provenance is the corpus's, because the store agrees with it"
    );
    assert!(first.text.contains("dropped"), "{}", first.text);
    assert!(!first.stale, "an unchanged document was served stale");

    // Every excerpt carries all four, not only the first.
    for excerpt in &answer.excerpts {
        assert!(!excerpt.provenance.path.is_empty(), "{}", answer.digest());
        assert!(
            !excerpt.provenance.content_hash.is_empty(),
            "{}",
            answer.digest()
        );
        assert!(excerpt.provenance.line > 0);
        assert_eq!(excerpt.provenance.id(), excerpt.id);
        assert_eq!(
            excerpt.tokens,
            excerpt.text.len().div_ceil(4).max(1) + excerpt.id.len().div_ceil(4).max(1)
        );
    }
    Ok(())
}

#[test]
fn absorb_retrieve_the_best_coverage_tier_wins() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-retrieve-tier")?;
    indexed(&fixture, &declaration, REVISION)?;
    let answer = answer(&fixture, &declaration, "store file", OPEN_BUDGET)?;

    // Only one section carries both words; every section that carries one of
    // them is the noise a precision floor measures.
    assert_eq!(answer.excerpts[0].id, "records/0001-a.md#context");
    assert_eq!(answer.excerpts.len(), 1, "{}", answer.digest());
    assert!(
        answer
            .excerpts
            .iter()
            .all(|excerpt| excerpt.id != "docs/guide.md#store"),
        "a one-word section survived a two-word query: {}",
        answer.digest()
    );
    // And what the cut removed is counted rather than silently dropped.
    assert_eq!(
        answer.filtered,
        3,
        "the three sections below the tier were not counted: {}",
        answer.digest()
    );
    Ok(())
}

#[test]
fn absorb_retrieve_a_budget_names_what_it_dropped() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-retrieve-budget")?;
    indexed(&fixture, &declaration, REVISION)?;

    // `store` reaches four sections. One token admits none of them, so the
    // answer is empty and every cut excerpt is named.
    let starved = answer(&fixture, &declaration, "store", 1)?;
    assert!(starved.excerpts.is_empty(), "{}", starved.digest());
    assert!(starved.truncated());
    assert_eq!(starved.total, 4, "{}", starved.digest());
    assert_eq!(starved.dropped.len(), starved.total);
    assert!(
        starved
            .dropped
            .iter()
            .any(|id| id == "records/0001-a.md#context"),
        "the dropped list does not name the sections it cut: {:?}",
        starved.dropped
    );

    // A budget of exactly the best excerpt's cost admits exactly it, and names
    // the rest.
    let whole = answer(&fixture, &declaration, "store", OPEN_BUDGET)?;
    assert_eq!(whole.excerpts.len(), whole.total, "{}", whole.digest());
    let cost = whole.excerpts[0].tokens;
    let exact = answer(&fixture, &declaration, "store", cost)?;
    assert_eq!(exact.excerpts.len(), 1, "{}", exact.digest());
    assert_eq!(exact.used, cost);
    assert_eq!(exact.total, whole.total);
    assert_eq!(exact.dropped.len(), whole.total - 1);
    assert_eq!(
        exact.dropped[0], whole.excerpts[1].id,
        "the first dropped excerpt is the second of the ranking"
    );
    // A zero budget is a legal budget: an empty answer that says so.
    let none = answer(&fixture, &declaration, "store", 0)?;
    assert!(none.excerpts.is_empty(), "{}", none.digest());
    assert_eq!(none.dropped.len(), none.total);
    Ok(())
}

#[test]
fn absorb_retrieve_a_stale_document_is_flagged() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-retrieve-stale")?;
    let index = indexed(&fixture, &declaration, REVISION)?;

    // The guide changes after the store was written, so the store's hash for it
    // is no longer the source's.
    write(
        fixture.path(),
        "docs/guide.md",
        &format!("{GUIDE}A line the index has not seen.\n"),
    )?;
    let changed = answer(&fixture, &declaration, "budget dropped", OPEN_BUDGET)?;
    let first = changed.excerpts.first().ok_or_else(|| {
        format!(
            "the changed document answered nothing: {}",
            changed.digest()
        )
    })?;
    assert_eq!(first.id, "docs/guide.md#budget");
    assert!(
        first.stale,
        "the store does not hold these bytes and the excerpt does not say so"
    );
    assert!(
        index.document(&first.provenance.content_hash).is_none(),
        "a stale excerpt carried the store's hash rather than the source's"
    );

    // The record did not change, so its answer is current.
    let current = answer(&fixture, &declaration, "store file", OPEN_BUDGET)?;
    let record = current
        .excerpts
        .first()
        .ok_or_else(|| format!("the record answered nothing: {}", current.digest()))?;
    assert_eq!(record.id, "records/0001-a.md#context");
    assert!(!record.stale, "an unchanged document was served stale");
    Ok(())
}

#[test]
fn absorb_retrieve_the_store_is_read_through_the_revision_guard() -> Fallible<()> {
    let (built, declaration) = fixture("absorb-retrieve-revision")?;
    indexed(&built, &declaration, "rev-1")?;

    let refused = retrieve(
        built.path(),
        &declaration,
        "rev-2",
        "store",
        Budget::new(OPEN_BUDGET),
    )
    .err()
    .ok_or("a store built at another revision answered a query")?;
    assert_eq!(refused.code(), "state.conflict");
    assert!(
        matches!(
            refused,
            RetrievalDefect::Index(IndexDefect::StaleIndex { .. })
        ),
        "{refused:?}"
    );
    let message = refused.to_string();
    assert!(
        message.contains("rev-1") && message.contains("rev-2"),
        "the refusal does not name both revisions: {message}"
    );

    // A workspace with no store is told to build one, rather than answered from
    // a corpus the index never saw.
    let (bare, bare_declaration) = fixture("absorb-retrieve-no-store")?;
    let missing = retrieve(
        bare.path(),
        &bare_declaration,
        REVISION,
        "store",
        Budget::new(OPEN_BUDGET),
    )
    .err()
    .ok_or("a workspace with no store answered a query")?;
    assert_eq!(missing.code(), "path.not_found");
    assert!(
        matches!(
            missing,
            RetrievalDefect::Index(IndexDefect::MissingStore { .. })
        ),
        "{missing:?}"
    );
    Ok(())
}

#[test]
fn absorb_retrieve_a_dangling_store_link_is_refused() -> Fallible<()> {
    // X7.9b's reviewer's second door: `index` is a link whose target is not
    // there, so `canonicalize` answers `NotFound`, the containment check passes
    // on the rejoined name, `store` dies at `create_dir_all` with `EEXIST`, and
    // `discard` used to answer `Ok(false)` while the planted link survived. The
    // read path refuses it now, by name, and the recovery does not pretend it
    // acted.
    let (fixture, declaration) = fixture("absorb-retrieve-dangling")?;
    let nowhere = fixture.path().join("nowhere");
    std::os::unix::fs::symlink(&nowhere, fixture.path().join("index"))?;

    let refused = retrieve(
        fixture.path(),
        &declaration,
        REVISION,
        "store",
        Budget::new(OPEN_BUDGET),
    )
    .err()
    .ok_or("a store behind a dangling link answered a query")?;
    assert_eq!(refused.code(), "path.invalid");
    let message = refused.to_string();
    assert!(
        message.contains("symbolic link"),
        "the refusal does not say what it refused: {message}"
    );
    assert!(
        message.contains("index"),
        "the refusal does not name the link: {message}"
    );

    // The recovery every refusal in this module names cannot act through the
    // link, and says so instead of answering "there was nothing to remove".
    let discard = CorpusIndex::discard(fixture.path(), &declaration);
    assert!(
        discard.is_err(),
        "discard answered {discard:?} through a dangling link, so the planted link survived silently"
    );
    assert!(
        fixture.path().join("index").is_symlink(),
        "the link is gone, so this test proves nothing"
    );
    Ok(())
}

#[test]
fn absorb_retrieve_a_file_reached_through_two_roots_is_answered_once() -> Fallible<()> {
    let fixture = TempDir::new("absorb-retrieve-alias")?;
    write(fixture.path(), "records/0001-a.md", RECORD)?;
    write(fixture.path(), "docs/guide.md", GUIDE)?;
    std::os::unix::fs::symlink(
        fixture.path().join("records"),
        fixture.path().join("docs/alias"),
    )?;
    let declaration = CorpusDeclaration::parse(DECLARATION_WITH_ALIAS)?;
    indexed(&fixture, &declaration, REVISION)?;

    let answer = answer(&fixture, &declaration, "store file", OPEN_BUDGET)?;
    // One file, two names: the answer keeps the best-ranked name and counts the
    // other rather than answering twice for the same bytes.
    assert_eq!(answer.excerpts.len(), 1, "{}", answer.digest());
    assert_eq!(answer.merged, 1, "{}", answer.digest());
    assert_eq!(
        answer.excerpts[0].provenance.path, "docs/alias/0001-a.md",
        "the tie-break is the path, so the alias answers"
    );
    Ok(())
}

#[test]
fn absorb_retrieve_a_document_s_surplus_sections_are_demoted() -> Fallible<()> {
    let fixture = TempDir::new("absorb-retrieve-demote")?;
    write(fixture.path(), "records/0001-a.md", RECORD)?;
    write(fixture.path(), "docs/many.md", MANY)?;
    write(fixture.path(), "docs/zulu.md", ZULU)?;
    let declaration = CorpusDeclaration::parse(DECLARATION)?;
    indexed(&fixture, &declaration, REVISION)?;

    let answer = answer(&fixture, &declaration, "alpha", OPEN_BUDGET)?;
    let order: Vec<&str> = answer
        .excerpts
        .iter()
        .map(|excerpt| excerpt.provenance.path.as_str())
        .collect();
    // `many` ranks above `zulu` by path, and its first two sections keep their
    // rank; its surplus moves behind `zulu`, which would otherwise be tenth.
    assert_eq!(
        order,
        vec![
            "docs/many.md",
            "docs/many.md",
            "docs/zulu.md",
            "docs/many.md",
            "docs/many.md",
            "docs/many.md",
        ],
        "{}",
        answer.digest()
    );
    // Demotion is not a drop: the total still counts every section.
    assert_eq!(answer.total, 6, "{}", answer.digest());
    assert!(!answer.truncated(), "{}", answer.digest());
    Ok(())
}

#[test]
fn absorb_retrieve_an_id_shaped_query_is_a_lookup() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-retrieve-lookup")?;
    indexed(&fixture, &declaration, REVISION)?;

    let section = answer(&fixture, &declaration, "docs/guide.md#ranking", OPEN_BUDGET)?;
    assert_eq!(
        section.excerpts.first().map(|excerpt| excerpt.id.as_str()),
        Some("docs/guide.md#ranking"),
        "{}",
        section.digest()
    );
    assert_eq!(section.excerpts[0].score, ID_SCORE);

    // A document's id answers its first section: where a reader starts.
    let document = answer(&fixture, &declaration, "records/0001-a.md", OPEN_BUDGET)?;
    assert_eq!(
        document.excerpts.first().map(|excerpt| excerpt.id.as_str()),
        Some("records/0001-a.md#adr-0001-the-store"),
        "{}",
        document.digest()
    );
    assert_eq!(document.excerpts[0].score, ID_SCORE);

    // The lookup's score is the guarantee, not a coincidence of the term
    // count: `ID_SCORE` is what the answer says when the caller named the
    // section, and no term score reaches it.
    for query in ["docs/guide.md#ranking", "records/0001-a.md#decision"] {
        let named = answer(&fixture, &declaration, query, OPEN_BUDGET)?;
        let first = named
            .excerpts
            .first()
            .ok_or_else(|| format!("`{query}` answered nothing: {}", named.digest()))?;
        assert_eq!(first.id, query, "{}", named.digest());
        assert_eq!(
            first.score, ID_SCORE,
            "`{query}` was not answered as a lookup"
        );
    }
    Ok(())
}

#[test]
fn absorb_retrieve_two_searches_of_one_corpus_answer_the_same_bytes() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-retrieve-determinism")?;
    let index = indexed(&fixture, &declaration, REVISION)?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let first = search(&corpus, &index, "store budget", Budget::new(20));
    let second = search(&corpus, &index, "store budget", Budget::new(20));
    assert_eq!(
        first, second,
        "two searches of one corpus answered differently"
    );
    // The bound is exercised here too: twenty tokens cannot hold every section
    // the query reaches, so the answer says what it cut rather than pretending
    // it fitted.
    assert!(
        first.truncated(),
        "the fixture did not exceed its budget: {}",
        first.digest()
    );
    assert_eq!(first.total, first.excerpts.len() + first.dropped.len());
    Ok(())
}

// ------------------------------------------------------------ the golden set

/// How many results the golden is scored at, the same `k` the gate uses.
const K: usize = 10;

/// A budget large enough that the golden measures the ranking, not the bound.
///
/// The golden measures ordering: a budget small enough to cut the answer would
/// turn a ranking claim into a budget claim, and the budget has its own tests.
const ANSWER_BUDGET: usize = 100_000;

/// The root the golden corpus is read under, so a document's id is
/// `corpus/<project>/<path>`.
const GOLDEN_ROOT: &str = "corpus";

/// The declaration the golden corpus is read under: every file, as one root.
///
/// The golden corpus is source code in three languages, not the Markdown
/// `corpus.json` under the marker declares, so it is read as `other` documents. That is the
/// point of the granularity note in this file's header: the unit here is a
/// document, whatever the document holds.
const GOLDEN_DECLARATION: &str = r#"{
  "version": 1,
  "derived_index": "index",
  "roots": [
    {"id": "corpus", "path": "corpus", "kind": "other",
     "include": ["**/*"], "exclude": []}
  ]
}"#;

/// One question in the committed golden set, as `queries.jsonl` spells it.
#[derive(Clone, Debug, Deserialize)]
struct GoldenQuery {
    /// Stable name, used by every printed line.
    id: String,
    /// The words a task would search for.
    #[serde(rename = "query")]
    text: String,
    /// The symbol keys a human would name.
    #[serde(default)]
    expected: Vec<String>,
    /// The symbol-level recall floor `H8.2` pinned.
    min_recall: f64,
    /// The symbol-level precision floor `H8.2` pinned.
    min_precision: f64,
}

/// What one golden query measured at document granularity.
#[derive(Clone, Debug)]
struct Measured {
    id: String,
    expected: usize,
    found: usize,
    returned: usize,
    ranks: BTreeMap<String, usize>,
    missing: Vec<String>,
    stray: Vec<String>,
    recall_floor: f64,
    precision_floor: f64,
}

impl Measured {
    /// `found / expected`, with the empty case named rather than divided by zero.
    fn recall(&self) -> f64 {
        if self.expected == 0 {
            return if self.returned == 0 { 1.0 } else { 0.0 };
        }
        ratio(self.found, self.expected)
    }

    /// `found / returned`.
    fn precision(&self) -> f64 {
        if self.returned == 0 {
            return if self.expected == 0 { 1.0 } else { 0.0 };
        }
        ratio(self.found, self.returned)
    }

    /// Whether the document-level score is below the symbol-level floor.
    ///
    /// Reported, never asserted: the floor is a promise about symbols and this
    /// retrieval answers documents, so a comparison is a fact about the two
    /// granularities rather than a defect in either.
    fn below_floor(&self) -> bool {
        self.recall() + f64::EPSILON < self.recall_floor
            || self.precision() + f64::EPSILON < self.precision_floor
    }
}

/// `found / of` as a float, saturating rather than losing mantissa bits.
fn ratio(found: usize, of: usize) -> f64 {
    let found = f64::from(u32::try_from(found).unwrap_or(u32::MAX));
    let of = f64::from(u32::try_from(of).unwrap_or(u32::MAX));
    found / of
}

/// The golden directory, beside this crate.
fn golden_dir() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-knowledge"))
        .join("../../fixtures/golden")
}

/// The committed query set.
fn golden_queries() -> Fallible<Vec<GoldenQuery>> {
    let path = golden_dir().join("queries.jsonl");
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut queries = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let query: GoldenQuery = serde_json::from_str(line)
            .map_err(|error| format!("{}:{}: {error}", path.display(), number + 1))?;
        queries.push(query);
    }
    assert!(
        queries.len() >= 10,
        "the golden set is too thin to measure anything: {} queries",
        queries.len()
    );
    Ok(queries)
}

/// The document an expected symbol key names.
///
/// `project:path#qualified` names a symbol in `path`; the document this
/// retrieval can answer with is `corpus/project/path`, which is the id the
/// golden corpus's single root gives it.
fn document_of(key: &str) -> Option<String> {
    let (project, rest) = key.split_once(':')?;
    let path = rest.split('#').next()?;
    Some(format!("{GOLDEN_ROOT}/{project}/{path}"))
}

/// Copies the committed golden corpus into a scratch workspace.
fn copy_tree(from: &Path, to: &Path) -> Fallible<()> {
    std::fs::create_dir_all(to)?;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(from)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    for entry in entries {
        let Some(name) = entry.file_name() else {
            continue;
        };
        if entry.is_dir() {
            copy_tree(&entry, &to.join(name))?;
        } else {
            std::fs::copy(&entry, to.join(name))?;
        }
    }
    Ok(())
}

/// Builds the committed golden corpus into a scratch workspace, and reads the
/// committed questions.
fn golden_fixture() -> Fallible<(TempDir, CorpusDeclaration, CorpusIndex, Vec<GoldenQuery>)> {
    let fixture = TempDir::new("absorb-retrieve-golden")?;
    copy_tree(&golden_dir().join("corpus"), &fixture.path().join("corpus"))?;
    let declaration = CorpusDeclaration::parse(GOLDEN_DECLARATION)?;
    let index = indexed(&fixture, &declaration, REVISION)?;
    Ok((fixture, declaration, index, golden_queries()?))
}

/// Scores every query against this retrieval, at document granularity.
fn measure_all(corpus: &Corpus, index: &CorpusIndex, queries: &[GoldenQuery]) -> Vec<Measured> {
    queries
        .iter()
        .map(|query| {
            let expected: BTreeSet<String> = query
                .expected
                .iter()
                .filter_map(|key| document_of(key))
                .collect();
            let answer = search(corpus, index, &query.text, Budget::new(ANSWER_BUDGET));
            // The unit is a document, so a document's second section is not a
            // second result: the answer is collapsed to the first section of
            // each document, in rank order.
            let mut returned: Vec<String> = Vec::new();
            for excerpt in &answer.excerpts {
                if returned.len() == K {
                    break;
                }
                if !returned.contains(&excerpt.provenance.path) {
                    returned.push(excerpt.provenance.path.clone());
                }
            }
            let mut ranks: BTreeMap<String, usize> = BTreeMap::new();
            for (position, document) in returned.iter().enumerate() {
                if expected.contains(document) {
                    ranks.insert(document.clone(), position + 1);
                }
            }
            let missing: Vec<String> = expected
                .iter()
                .filter(|document| !ranks.contains_key(*document))
                .cloned()
                .collect();
            let stray: Vec<String> = returned
                .iter()
                .filter(|document| !expected.contains(*document))
                .cloned()
                .collect();
            Measured {
                id: query.id.clone(),
                expected: expected.len(),
                found: ranks.len(),
                returned: returned.len(),
                ranks,
                missing,
                stray,
                recall_floor: query.min_recall,
                precision_floor: query.min_precision,
            }
        })
        .collect()
}

/// The thirteen golden questions, answered by this retrieval.
///
/// The claim asserted is the one this retrieval can make: every expected
/// symbol's document is in the answer. The scores are printed, per query and in
/// aggregate, beside the symbol-level floor, so a document-level shortfall is
/// visible rather than argued away.
#[test]
fn absorb_retrieve_the_golden_queries_are_answered_by_this_retrieval() -> Fallible<()> {
    let (fixture, declaration, index, queries) = golden_fixture()?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let measured = measure_all(&corpus, &index, &queries);

    for row in &measured {
        println!(
            "retrieval-golden {}: recall {:.4} precision {:.4} found {} of {} expected, \
             returned {}, ranks {:?}, missing {:?}, stray {:?}, symbol floor recall {:.4} \
             precision {:.4}{}",
            row.id,
            row.recall(),
            row.precision(),
            row.found,
            row.expected,
            row.returned,
            row.ranks,
            row.missing,
            row.stray,
            row.recall_floor,
            row.precision_floor,
            if row.below_floor() {
                " (below the symbol floor at document granularity)"
            } else {
                ""
            }
        );
        assert!(
            row.missing.is_empty(),
            "query `{}` did not find the document of {} expected answer(s): {:?}; it returned {:?}",
            row.id,
            row.missing.len(),
            row.missing,
            row.stray
        );
    }

    let expected: usize = measured.iter().map(|row| row.expected).sum();
    let found: usize = measured.iter().map(|row| row.found).sum();
    let returned: usize = measured.iter().map(|row| row.returned).sum();
    let below: Vec<&str> = measured
        .iter()
        .filter(|row| row.below_floor())
        .map(|row| row.id.as_str())
        .collect();
    println!(
        "retrieval-golden total: {} queries, expected {}, found {}, returned {}, \
         recall {:.4}, precision {:.4}, below the symbol floor at document granularity: {:?}",
        measured.len(),
        expected,
        found,
        returned,
        ratio(found, expected.max(1)),
        ratio(found, returned.max(1)),
        below
    );

    // The query whose expectation is empty is the one that separates a document
    // answer from a symbol answer, and both are recorded: the file that names
    // `legacy_migration_hook` is the document answer, and the empty set is the
    // symbol answer the gate measures. A document index cannot tell a comment
    // from a definition, and this line is where that limit is written down
    // rather than hidden.
    let comment = measured
        .iter()
        .find(|row| row.id == "legacy-migration-hook")
        .ok_or("the golden set lost its comment query")?;
    assert_eq!(comment.expected, 0);
    assert_eq!(
        comment.stray,
        vec![format!("{GOLDEN_ROOT}/core/src/store.rs")],
        "the document that names the symbol in prose was not the document answer"
    );
    Ok(())
}

/// The control: a wrong expectation must be reported as a miss.
///
/// The golden test asserts an empty miss list, which an empty measurement
/// satisfies for the wrong reason. So one expectation is replaced by a document
/// the corpus does not hold, and the measurement must name it - the same
/// control `H8.2`'s golden suite plants for the symbol measurement.
#[test]
fn absorb_retrieve_golden_control_a_wrong_expectation_is_a_miss() -> Fallible<()> {
    let (fixture, declaration, index, mut queries) = golden_fixture()?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;

    let planted = queries
        .iter_mut()
        .find(|query| query.id == "store-open")
        .ok_or("the golden set has no `store-open` query to plant an error in")?;
    planted.expected = vec!["core:src/nowhere.rs#Missing".to_owned()];

    let measured = measure_all(&corpus, &index, &queries);
    let row = measured
        .iter()
        .find(|row| row.id == "store-open")
        .ok_or("the doctored measurement lost its row")?;
    assert_eq!(
        row.missing,
        vec![format!("{GOLDEN_ROOT}/core/src/nowhere.rs")],
        "a wrong expectation was not reported as a miss: {row:?}"
    );
    Ok(())
}
