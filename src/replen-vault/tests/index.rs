//! The note index: rows, links, labels, and the two properties a derived
//! index owes its source.
//!
//! # What this file proves, and why each one needs a real vault
//!
//! 1. **Indexing writes nothing back.** The fixture vault is indexed, written to
//!    a graph, and then compared byte for byte and mtime for mtime. An index
//!    that recorded a hash, a timestamp or a status in a note would fail here,
//!    and that is the failure ADR-0006 is about.
//! 2. **The index is disposable.** Delete `.replen/index/`, rebuild, and the
//!    canonical dump is identical. The comparison is the graph's dump rather
//!    than the file, because row ids differ between two builds of the same
//!    facts.
//! 3. **A broken link is a finding.** It is reported with its note, its line
//!    and the link as written, and it is still in the link table afterwards.
//! 4. **A third-party symbol is refused.** ADR-0010 decision 3.
//!
//! The fixtures are built under `/tmp/opencode` by `common::workspace`, never
//! inside the checkout, and the committed vault under `fixtures/vault` is read
//! and never written.

#[path = "common/index.rs"]
mod common;

use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::time::SystemTime;

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_graph::Graph;
use replen_base::replen_labels::{Facet, Key, Name, Registry, Status, TermSpec};
use replen_base::replen_vault::{
    LabelClaim, LinkProblem, NoteIndex, NotePath, SectionDefect, SectionRef, Vault, VaultError,
    Vocabulary,
};

/// What a file holds, and when it was last written.
type Snapshot = BTreeMap<PathBuf, (Vec<u8>, Option<SystemTime>)>;

fn snapshot(root: &std::path::Path) -> Result<Snapshot, Box<dyn Error>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else {
                let bytes = std::fs::read(entry.path())?;
                let modified = entry.metadata()?.modified().ok();
                out.insert(entry.path(), (bytes, modified));
            }
        }
    }
    Ok(out)
}

/// A registry holding one canonical category, built the way a curator builds
/// one: a definition and two examples, or the registry refuses it.
fn registry() -> Result<Registry, Box<dyn Error>> {
    let name = Name::parse("category/kernel")?;
    let spec = TermSpec::new(name)
        .with_definition("The kernel: cells, namespaces and their lifetime.")
        .with_examples(vec![
            String::from("the cell that ran a snippet"),
            String::from("the namespace a cell wrote into"),
        ])
        .canonical();
    let mut registry = Registry::new();
    registry.define(spec)?;
    Ok(registry)
}

#[test]
fn index_every_note_of_the_fixture_vault() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    let index = NoteIndex::build(&vault)?;

    assert_eq!(index.notes().len(), common::NOTES.len());
    for note in index.notes() {
        assert!(!note.title().is_empty(), "{}: no title", note.path());
        assert_eq!(note.hash().len(), 16, "{}: no hash", note.path());
        assert!(note.modified().is_some(), "{}: no mtime", note.path());
        assert!(
            !note.labels().is_empty() && note.labels()[0] == "kind/note",
            "{}: a note is a note",
            note.path()
        );
    }

    // The headings carry the anchors a `path#anchor` address names, and the
    // anchors are the parser's own, not a second slug rule.
    let block_ids = index
        .note(&NotePath::parse("internal/notes/block-ids.md")?)
        .ok_or("block-ids.md is not indexed")?;
    let anchors: Vec<&str> = block_ids
        .headings()
        .iter()
        .map(|heading| heading.anchor.as_str())
        .collect();
    assert_eq!(
        anchors,
        vec![
            "block-ids-and-heading-slugs",
            "notes",
            "notes-1",
            "punctuation-is-tricky",
            "use-code-in-a-heading",
        ]
    );

    // The declared visibility is recorded, and the folder's beside it.
    assert_eq!(
        block_ids.visibility(),
        Some(replen_base::replen_vault::Visibility::Internal)
    );
    assert_eq!(
        block_ids.folder_visibility(),
        Some(replen_base::replen_vault::Visibility::Internal)
    );

    Ok(())
}

#[test]
fn index_writes_no_byte_and_no_timestamp() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    let before = snapshot(&common::fixture_vault())?;

    let index = NoteIndex::build(&vault)?;
    let dir = common::TempDir::new("index-writes")?;
    let mut graph = Graph::open(dir.join("graph.db"))?;
    let counts = index.write(&mut graph)?;

    let after = snapshot(&common::fixture_vault())?;

    assert_eq!(counts.notes, common::NOTES.len());
    assert_eq!(before.len(), after.len(), "a note appeared or disappeared");
    for (path, (bytes, modified)) in &before {
        let (after_bytes, after_modified) = after
            .get(path)
            .ok_or_else(|| format!("{} is gone", path.display()))?;
        assert_eq!(
            bytes,
            after_bytes,
            "{}: indexing rewrote the note",
            path.display()
        );
        assert_eq!(
            modified,
            after_modified,
            "{}: indexing touched the note",
            path.display()
        );
    }

    Ok(())
}

#[test]
fn index_is_rebuildable_and_disposable() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 2] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\nSee [[b]].\n",
        ),
        (
            "public/b.md",
            "---\ntitle: B\nvisibility: public\n---\n\n# B\n\nBack to [[a]].\n",
        ),
    ];
    let dir = common::workspace("index-rebuild", &notes)?;
    let vault = Vault::discover(dir.path())?;

    let first = NoteIndex::build(&vault)?;
    let mut graph = Graph::open_in(dir.path())?;
    first.write(&mut graph)?;
    let written = graph.canonical_dump()?;

    // A second build of the same files is the same index: nothing in it depends
    // on when it ran.
    assert_eq!(first, NoteIndex::build(&vault)?);

    // The same batch through the two write paths is the same number of rows.
    assert_eq!(first.write(&mut graph)?, first.rebuild(&mut graph)?);
    drop(graph);

    // Disposable: the directory goes, the graph is recreated, the dump is the
    // same. `.replen/index/` holds nothing the vault does not.
    std::fs::remove_dir_all(dir.path().join(WORKSPACE_MARKER).join("index"))?;
    assert!(!dir.path().join(WORKSPACE_MARKER).join("index").exists());
    let mut fresh = Graph::open_in(dir.path())?;
    first.rebuild(&mut fresh)?;

    assert_eq!(written, fresh.canonical_dump()?);

    Ok(())
}

#[test]
fn index_carries_the_category_the_doc_kind_and_the_audience() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 1] = [(
        "internal/notes/kernel.md",
        "---\ntitle: The kernel\nvisibility: internal\ncategory: Kernel Index\n\
         doc_kind: ADR\ntags:\n  - fixtures\n  - category/retrieval\n---\n\n# The kernel\n",
    )];
    let dir = common::workspace("index-category", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;
    let note = index
        .note(&NotePath::parse("internal/notes/kernel.md")?)
        .ok_or("the note is not indexed")?;

    assert_eq!(note.category(), Some("kernel-index"));
    assert_eq!(note.doc_kind(), Some("adr"));
    assert_eq!(
        note.visibility(),
        Some(replen_base::replen_vault::Visibility::Internal)
    );
    assert_eq!(
        note.labels(),
        &[
            String::from("kind/note"),
            String::from("audience/workspace"),
            String::from("category/kernel-index"),
            String::from("doc_kind/adr"),
            String::from("tag/fixtures"),
            String::from("category/retrieval"),
        ]
    );

    // The frontmatter is indexed as facts, not as text: a query can ask for
    // `category` and get the value the note declared.
    assert!(
        note.frontmatter()
            .contains(&(String::from("category"), String::from("Kernel Index"))),
        "{:?}",
        note.frontmatter()
    );

    Ok(())
}

/// A note's audience label is the registry's declared term for its visibility,
/// and no label names the facet's retired spelling.
///
/// The vault's frontmatter column is still `visibility`, and its words are not
/// the registry's: `internal` means the workspace, `meta` means the vault's own
/// scaffolding. The writer maps the column onto the registry's vocabulary and
/// reads the canonical term back, so the whole label - not merely its key - is
/// one the shipped `.replen/labels.toml` declares. Restoring the old
/// `audience/internal` fails here because the registry declares no such term.
#[test]
fn a_note_audience_label_is_a_declared_registry_term() -> Result<(), Box<dyn Error>> {
    let file = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-vault"))
        .join(format!("../../{WORKSPACE_MARKER}/labels.toml"));
    let vocabulary = Vocabulary::from_registry_file(&file)?;
    let vault = Vault::open(&common::fixture_vault())?;
    let index = NoteIndex::build_in(&vault, &vocabulary)?;

    // One note per vault visibility, so the projection of all three is held to
    // the registry: `public/` is what another project may depend on, `internal/`
    // is what every project here may use, and `_meta/` is the vault's own
    // scaffolding.
    for (path, expected) in [
        ("public/welcome.md", "audience/public"),
        ("internal/notes/inline-syntax.md", "audience/workspace"),
        ("_meta/index.md", "audience/private"),
    ] {
        let note = index
            .note(&NotePath::parse(path)?)
            .ok_or_else(|| format!("{path} is not indexed"))?;

        assert!(
            note.labels().iter().any(|label| label == expected),
            "{path} carries {expected}, got {:?}",
            note.labels()
        );

        // The full label is a declared term, not only a parseable `key/value`.
        let name = Name::parse(expected)?;
        assert_eq!(name.key(), Key::Facet(Facet::Audience));
        let entry = vocabulary
            .registry()
            .find(&name)
            .ok_or_else(|| format!("{expected} is not a declared term"))?;
        assert_eq!(entry.status(), Status::Canonical, "{expected}");

        // No label is under the retired facet name.
        assert!(
            !note
                .labels()
                .iter()
                .any(|label| label.starts_with("visibility/")),
            "{path} still writes the retired facet: {:?}",
            note.labels()
        );
    }

    Ok(())
}

#[test]
fn index_a_tag_reaches_the_graph_as_a_label() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 2] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\n#category/kernel #fixtures\n",
        ),
        (
            "public/b.md",
            "---\ntitle: B\nvisibility: public\n---\n\nNo tags here.\n",
        ),
    ];
    let dir = common::workspace("index-tag-labels", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;

    // Four names: the label every note carries, the declared visibility, and
    // the two tags.
    let claims = index.labels();
    let mut names: Vec<&str> = claims.iter().map(LabelClaim::name).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "audience/public",
            "category/kernel",
            "kind/note",
            "tag/fixtures"
        ]
    );

    let mut graph = Graph::open_in(dir.path())?;
    let counts = index.write(&mut graph)?;
    assert_eq!(counts.notes, 2);
    assert_eq!(counts.labels, 4, "a tag is a label row, not a note column");
    assert_eq!(
        counts.node_labels, 6,
        "four labels on the tagged note, and two on the untagged one"
    );

    // The attachment is a row of its own, and it names the note that declared
    // the label: `#category/kernel` on `public/a.md` is `category/kernel`
    // attached to that note by a rule, and nothing is attached to `public/b.md`
    // but what every note carries.
    let dump = graph.canonical_dump()?;
    assert!(
        dump.contains("category/kernel\u{1f}note\u{1f}public/a.md\u{1f}rule"),
        "the tag is attached to the note that wrote it:\n{dump}"
    );
    assert!(
        dump.contains("tag/fixtures\u{1f}note\u{1f}public/a.md\u{1f}rule"),
        "the open-layer tag is attached too:\n{dump}"
    );
    assert!(
        !dump.contains("category/kernel\u{1f}note\u{1f}public/b.md"),
        "a label belongs to the note that declared it:\n{dump}"
    );

    Ok(())
}

#[test]
fn index_a_tag_with_no_registry_entry_is_proposed() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 1] = [(
        "public/a.md",
        "---\ntitle: A\nvisibility: public\n---\n\n#category/kernel #fixtures\n",
    )];
    let dir = common::workspace("index-proposed", &notes)?;
    let vault = Vault::discover(dir.path())?;

    // An empty vocabulary has curated nothing, so every tag is a proposal.
    let unregistered = NoteIndex::build(&vault)?;
    let claims = unregistered.labels();
    for claim in &claims {
        assert_eq!(
            claim.status(),
            Status::Proposed,
            "{}: a vocabulary that registered nothing cannot grant canonical",
            claim.name()
        );
    }
    assert!(claims.iter().any(|claim| claim.name() == "category/kernel"));
    assert!(claims.iter().any(|claim| claim.name() == "tag/fixtures"));

    // With the registry in hand, the term it curated is canonical and the one
    // it never heard of stays proposed. The status is the registry's, never the
    // index's.
    let vocabulary = Vocabulary::new().with_registry(registry()?);
    let registered = NoteIndex::build_in(&vault, &vocabulary)?;
    let kernel = registered
        .labels()
        .into_iter()
        .find(|claim| claim.name() == "category/kernel")
        .ok_or("the kernel tag is missing")?;
    assert!(kernel.is_canonical());
    assert_eq!(kernel.status(), Status::Canonical);
    let fixtures = registered
        .labels()
        .into_iter()
        .find(|claim| claim.name() == "tag/fixtures")
        .ok_or("the fixtures tag is missing")?;
    assert_eq!(fixtures.status(), Status::Proposed);

    Ok(())
}

#[test]
fn index_the_shipped_registry_is_a_vocabulary_a_caller_can_load() -> Result<(), Box<dyn Error>> {
    // `.replen/labels.toml` is the workspace's registry, and `kind/note` is one of
    // the terms it declares canonical. `NoteIndex::build` does not read it -
    // see its docs - so a caller loads it, and this is the call that does.
    let file = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-vault"))
        .join(format!("../../{WORKSPACE_MARKER}/labels.toml"));
    let vocabulary = Vocabulary::from_registry_file(&file)?;
    assert!(
        vocabulary.entry("kind/note").is_some(),
        "the shipped registry declares kind/note"
    );

    let notes: [(&str, &str); 1] = [(
        "public/a.md",
        "---\ntitle: A\nvisibility: public\n---\n\n#category/kernel\n",
    )];
    let dir = common::workspace("index-shipped-registry", &notes)?;
    let vault = Vault::discover(dir.path())?;

    // Built against the shipped registry, the label every note carries is the
    // canonical term the registry says it is.
    let shipped = NoteIndex::build_in(&vault, &vocabulary)?;
    let claims = shipped.labels();
    let kind = claims
        .iter()
        .find(|claim| claim.name() == "kind/note")
        .ok_or("kind/note is not indexed")?;
    assert_eq!(kind.status(), Status::Canonical);
    assert!(kind.is_canonical());

    // A tag the registry never curated is still a proposal, registry or not:
    // the file grants status, it does not launder prose into a term.
    let kernel = claims
        .iter()
        .find(|claim| claim.name() == "category/kernel")
        .ok_or("the kernel tag is not indexed")?;
    assert_eq!(kernel.status(), Status::Proposed);

    // And without the registry the same note reports `kind/note` as proposed,
    // which is what `NoteIndex::build` alone can say.
    let bare = NoteIndex::build(&vault)?;
    let kind = bare
        .labels()
        .into_iter()
        .find(|claim| claim.name() == "kind/note")
        .ok_or("kind/note is not indexed")?;
    assert_eq!(kind.status(), Status::Proposed);

    Ok(())
}

#[test]
fn index_refuses_a_claim_about_a_third_party_symbol() -> Result<(), Box<dyn Error>> {
    let refused: [(&str, &str); 1] = [(
        "public/nix.md",
        "---\ntitle: Nix signals\nvisibility: public\nclaims:\n  - nix::signal::kill\n---\n\n\
         We wrap nix's signal API, see `process.rs`.\n",
    )];
    let dir = common::workspace("index-third-party", &refused)?;
    let vault = Vault::discover(dir.path())?;
    let vocabulary = Vocabulary::new().with_projects(["replen-graph", "replen-vault"]);
    let error = NoteIndex::build_in(&vault, &vocabulary);
    match error {
        Err(VaultError::ThirdPartySymbol {
            note,
            line,
            target,
            root,
        }) => {
            assert_eq!(note, "public/nix.md");
            assert_eq!(line, 4);
            assert_eq!(target, "nix::signal::kill");
            assert_eq!(root, "nix");
        }
        other => return Err(format!("unexpected: {other:?}").into()),
    }

    // The same claim about this repository's own code is a claim the index
    // keeps, and one about a bare path is prose about a file.
    let ours: [(&str, &str); 1] = [(
        "public/ours.md",
        "---\ntitle: Ours\nvisibility: public\nclaims:\n  - replen-graph::Graph::open\n  \
         - crates/replen-graph/src/model.rs\n---\n\nProse.\n",
    )];
    let dir = common::workspace("index-ours", &ours)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build_in(&vault, &vocabulary)?;
    let note = index
        .note(&NotePath::parse("public/ours.md")?)
        .ok_or("the note is not indexed")?;
    assert_eq!(note.claims().len(), 2);
    assert_eq!(note.claims()[0].target(), "replen-graph::Graph::open");
    assert_eq!(
        note.claims()[1].target(),
        "crates/replen-graph/src/model.rs"
    );

    Ok(())
}

#[test]
fn backlinks_orphans_and_broken_links_on_a_small_vault() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 3] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\nSee [[b]] and [[Missing]].\n",
        ),
        (
            "public/b.md",
            "---\ntitle: B\nvisibility: public\n---\n\nNobody links on from here.\n",
        ),
        (
            "public/c.md",
            "---\ntitle: C\nvisibility: public\n---\n\nNobody links to me at all.\n",
        ),
    ];
    let dir = common::workspace("index-backlinks", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;

    let a = NotePath::parse("public/a.md")?;
    let b = NotePath::parse("public/b.md")?;
    let c = NotePath::parse("public/c.md")?;

    assert_eq!(index.outgoing(&a).len(), 2);
    assert_eq!(index.outgoing(&a)[0].to.as_ref(), Some(&b));
    assert!(!index.outgoing(&a)[1].lands());

    assert_eq!(index.backlinks(&b).len(), 1);
    assert_eq!(index.backlinks(&b)[0].note, a);
    assert_eq!(index.backlinks(&b)[0].line, 6);
    assert_eq!(index.backlinks(&b)[0].written, "[[b]]");

    // A and C have no incoming link; B does.
    assert_eq!(index.orphans(), &[a.clone(), c]);

    // The broken link is reported with its note, its line and its spelling, and
    // it is not dropped from the link table either.
    let broken = index.broken_links();
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].note, a);
    assert_eq!(broken[0].line, 6);
    assert_eq!(broken[0].target, "[[Missing]]");
    assert_eq!(broken[0].problem, LinkProblem::NoSuchNote);

    let mut graph = Graph::open_in(dir.path())?;
    index.write(&mut graph)?;
    let dump = graph.canonical_dump()?;
    assert!(
        dump.contains("public/a.md\u{1f}note\u{1f}public/b.md"),
        "the resolved link is in the link table:\n{dump}"
    );
    assert!(
        dump.contains("public/a.md\u{1f}note\u{1f}Missing"),
        "the broken link is in the link table as it was written:\n{dump}"
    );

    Ok(())
}

#[test]
fn index_reads_one_note_on_an_incremental_update() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 2] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\nSee [[b]].\n",
        ),
        (
            "public/b.md",
            "---\ntitle: B\nvisibility: public\n---\n\n# B\n\nNothing yet.\n",
        ),
    ];
    let dir = common::workspace("index-incremental", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let mut index = NoteIndex::build(&vault)?;
    let a = NotePath::parse("public/a.md")?;
    let b = NotePath::parse("public/b.md")?;
    let c = NotePath::parse("public/c.md")?;
    assert_eq!(index.backlinks(&b).len(), 1);

    // A note this build cannot parse lands in the vault. An update that
    // rescanned the vault would fail on it; an update that reads only the notes
    // it is told changed cannot see it.
    std::fs::write(
        vault.path_of(&c),
        "---\ntitle: C\n\nthis frontmatter never closes\n",
    )?;

    std::fs::write(
        vault.path_of(&a),
        "---\ntitle: A\nvisibility: public\n---\n\nNo links now.\n",
    )?;
    let update = index.update(&vault, std::slice::from_ref(&a))?;

    assert_eq!(update.read, 1, "only the changed note is read");
    assert_eq!(update.total, 2, "the malformed note is not indexed");

    // The backlinks moved, and they were recomputed from the rows the index
    // holds rather than from a second walk of the vault.
    assert_eq!(index.backlinks(&b).len(), 0);
    assert_eq!(index.outgoing(&a).len(), 0);
    assert_eq!(index.broken_links().len(), 0);

    Ok(())
}

/// One heading as the anchor tests compare them: level, text, anchor.
type HeadingRow = (u8, String, String);

/// Every heading of `path`, as `(level, text, anchor)`, in document order.
fn headings(index: &NoteIndex, path: &NotePath) -> Result<Vec<HeadingRow>, Box<dyn Error>> {
    Ok(index
        .note(path)
        .ok_or("the note is not indexed")?
        .headings()
        .iter()
        .map(|heading| (heading.level, heading.text.clone(), heading.anchor.clone()))
        .collect())
}

#[test]
fn index_an_anchor_survives_an_edit_to_another_section() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 1] = [(
        "public/a.md",
        "---\ntitle: A\nvisibility: public\n---\n\n# First\n\none\n\n## Second\n\ntwo\n",
    )];
    let dir = common::workspace("index-anchors", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let mut index = NoteIndex::build(&vault)?;
    let a = NotePath::parse("public/a.md")?;
    let before: Vec<String> = index
        .note(&a)
        .ok_or("the note is not indexed")?
        .headings()
        .iter()
        .map(|heading| heading.anchor.clone())
        .collect();
    assert_eq!(before, vec![String::from("first"), String::from("second")]);

    // An edit that changes the prose of the first section, and adds a paragraph
    // with a block id, moves no anchor of another section.
    std::fs::write(
        vault.path_of(&a),
        "---\ntitle: A\nvisibility: public\n---\n\n# First\n\none, edited at length\n\n\
         ## Second\n\ntwo ^two\n",
    )?;
    index.update(&vault, std::slice::from_ref(&a))?;
    let after: Vec<String> = index
        .note(&a)
        .ok_or("the note is not indexed")?
        .headings()
        .iter()
        .map(|heading| heading.anchor.clone())
        .collect();
    assert_eq!(before, after);

    // And a section inserted *above* them moves no anchor either, because a
    // text's numbering only counts headings of that same text.
    std::fs::write(
        vault.path_of(&a),
        "---\ntitle: A\nvisibility: public\n---\n\n# Inserted\n\nnew prose\n\n\
         # First\n\none, edited at length\n\n## Second\n\ntwo ^two\n",
    )?;
    index.update(&vault, std::slice::from_ref(&a))?;
    let inserted: Vec<String> = index
        .note(&a)
        .ok_or("the note is not indexed")?
        .headings()
        .iter()
        .map(|heading| heading.anchor.clone())
        .collect();
    assert_eq!(
        inserted,
        vec![
            String::from("inserted"),
            String::from("first"),
            String::from("second")
        ],
        "a heading of a new text does not renumber the ones below it"
    );

    Ok(())
}

/// The one edit that does move an anchor, pinned so nobody has to guess.
///
/// A repeated heading text is numbered in document order, so an *earlier*
/// duplicate takes the number a later duplicate had. The module docs in
/// [`replen_base::replen_vault::index`] state the limit and say why no text-keyed rule can
/// avoid it; this test is what makes the statement checkable.
#[test]
fn index_a_later_duplicate_heading_loses_its_number_to_an_earlier_one() -> Result<(), Box<dyn Error>>
{
    let notes: [(&str, &str); 1] = [(
        "public/a.md",
        "---\ntitle: A\nvisibility: public\n---\n\n# Notes\n\none\n\n## Notes\n\ntwo\n",
    )];
    let dir = common::workspace("index-anchors-duplicate", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let mut index = NoteIndex::build(&vault)?;
    let a = NotePath::parse("public/a.md")?;

    let before = headings(&index, &a)?;
    assert_eq!(
        before,
        vec![
            (1, String::from("Notes"), String::from("notes")),
            (2, String::from("Notes"), String::from("notes-1")),
        ]
    );

    // A third `# Notes` arrives above both of them. The `## Notes` section keeps
    // its text and its level and loses its anchor: it is `notes-2` now.
    std::fs::write(
        vault.path_of(&a),
        "---\ntitle: A\nvisibility: public\n---\n\n# Notes\n\nzero\n\n# Notes\n\none\n\n\
         ## Notes\n\ntwo\n",
    )?;
    index.update(&vault, std::slice::from_ref(&a))?;

    let after = headings(&index, &a)?;
    assert_eq!(
        after,
        vec![
            (1, String::from("Notes"), String::from("notes")),
            (1, String::from("Notes"), String::from("notes-1")),
            (2, String::from("Notes"), String::from("notes-2")),
        ],
        "an earlier duplicate renumbers the later one"
    );
    assert_eq!(
        after[2].1, before[1].1,
        "the section that moved is the same section: same text, same level"
    );
    assert_ne!(
        after[2].2, before[1].2,
        "and it is not the same anchor, which is the limit the docs state"
    );

    Ok(())
}

#[test]
fn index_a_section_is_addressable_by_path_and_anchor() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    let index = NoteIndex::build(&vault)?;

    let address = SectionRef::parse("public/guide/wikilinks.md#local-heading")?;
    let heading = index.section(&address).ok_or("the section is missing")?;
    assert_eq!(heading.text, "Local heading");
    assert_eq!(heading.line, 30);

    // The address is matched through the slug, so the heading's own spelling
    // works too.
    let spelled = SectionRef::of(
        NotePath::parse("public/guide/wikilinks.md")?,
        "Local heading",
    )?;
    assert_eq!(
        index
            .section(&spelled)
            .map(|heading| heading.anchor.as_str()),
        Some("local-heading")
    );

    // A section of a note that is not there is a `None`, not an error: an
    // address is a question, and "no" is an answer.
    assert!(
        index
            .section(&SectionRef::parse("public/guide/wikilinks.md#nowhere")?)
            .is_none()
    );
    assert_eq!(
        SectionRef::parse("public/guide/wikilinks.md"),
        Err(SectionDefect::NoAnchor)
    );

    Ok(())
}

#[test]
fn index_the_full_text_finds_a_word_that_is_only_in_a_heading() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 1] = [(
        "public/a.md",
        "---\ntitle: A\nvisibility: public\n---\n\n## Zephyr\n\nThe body says nothing more.\n",
    )];
    let dir = common::workspace("index-heading-fts", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;

    // The indexed body is the note's text after the frontmatter, so the heading
    // line is in it, and the graph's FTS over (title, body) covers headings
    // without a second table.
    let note = index
        .note(&NotePath::parse("public/a.md")?)
        .ok_or("no row")?;
    assert!(note.body().contains("## Zephyr"), "{}", note.body());

    let mut graph = Graph::open_in(dir.path())?;
    index.write(&mut graph)?;
    let hits = graph.search_notes("zephyr", 10)?;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].path, "public/a.md");

    Ok(())
}

#[test]
fn index_and_the_report_agree_about_a_link() -> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 2] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\n[[b]] and [[b#Nowhere]] and [[Missing]].\n",
        ),
        (
            "public/b.md",
            "---\ntitle: B\nvisibility: public\n---\n\n# Here\n",
        ),
    ];
    let dir = common::workspace("index-report-agree", &notes)?;
    let vault = Vault::discover(dir.path())?;

    let report = vault.report()?;
    let index = NoteIndex::build(&vault)?;
    let broken = index.broken_links();
    // A missing heading and a missing note. The length is asserted first so
    // that the comparison below cannot pass on two empty slices.
    assert_eq!(broken.len(), 2, "{broken:?}");
    assert_eq!(
        broken[0].problem,
        LinkProblem::NoSuchHeading {
            heading: String::from("Nowhere")
        }
    );
    assert_eq!(broken[1].problem, LinkProblem::NoSuchNote);
    assert_eq!(broken, report.broken_links());

    // And the finding survives the write *as a distinct row*. A link to a
    // heading that is not there keeps the anchor it named, so it is not the
    // same row as the resolved `[[b]]` beside it, and the note that is missing
    // entirely is still named.
    let mut graph = Graph::open_in(dir.path())?;
    index.write(&mut graph)?;
    let dump = graph.canonical_dump()?;
    assert!(
        dump.contains("public/a.md\u{1f}note\u{1f}public/b.md"),
        "the link that lands is stored as the note it lands on:\n{dump}"
    );
    assert!(
        dump.contains("public/a.md\u{1f}note\u{1f}b#Nowhere"),
        "the missing heading is still in the row, anchor and all:\n{dump}"
    );
    assert!(
        dump.contains("public/a.md\u{1f}note\u{1f}Missing"),
        "the missing note is still in the row:\n{dump}"
    );

    // And the report's visibility finding is the index's two recorded facts,
    // not a second rule.
    assert_eq!(report.visibility_mismatches().len(), 0);

    Ok(())
}

#[test]
fn index_a_note_whose_folder_and_frontmatter_disagree_is_a_report_finding()
-> Result<(), Box<dyn Error>> {
    let notes: [(&str, &str); 1] = [(
        "public/a.md",
        "---\ntitle: A\nvisibility: internal\n---\n\nNothing.\n",
    )];
    let dir = common::workspace("index-visibility", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;
    let note = index
        .note(&NotePath::parse("public/a.md")?)
        .ok_or("no row")?;

    // The index records both facts and resolves neither.
    assert_eq!(
        note.visibility(),
        Some(replen_base::replen_vault::Visibility::Internal)
    );
    assert_eq!(
        note.folder_visibility(),
        Some(replen_base::replen_vault::Visibility::Public)
    );

    // The finding is V4.1's, and it is there.
    let report = vault.report()?;
    assert_eq!(report.visibility_mismatches().len(), 1);
    assert_eq!(
        report.visibility_mismatches()[0].note.as_str(),
        note.path().as_str()
    );

    Ok(())
}
