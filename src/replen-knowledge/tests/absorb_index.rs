//! The index rebuilds, and its revision guard holds (X7.9b).
//!
//! Every test is named `absorb_index_*` so the item's evidence command -
//! `cargo test -p replen-knowledge --locked -- absorb_index` - selects exactly this
//! suite.
//!
//! The suite makes six claims, and each has a test that would fail if the claim
//! stopped being true:
//!
//! - one file reached through two roots is one document, it is stale once, and a
//!   root that re-kinds it is stale even though its bytes are not;
//! - deleting the store and rebuilding answers the same bytes, and the discard
//!   removes that one file and leaves a sibling store where it is;
//! - two rebuilds of one corpus are byte-identical, the documents ascend by
//!   content hash rather than by the order the corpus read them, and a scan that
//!   names a clock, a path or an address reds when one enters the answer;
//! - a store built at another revision is refused, naming both revisions;
//! - a store path a rebuild may not delete - empty, climbing, absolute, the root,
//!   or a directory or file that resolves outside the workspace - is refused.

use std::error::Error;
use std::path::Path;

use replen_base::replen_knowledge::absorb_corpus::{Corpus, CorpusDeclaration, DocKind};
use replen_base::replen_knowledge::absorb_index::{CorpusIndex, IndexDefect};
use replen_base::replen_testkit::TempDir;

type Fallible<T> = Result<T, Box<dyn Error>>;

/// The field separator the store's records use, so a probe can add a record
/// shaped like the store's own.
const FIELD: char = '\u{1f}';

/// The record every fixture writes, unchanged by most tests.
const RECORD_A: &str = "\
# ADR-0001: A decision

**Status:** ✅ Accepted

## Context

The context.

## Decision

The decision.
";

/// A second record, so the corpus holds more than the file the tests change.
const RECORD_B: &str = "\
# ADR-0002: Another decision

## Context

Another context.
";

/// A page under a root that is not a link, so the corpus has a document no
/// second root reaches.
const PAGE: &str = "\
# A page

Prose.
";

/// A declaration shaped like `corpus.json` under the marker, with one root that is a link to
/// another root's directory - the case X7.9a's reviewer measured.
const DECLARATION: &str = r#"{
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

/// Writes one fixture file, creating the directories it needs.
fn write(root: &Path, relative: &str, text: &str) -> Fallible<()> {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// A workspace holding two records, one page, and `docs/alias` as a link to
/// `records`.
///
/// The link is the point: `records` and `docs/alias` both name the same bytes,
/// so the corpus holds `records/0001-a.md` and `docs/alias/0001-a.md` as two
/// documents with one content hash. Containment holds for both - the link
/// resolves inside the workspace - so nothing in the corpus reader may refuse
/// it, and the index is where the duplication is answered.
fn fixture(label: &str) -> Fallible<(TempDir, CorpusDeclaration)> {
    let fixture = TempDir::new(label)?;
    write(fixture.path(), "records/0001-a.md", RECORD_A)?;
    write(fixture.path(), "records/0002-b.md", RECORD_B)?;
    write(fixture.path(), "docs/wiki/page.md", PAGE)?;
    std::os::unix::fs::symlink(
        fixture.path().join("records"),
        fixture.path().join("docs/alias"),
    )?;
    Ok((fixture, CorpusDeclaration::parse(DECLARATION)?))
}

/// The store's path inside a fixture.
fn store_path(fixture: &TempDir) -> std::path::PathBuf {
    fixture.path().join("index").join("corpus.index")
}

/// The host facts a rendering must never carry: a clock reading, a path, an
/// address.
///
/// This is H8.1's determinism guard applied to the index. Comparing two renders
/// byte for byte catches most of it, but not the case the guard exists for: a
/// clock coarse enough to agree with itself across two builds in one process, or
/// a path both builds share. So the scan names each fact rather than relying on
/// the comparison alone, and it is tested against a probe for each of the three.
fn host_facts(rendered: &str, root: &Path) -> Vec<String> {
    let mut facts = Vec::new();
    let root = root.display().to_string();
    if rendered.contains(&root) {
        facts.push(format!("a path: {root}"));
    }
    for token in rendered.split(|character: char| character.is_whitespace() || character == FIELD) {
        if token.starts_with('/') {
            facts.push(format!("a path: {token}"));
        } else if token.len() > 2
            && token.starts_with("0x")
            && token
                .get(2..)
                .is_some_and(|digits| digits.chars().all(|digit| digit.is_ascii_hexdigit()))
        {
            facts.push(format!("an address: {token}"));
        } else if (token.len() == 13 && token.chars().all(|digit| digit.is_ascii_digit()))
            || matches!(
                token,
                "built_at" | "built_at_unix_ms" | "indexed_at" | "now"
            )
        {
            facts.push(format!("a clock: {token}"));
        }
    }
    facts
}

/// The content hashes the rendering's `document` records name, in render order.
fn document_hashes(rendered: &str) -> Vec<String> {
    rendered
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(FIELD);
            if fields.next() != Some("document") {
                return None;
            }
            fields.next().map(str::to_owned)
        })
        .collect()
}

#[test]
fn absorb_index_one_file_reached_through_two_roots_is_one_document() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-index-dedupe")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;

    // The corpus holds the same bytes twice: the two ids are distinct, so the
    // duplicate-id refusal never fires, and both are inside the workspace.
    let ids: Vec<&str> = corpus
        .documents()
        .iter()
        .map(|document| document.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "docs/alias/0001-a.md",
            "docs/alias/0002-b.md",
            "docs/wiki/page.md",
            "records/0001-a.md",
            "records/0002-b.md",
        ]
    );
    let alias = corpus
        .document("docs/alias/0001-a.md")
        .ok_or("the link's root produced no document")?;
    let record = corpus
        .document("records/0001-a.md")
        .ok_or("the records root produced no document")?;
    assert_eq!(
        alias.content_hash, record.content_hash,
        "one file reached twice must hash once"
    );

    // The index answers one document for those bytes, with both names.
    let index = CorpusIndex::build(&corpus, "rev-1");
    assert_eq!(index.len(), 3, "three documents over five ids");
    let document = index
        .document(&record.content_hash)
        .ok_or("the index lost the document both roots name")?;
    assert_eq!(
        document.ids(),
        vec!["docs/alias/0001-a.md", "records/0001-a.md"]
    );
    assert_eq!(document.bytes, record.bytes);
    assert_eq!(
        document.names.first().map(|name| name.kind),
        Some(DocKind::Adr)
    );

    // The rendering carries both names, so a reader of the store sees them.
    let rendered = index.render();
    assert!(rendered.contains("docs/alias/0001-a.md"), "{rendered}");
    assert!(rendered.contains("records/0001-a.md"), "{rendered}");
    Ok(())
}

#[test]
fn absorb_index_staleness_counts_one_file_once() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-index-staleness")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let index = CorpusIndex::build(&corpus, "rev-1");
    let fresh = index.staleness(&corpus);
    assert!(fresh.is_current(), "{fresh:?}");
    assert_eq!(fresh.unchanged, 3);

    // One file changes. Both ids follow it, because they are the same bytes.
    write(
        fixture.path(),
        "records/0001-a.md",
        &format!("{RECORD_A}\n## A new section\n\nChanged.\n"),
    )?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let staleness = index.staleness(&corpus);
    assert!(!staleness.is_current());
    assert_eq!(
        staleness.stale.len(),
        1,
        "one file is stale once, not once per id: {staleness:?}"
    );
    assert_eq!(
        staleness.stale.first().map(|change| change.ids.clone()),
        Some(vec![
            String::from("docs/alias/0001-a.md"),
            String::from("records/0001-a.md"),
        ])
    );
    assert_eq!(
        staleness.added.len(),
        1,
        "one file is rebuilt once, not once per id: {staleness:?}"
    );
    assert_eq!(staleness.unchanged, 2);

    // The rebuild holds one document for the new bytes, not two.
    let rebuilt = CorpusIndex::build(&corpus, "rev-1");
    assert_eq!(rebuilt.len(), 3);
    let added = staleness.added.first().ok_or("no added document")?;
    let document = rebuilt
        .document(&added.content_hash)
        .ok_or("the rebuilt index lost the added document")?;
    assert_eq!(document.ids().len(), 2);
    Ok(())
}

#[test]
fn absorb_index_staleness_notices_a_root_that_re_kinds_its_documents() -> Fallible<()> {
    // A declaration is the only place a document's kind comes from, and a root
    // that changes kind changes no byte and no id: the same file is the same
    // hash under the same name. Comparing ids alone would call that store
    // current while it answered the old kind, so the comparison is the pair.
    let (fixture, mut declaration) = fixture("absorb-index-kinds")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let index = CorpusIndex::build(&corpus, "rev-1");
    assert!(index.staleness(&corpus).is_current());

    // The `docs` root now calls its page a decision record.
    declaration.roots[2].kind = DocKind::Adr;
    let re_kinded = Corpus::read(fixture.path(), &declaration)?;
    let page = re_kinded
        .document("docs/wiki/page.md")
        .ok_or("the re-kinded root produced no document")?;
    let before = corpus
        .document("docs/wiki/page.md")
        .ok_or("the first read produced no page")?;
    assert_eq!(page.content_hash, before.content_hash, "the bytes changed");

    let staleness = index.staleness(&re_kinded);
    assert!(
        !staleness.is_current(),
        "a re-kinded document was called current: {staleness:?}"
    );
    assert_eq!(
        staleness.stale.len(),
        1,
        "one document changed kind: {staleness:?}"
    );
    assert_eq!(
        staleness.stale.first().map(|change| change.ids.clone()),
        Some(vec![String::from("docs/wiki/page.md")])
    );
    assert!(staleness.added.is_empty(), "{staleness:?}");
    assert_eq!(staleness.unchanged, 2);

    // The rebuild carries the new kind, and is current against what it read.
    let rebuilt = CorpusIndex::build(&re_kinded, "rev-1");
    assert!(rebuilt.staleness(&re_kinded).is_current());
    let document = rebuilt
        .document(&page.content_hash)
        .ok_or("the rebuilt index lost the re-kinded document")?;
    assert_eq!(
        document.names.first().map(|name| name.kind),
        Some(DocKind::Adr)
    );
    Ok(())
}

#[test]
fn absorb_index_a_deleted_store_rebuilds_to_the_same_bytes() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-index-rebuild")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let index = CorpusIndex::build(&corpus, "rev-1");

    let path = index.store(fixture.path(), &declaration)?;
    assert_eq!(path, store_path(&fixture));
    let first = std::fs::read_to_string(&path)?;
    assert_eq!(first, index.render(), "the store is the rendering");

    // A second store over the same revision is the same bytes, not a merge.
    index.store(fixture.path(), &declaration)?;
    assert_eq!(std::fs::read_to_string(&path)?, first);

    // Deleting it and rebuilding answers the same bytes and the same index.
    assert!(
        CorpusIndex::discard(fixture.path(), &declaration)?,
        "the store was there"
    );
    assert!(!path.exists());
    assert!(
        !CorpusIndex::discard(fixture.path(), &declaration)?,
        "a second discard finds nothing to remove"
    );
    let rebuilt = CorpusIndex::build(&Corpus::read(fixture.path(), &declaration)?, "rev-1");
    rebuilt.store(fixture.path(), &declaration)?;
    assert_eq!(
        std::fs::read_to_string(&path)?,
        first,
        "deleting the store and rebuilding must answer the same bytes"
    );
    assert_eq!(rebuilt, index);
    assert_eq!(rebuilt.fingerprint(), index.fingerprint());

    // Reading it back is the same index again: the store is the whole state.
    let loaded = CorpusIndex::load(fixture.path(), &declaration, "rev-1")?;
    assert_eq!(loaded, rebuilt);
    assert_eq!(loaded.render(), first);
    Ok(())
}

#[test]
fn absorb_index_discard_leaves_a_sibling_store_alone() -> Fallible<()> {
    // `derived_index` is shared with the graph - `index/graph.db` under the marker sits
    // beside the index - and `discard` is the recovery every refusal in the
    // module names. A recovery that removed the directory would take the graph
    // with it, so the one file it removes is pinned to the one file.
    let (fixture, declaration) = fixture("absorb-index-sibling")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let path = CorpusIndex::build(&corpus, "rev-1").store(fixture.path(), &declaration)?;
    let directory = path
        .parent()
        .ok_or("the store has no directory")?
        .to_path_buf();
    let sibling = directory.join("graph.db");
    std::fs::write(&sibling, "a stand-in for the graph's store\n")?;

    assert!(CorpusIndex::discard(fixture.path(), &declaration)?);
    assert!(!path.exists(), "the index was not removed");
    assert!(sibling.exists(), "discard removed a sibling store");
    assert_eq!(
        std::fs::read_to_string(&sibling)?,
        "a stand-in for the graph's store\n"
    );
    assert!(directory.exists(), "discard removed the shared directory");
    Ok(())
}

#[test]
fn absorb_index_two_rebuilds_are_byte_identical_and_carry_no_host_fact() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-index-determinism")?;

    // Two independent reads and two independent builds: nothing is shared
    // between them but the tree.
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let first = CorpusIndex::build(&corpus, "rev-1");
    let second = CorpusIndex::build(&Corpus::read(fixture.path(), &declaration)?, "rev-1");
    let rendered = first.render();
    assert_eq!(rendered, second.render(), "two builds disagreed");
    assert_eq!(first.fingerprint(), second.fingerprint());
    assert_ne!(rendered, "", "the index rendered nothing");

    // Byte-identity over one input order is stability, not canonicality: the
    // corpus answers by id, so a build that kept the order it read would agree
    // with itself on every rebuild. The invariant is that the entries ascend by
    // content hash, so the rendering is checked against that order, and the
    // fixture is asserted to hold two different orders - without that, the
    // check would be satisfied by the corpus's own order and pin nothing.
    let rendered_hashes = document_hashes(&rendered);
    let mut ascending = rendered_hashes.clone();
    ascending.sort();
    assert_eq!(
        rendered_hashes, ascending,
        "the store's documents must ascend by content hash"
    );
    let mut read_order: Vec<String> = Vec::new();
    for document in corpus.documents() {
        if !read_order.contains(&document.content_hash) {
            read_order.push(document.content_hash.clone());
        }
    }
    assert_ne!(
        read_order, rendered_hashes,
        "the corpus's order and the hash order coincide here, so the assertion above proves nothing"
    );

    let facts = host_facts(&rendered, fixture.path());
    assert!(
        facts.is_empty(),
        "the index carries host facts: {facts:?}\n{}",
        first.render()
    );
    Ok(())
}

#[test]
fn absorb_index_the_determinism_guard_names_a_clock_a_path_and_an_address() -> Fallible<()> {
    // The guard is quiet over the index...
    let (fixture, declaration) = fixture("absorb-index-host-facts")?;
    let rendered =
        CorpusIndex::build(&Corpus::read(fixture.path(), &declaration)?, "rev-1").render();
    assert_eq!(host_facts(&rendered, fixture.path()), Vec::<String>::new());

    // ...and names each host fact the moment one is appended to it. The three
    // are the ones a store can acquire without anyone noticing: the time the
    // build ran, the directory it ran in, and the address of a value.
    for (probe, expected) in [
        (format!("built_at{FIELD}1795000000000\n"), "a clock"),
        (
            format!("root{FIELD}{}\n", fixture.path().display()),
            "a path",
        ),
        (format!("documents{FIELD}0x7ffd1a2b3c40\n"), "an address"),
    ] {
        let facts = host_facts(&format!("{rendered}{probe}"), fixture.path());
        assert!(
            facts.iter().any(|fact| fact.starts_with(expected)),
            "{expected} was not named: {facts:?}"
        );
    }
    Ok(())
}

#[test]
fn absorb_index_a_store_from_another_revision_is_refused() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-index-revision")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    CorpusIndex::build(&corpus, "rev-a").store(fixture.path(), &declaration)?;

    // Reading the store as another revision names the revision it holds and the
    // one the caller is at.
    let error = CorpusIndex::load(fixture.path(), &declaration, "rev-b")
        .err()
        .ok_or("a store from another revision was served")?;
    assert_eq!(error.code(), "state.conflict");
    assert!(matches!(error, IndexDefect::StaleIndex { .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("rev-a"), "{message}");
    assert!(message.contains("rev-b"), "{message}");
    assert!(message.contains("rebuild"), "{message}");

    // A build that would replace the store is refused the same way: replacing it
    // silently is the build that serves another tree's documents.
    let error = CorpusIndex::build(&corpus, "rev-b")
        .store(fixture.path(), &declaration)
        .err()
        .ok_or("a build from another revision replaced the store")?;
    let message = error.to_string();
    assert!(message.contains("rev-a"), "{message}");
    assert!(message.contains("rev-b"), "{message}");

    // The store it holds is still the one rev-a built, and it still loads.
    let loaded = CorpusIndex::load(fixture.path(), &declaration, "rev-a")?;
    assert_eq!(loaded.revision(), "rev-a");

    // A caller that names no revision, and a store that recorded none, are
    // unknown rather than stale: the guard refuses the disagreement it can
    // prove, and refuses nothing it cannot.
    assert!(CorpusIndex::load(fixture.path(), &declaration, "").is_ok());
    Ok(())
}

#[test]
fn absorb_index_a_store_that_is_not_this_build_s_is_refused() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-index-malformed")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    CorpusIndex::build(&corpus, "rev-1").store(fixture.path(), &declaration)?;
    let path = store_path(&fixture);
    let store = std::fs::read_to_string(&path)?;

    // A crash between two writes leaves a store that declares documents it does
    // not hold. It is refused, not served as a shorter index.
    let truncated: String = store.lines().take(3).collect::<Vec<&str>>().join("\n") + "\n";
    std::fs::write(&path, &truncated)?;
    let error = CorpusIndex::load(fixture.path(), &declaration, "rev-1")
        .err()
        .ok_or("a truncated store was served")?;
    assert_eq!(error.code(), "schema.invalid");
    assert!(
        matches!(error, IndexDefect::MalformedStore { .. }),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(
        message.contains("declares 3 documents and holds 0"),
        "{message}"
    );
    assert!(
        message.contains("delete the index and rebuild"),
        "{message}"
    );

    // A store whose version this build does not read names both versions.
    std::fs::write(
        &path,
        store.replacen("corpus-index\u{1f}1", "corpus-index\u{1f}9", 1),
    )?;
    let error = CorpusIndex::load(fixture.path(), &declaration, "rev-1")
        .err()
        .ok_or("a store of an unknown version was served")?;
    assert_eq!(error.code(), "schema.invalid");
    assert_eq!(
        error,
        IndexDefect::UnsupportedStore {
            found: 9,
            supported: 1,
        }
    );
    let message = error.to_string();
    assert!(message.contains('9') && message.contains('1'), "{message}");

    // A record that is not one this build writes is named by the line the file
    // has, counted from one: the fourth line is the first document record.
    let mut lines: Vec<&str> = store.lines().collect();
    lines[3] = "not a record";
    std::fs::write(&path, lines.join("\n") + "\n")?;
    let error = CorpusIndex::load(fixture.path(), &declaration, "rev-1")
        .err()
        .ok_or("a store with a damaged record was served")?;
    let message = error.to_string();
    assert!(
        message.contains("line 4"),
        "the refusal does not name the line: {message}"
    );
    Ok(())
}

#[test]
fn absorb_index_a_missing_store_is_named() -> Fallible<()> {
    let (fixture, declaration) = fixture("absorb-index-missing")?;
    let error = CorpusIndex::load(fixture.path(), &declaration, "rev-1")
        .err()
        .ok_or("a store that is not there was loaded")?;
    assert_eq!(error.code(), "path.not_found");
    assert!(
        matches!(error, IndexDefect::MissingStore { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("corpus.index"), "{error}");
    Ok(())
}

#[test]
fn absorb_index_a_store_path_a_rebuild_may_not_delete_is_refused() -> Fallible<()> {
    // `CorpusDeclaration::parse` validates `derived_index`, but its fields are
    // public, so a declaration can reach a write without passing through the
    // parse. The write repeats the rule: the store's directory is a path a
    // rebuild deletes, and a declaration that names the workspace root, a climb,
    // an absolute path or nothing at all names no place a store may live.
    let (fixture, mut declaration) = fixture("absorb-index-store-path")?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let index = CorpusIndex::build(&corpus, "rev-1");

    for declared in [".", "..", "../outside", "/var/tmp/store", ""] {
        declaration.derived_index = declared.to_owned();
        let error = index
            .store(fixture.path(), &declaration)
            .err()
            .ok_or_else(|| format!("`{declared}` was accepted as the store's directory"))?;
        assert_eq!(error.code(), "path.outside_workspace", "{declared}");
        assert!(matches!(error, IndexDefect::StorePath { .. }), "{error:?}");
        assert!(
            CorpusIndex::discard(fixture.path(), &declaration).is_err(),
            "`{declared}` was accepted as a path to discard"
        );
    }

    // Nothing was written while those refusals ran.
    assert!(!store_path(&fixture).exists());
    Ok(())
}

#[test]
fn absorb_index_a_store_directory_that_resolves_outside_the_workspace_is_refused() -> Fallible<()> {
    // The rule above reads the declaration's components, not the filesystem:
    // `index` is one `Normal` component whether it is a directory or a link to
    // somewhere else. A store's directory is a path the rebuild deletes, and
    // `discard` is the recovery every refusal message tells the operator to run,
    // so a link out of the workspace would make discard a delete-anywhere
    // primitive. The write resolves the directory instead, the way the corpus
    // reader resolves a declared root.
    let (fixture, mut declaration) = fixture("absorb-index-store-link")?;
    let outside = TempDir::new("absorb-index-outside")?;
    let escaped = outside.path().join("corpus.index");
    std::os::unix::fs::symlink(outside.path(), fixture.path().join("index"))?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let index = CorpusIndex::build(&corpus, "rev-1");

    let stored = index.store(fixture.path(), &declaration);
    if let Ok(path) = &stored {
        return Err(format!(
            "the store was written at `{}`, outside the workspace, and discard would delete it",
            path.display()
        )
        .into());
    }
    let error = stored
        .err()
        .ok_or("a store path was refused with no reason")?;
    assert_eq!(error.code(), "path.outside_workspace");
    assert!(matches!(error, IndexDefect::StorePath { .. }), "{error:?}");
    assert!(!escaped.exists(), "the refusal wrote the store anyway");
    assert!(
        CorpusIndex::discard(fixture.path(), &declaration).is_err(),
        "the escaping path was accepted as one to discard"
    );

    // A link in the middle of the declared path is the same door. The directory
    // does not exist yet - the write creates it - so what is resolved is the
    // nearest ancestor that does exist, and here that ancestor is the link.
    declaration.derived_index = String::from("index/deep");
    let error = index
        .store(fixture.path(), &declaration)
        .err()
        .ok_or("a store below an escaping link was written")?;
    assert_eq!(error.code(), "path.outside_workspace", "{error}");
    assert!(
        !outside.path().join("deep").join("corpus.index").exists(),
        "the refusal created the store's directory outside the workspace"
    );

    // A link that resolves inside the workspace is a place the store may live:
    // the rule is containment, not a refusal of links, and the corpus reader
    // already accepts a root that is one.
    std::os::unix::fs::symlink(fixture.path().join("docs"), fixture.path().join("link"))?;
    declaration.derived_index = String::from("link");
    let path = index.store(fixture.path(), &declaration)?;
    assert_eq!(path, fixture.path().join("link").join("corpus.index"));
    assert!(
        fixture.path().join("docs").join("corpus.index").exists(),
        "the store was not written where the link points"
    );
    assert!(CorpusIndex::discard(fixture.path(), &declaration)?);
    assert!(!fixture.path().join("docs").join("corpus.index").exists());

    // A link back to the workspace root is the `.` this module refuses by name,
    // reached the other way: the store's directory must be *below* the root.
    std::os::unix::fs::symlink(fixture.path(), fixture.path().join("self"))?;
    declaration.derived_index = String::from("self");
    let error = index
        .store(fixture.path(), &declaration)
        .err()
        .ok_or("the workspace root was accepted as the store's directory")?;
    assert_eq!(error.code(), "path.outside_workspace", "{error}");
    assert!(!fixture.path().join("corpus.index").exists());

    // The store's own file is the other half of the same door. `path.exists()`
    // follows a link, so a link to a path that is not there yet reads as "no
    // store" and skips the revision check; the write then follows the link and
    // creates the file wherever it points. `discard` removes the link and not
    // its target, so the recovery the refusal names is exactly the right one.
    std::fs::create_dir(fixture.path().join("store"))?;
    let planted = outside.path().join("planted");
    std::os::unix::fs::symlink(&planted, fixture.path().join("store").join("corpus.index"))?;
    declaration.derived_index = String::from("store");
    let stored = index.store(fixture.path(), &declaration);
    if stored.is_ok() {
        assert!(
            !planted.exists(),
            "the write followed the link out of the workspace: `{}` was created",
            planted.display()
        );
        return Err("a store that is a link was written through".into());
    }
    let error = stored
        .err()
        .ok_or("a linked store was refused with no reason")?;
    assert_eq!(error.code(), "path.invalid", "{error}");
    assert!(!planted.exists(), "the refusal wrote the store anyway");
    assert!(
        CorpusIndex::load(fixture.path(), &declaration, "rev-1").is_err(),
        "a linked store was served"
    );
    assert!(
        CorpusIndex::discard(fixture.path(), &declaration)?,
        "the recovery the refusal names could not remove the link"
    );
    assert!(
        !fixture.path().join("store").join("corpus.index").exists(),
        "discard left the link behind"
    );
    index.store(fixture.path(), &declaration)?;
    assert!(
        fixture.path().join("store").join("corpus.index").is_file(),
        "a rebuild after the discard did not write a store"
    );

    // A link to a store that *is* there is served unless the file is refused:
    // the bytes are this build's shape at this revision, so nothing else in the
    // read path would notice they came from outside the workspace.
    std::fs::write(&planted, index.render())?;
    std::fs::remove_file(fixture.path().join("store").join("corpus.index"))?;
    std::os::unix::fs::symlink(&planted, fixture.path().join("store").join("corpus.index"))?;
    let error = CorpusIndex::load(fixture.path(), &declaration, "rev-1")
        .err()
        .ok_or("a store reached through a link was served")?;
    assert_eq!(error.code(), "path.invalid", "{error}");
    Ok(())
}
