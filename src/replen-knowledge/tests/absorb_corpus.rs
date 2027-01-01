//! The corpus parses into this tree's document type (X7.9a).
//!
//! Every test is named `absorb_corpus_*` so the item's evidence command -
//! `cargo test -p replen-knowledge --locked -- absorb_corpus` - selects exactly
//! this suite.

use std::error::Error;
use std::path::Path;

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_knowledge::absorb_corpus::{
    Corpus, CorpusDeclaration, CorpusDocument, DocKind, Section, declaration_path, parse_document,
};
use replen_base::replen_testkit::TempDir;

type Fallible<T> = Result<T, Box<dyn Error>>;

/// Writes one fixture file, creating the directories it needs.
fn write(root: &Path, relative: &str, text: &str) -> Fallible<()> {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// A declaration shaped like `corpus.json` under the marker: two directory roots and one
/// file root, with the `docs` root excluding the two paths another root or no
/// root should own.
const DECLARATION: &str = r#"{
  "version": 1,
  "derived_index": "index",
  "roots": [
    {"id": "records", "path": "records", "kind": "adr",
     "include": ["**/*.md"], "exclude": []},
    {"id": "docs", "path": "docs", "kind": "wiki",
     "include": ["**/*.md"], "exclude": ["adr/**", "coverage.md"]},
    {"id": "coverage", "path": "docs/coverage.md", "kind": "coverage",
     "include": [], "exclude": []}
  ]
}"#;

/// The section an anchor names, as a `Result`: a test that asks for a section
/// the document does not have fails with the anchor rather than a panic.
fn section<'a>(document: &'a CorpusDocument, anchor: &str) -> Fallible<&'a Section> {
    document
        .section(anchor)
        .ok_or_else(|| format!("the document has no section `{anchor}`").into())
}

/// One document with a preamble, nested headings, a fenced block that looks
/// like a heading, and two headings with the same text.
const DOCUMENT: &str = "\
intro before the title

# ADR-0001: A decision

**Status:** ✅ Accepted

## Context

Some context.

### Deeper

Deeper text.

## Decision

The decision.

```md
# not a heading
```

## Decision

The second decision with a duplicate heading.
";

#[test]
fn absorb_corpus_a_document_is_its_sections_and_its_hash() -> Fallible<()> {
    let id = format!("{WORKSPACE_MARKER}/records/adr/0001-a-decision.md");
    let document = parse_document(&id, DocKind::Adr, DOCUMENT.as_bytes())?;

    assert_eq!(document.id, id);
    assert_eq!(document.kind, DocKind::Adr);
    assert_eq!(document.bytes, DOCUMENT.len());
    assert_eq!(document.content_hash.len(), 16);
    assert!(document.content_hash.chars().all(|c| c.is_ascii_hexdigit()));

    let anchors: Vec<&str> = document
        .sections
        .iter()
        .map(|section| section.anchor.as_str())
        .collect();
    assert_eq!(
        anchors,
        vec![
            "",
            "adr-0001-a-decision",
            "context",
            "deeper",
            "decision",
            "decision-1",
        ]
    );

    // The preamble is its own section, and the title heading does not absorb
    // the body of the heading below it.
    let preamble = section(&document, "")?;
    assert_eq!(preamble.level, 0);
    assert_eq!(preamble.line, 1);
    assert_eq!(preamble.end_line, 1);
    assert_eq!(preamble.text, "intro before the title");

    let title = section(&document, "adr-0001-a-decision")?;
    assert_eq!(title.level, 1);
    assert_eq!(title.line, 3);
    assert!(title.text.contains("**Status:** ✅ Accepted"));
    assert!(!title.text.contains("Some context."));

    // A body is the lines after its heading verbatim, with the trailing blank
    // lines dropped and the leading one kept: the blank line that separates a
    // heading from its prose is part of the text between the headings.
    let context = section(&document, "context")?;
    assert_eq!(context.line, 7);
    assert_eq!(context.text, "\nSome context.");

    let deeper = section(&document, "deeper")?;
    assert_eq!(deeper.level, 3);
    assert_eq!(deeper.text, "\nDeeper text.");

    // A fenced block is body text, never a section: `# not a heading` is not
    // one of the anchors, and the fence stays in the body it belongs to.
    assert!(
        document
            .sections
            .iter()
            .all(|section| section.heading != "not a heading")
    );
    assert!(
        section(&document, "decision")?
            .text
            .contains("# not a heading")
    );

    // The duplicate heading takes the vault's numbered anchor, so both are
    // addressable.
    let second = section(&document, "decision-1")?;
    assert_eq!(
        second.text,
        "\nThe second decision with a duplicate heading."
    );
    Ok(())
}

#[test]
fn absorb_corpus_provenance_survives_a_round_trip() -> Fallible<()> {
    let document = parse_document("docs/wiki/logging.md", DocKind::Wiki, DOCUMENT.as_bytes())?;
    let context = section(&document, "context")?;
    let provenance = document.provenance(context);

    assert_eq!(provenance.path, "docs/wiki/logging.md");
    assert_eq!(provenance.anchor, "context");
    assert_eq!(provenance.line, context.line);
    assert_eq!(provenance.line, 7);
    assert_eq!(provenance.content_hash, document.content_hash);
    assert_eq!(provenance.id(), "docs/wiki/logging.md#context");

    // The three facts a result will carry - the path, the anchor's line and the
    // content hash - survive a trip through the wire shape and back.
    let text = serde_json::to_string(&provenance)?;
    let back: replen_base::replen_knowledge::absorb_corpus::DocumentProvenance =
        serde_json::from_str(&text)?;
    assert_eq!(back, provenance);
    assert_eq!(back.path, "docs/wiki/logging.md");
    assert_eq!(back.line, 7);
    assert_eq!(back.content_hash, document.content_hash);

    // The preamble is addressed by the bare path, which is what a result about
    // the whole document carries.
    let preamble = section(&document, "")?;
    assert_eq!(document.provenance(preamble).id(), "docs/wiki/logging.md");
    assert_eq!(
        document.provenance_of("context"),
        Some(provenance),
        "an anchor is enough to name the provenance a result carries"
    );
    Ok(())
}

#[test]
fn absorb_corpus_the_hash_is_the_trees_note_hash() -> Fallible<()> {
    let document = parse_document("docs/a.md", DocKind::Wiki, DOCUMENT.as_bytes())?;
    assert_eq!(
        document.content_hash,
        replen_base::replen_graph::schema::digest(DOCUMENT),
        "a corpus document hashes to what the vault records for a note of the same bytes"
    );

    // The hash is over the bytes: one changed byte is a different document.
    let changed = DOCUMENT.replace("Some context.", "Some other context.");
    let other = parse_document("docs/a.md", DocKind::Wiki, changed.as_bytes())?;
    assert_ne!(other.content_hash, document.content_hash);

    // And the same bytes hash the same, twice.
    let again = parse_document("docs/a.md", DocKind::Wiki, DOCUMENT.as_bytes())?;
    assert_eq!(again.content_hash, document.content_hash);
    Ok(())
}

#[test]
fn absorb_corpus_reads_the_declared_roots_in_id_order() -> Fallible<()> {
    let fixture = TempDir::new("absorb-corpus-discovery")?;
    write(
        fixture.path(),
        "records/0001-a.md",
        "# ADR-0001: A\n\nbody\n",
    )?;
    write(fixture.path(), "records/notes.txt", "not markdown\n")?;
    write(
        fixture.path(),
        "docs/architecture.md",
        "# Architecture\n\nbody\n",
    )?;
    write(fixture.path(), "docs/wiki/logging.md", "# Logging\n")?;
    write(fixture.path(), "docs/adr/0001-pointer.md", "# Pointer\n")?;
    write(fixture.path(), "docs/coverage.md", "# Matrix\n")?;
    write(fixture.path(), "elsewhere/ignored.md", "# Ignored\n")?;

    let declaration = CorpusDeclaration::parse(DECLARATION)?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;

    let ids: Vec<&str> = corpus
        .documents()
        .iter()
        .map(|document| document.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "docs/architecture.md",
            "docs/coverage.md",
            "docs/wiki/logging.md",
            "records/0001-a.md",
        ],
        "documents are sorted by id, a non-Markdown file is not one, the docs root's \
         `adr/**` exclude holds, and a file no root declares is not read"
    );

    let kinds: Vec<DocKind> = corpus
        .documents()
        .iter()
        .map(|document| document.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            DocKind::Wiki,
            DocKind::Coverage,
            DocKind::Wiki,
            DocKind::Adr,
        ]
    );

    // The file root is read once, by the root that names it, not by the
    // directory root that excludes it.
    assert!(corpus.document("docs/coverage.md").is_some());
    assert_eq!(
        corpus
            .documents()
            .iter()
            .filter(|document| document.id == "docs/coverage.md")
            .count(),
        1
    );

    // The corpus keeps what it read, and nothing else.
    assert_eq!(corpus.root(), fixture.path());
    assert_eq!(corpus.declaration(), &declaration);
    assert!(corpus.document("docs/adr/0001-pointer.md").is_none());
    assert!(corpus.document("elsewhere/ignored.md").is_none());
    Ok(())
}

#[test]
fn absorb_corpus_a_document_the_parser_cannot_read_is_refused_by_name() -> Fallible<()> {
    // Unterminated frontmatter is a defect the vault's parser names by line, and
    // the corpus carries that sentence through rather than flattening it.
    let defect = parse_document("docs/broken.md", DocKind::Wiki, b"---\nid: 1\n# A\n")
        .err()
        .ok_or("a document the parser cannot read was parsed")?;
    assert_eq!(defect.code(), "schema.invalid");
    assert!(
        defect
            .to_string()
            .starts_with("corpus file `docs/broken.md` could not be parsed:"),
        "{defect}"
    );
    assert!(defect.to_string().contains("line"), "{defect}");
    Ok(())
}

/// A declaration of one directory root that reads Markdown.
const ONE_ROOT: &str = r#"{"version":1,"roots":[
  {"id":"records","path":"records","kind":"adr","include":["**/*.md"]}]}"#;

#[test]
fn absorb_corpus_refuses_an_empty_corpus() -> Fallible<()> {
    // A declaration that declares no roots at all.
    let error = CorpusDeclaration::parse(r#"{"version":1,"roots":[]}"#)
        .err()
        .ok_or("a declaration with no roots parsed")?;
    assert_eq!(error.code(), "schema.invalid");
    let message = error.to_string();
    assert!(
        message.starts_with("a corpus with no documents is empty: "),
        "{message}"
    );
    assert!(message.contains("no roots"), "{message}");

    // A declaration whose roots are there and match nothing.
    let fixture = TempDir::new("absorb-corpus-empty")?;
    std::fs::create_dir_all(fixture.path().join("records"))?;
    let declaration = CorpusDeclaration::parse(ONE_ROOT)?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("a corpus with no documents was read")?;
    assert_eq!(error.code(), "schema.invalid");
    let message = error.to_string();
    assert!(
        message.starts_with("a corpus with no documents is empty: "),
        "{message}"
    );
    assert!(message.contains("records"), "{message}");
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_duplicate_document_id() -> Fallible<()> {
    // The directory root and the file root both claim `docs/a.md`. The second
    // root would have changed the kind, so the collision is refused rather than
    // silently resolved in whichever order the roots were walked.
    let fixture = TempDir::new("absorb-corpus-duplicate")?;
    write(fixture.path(), "docs/a.md", "# A\n")?;
    let declaration = CorpusDeclaration::parse(
        r#"{"version":1,"roots":[
             {"id":"docs","path":"docs","kind":"wiki","include":["**/*.md"]},
             {"id":"docs-file","path":"docs/a.md","kind":"adr"}]}"#,
    )?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("two roots claiming one document were read")?;
    assert_eq!(error.code(), "schema.invalid");
    assert_eq!(
        error.to_string(),
        "two roots claim the document `docs/a.md`: `docs` and `docs-file`"
    );
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_file_that_is_not_utf8() -> Fallible<()> {
    let fixture = TempDir::new("absorb-corpus-utf8")?;
    std::fs::create_dir_all(fixture.path().join("records"))?;
    std::fs::write(fixture.path().join("records/bad.md"), [0xff, 0xfe, 0x00])?;
    let declaration = CorpusDeclaration::parse(ONE_ROOT)?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("a file that is not UTF-8 was read")?;
    assert_eq!(error.code(), "schema.invalid");
    let message = error.to_string();
    assert!(
        message.starts_with("corpus file `records/bad.md` is not UTF-8: "),
        "{message}"
    );
    assert!(message.contains("offset 0"), "{message}");

    // The same refusal from the pure function, with no filesystem at all: the
    // offset is the first invalid byte, not the file's length.
    let defect = parse_document("records/bad.md", DocKind::Adr, b"# A\n\xff\n")
        .err()
        .ok_or("bytes that are not UTF-8 were parsed")?;
    assert_eq!(
        defect.to_string(),
        "corpus file `records/bad.md` is not UTF-8: the first invalid byte is at offset 4"
    );
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_version_it_does_not_read() -> Fallible<()> {
    // The version is a promise about the shape of the fields, so it is compared
    // rather than carried: reading this shape out of a declaration that
    // announced another one is how a field changes meaning without a refusal.
    // The refusal names the number it found and the number it reads.
    let error = CorpusDeclaration::parse(
        r#"{"version":99,"roots":[{"id":"r","path":"r","kind":"wiki","include":["**/*.md"]}]}"#,
    )
    .err()
    .ok_or("a declaration of a version this parser does not read was parsed")?;
    assert_eq!(error.code(), "schema.invalid");
    assert_eq!(
        error.to_string(),
        "the corpus declaration declares version 99, which this parser does not read: it reads \
         version 1"
    );

    // The version this parser reads is accepted, written and defaulted, and the
    // default is the version rather than a second number beside it.
    for text in [
        r#"{"version":1,"roots":[{"id":"r","path":"r","kind":"wiki","include":["**/*.md"]}]}"#,
        r#"{"roots":[{"id":"r","path":"r","kind":"wiki","include":["**/*.md"]}]}"#,
    ] {
        let declaration = CorpusDeclaration::parse(text)?;
        assert_eq!(declaration.version, 1);
        assert_eq!(
            declaration.version,
            replen_base::replen_knowledge::absorb_corpus::DECLARATION_VERSION
        );
    }
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_declared_path_that_does_not_exist() -> Fallible<()> {
    let fixture = TempDir::new("absorb-corpus-missing")?;
    let declaration = CorpusDeclaration::parse(ONE_ROOT)?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("a declared path that is not there was read")?;
    assert_eq!(error.code(), "path.not_found");
    let message = error.to_string();
    assert!(
        message.starts_with("corpus root `records` names `records`, which does not exist"),
        "{message}"
    );
    assert!(message.contains("No such file or directory"), "{message}");

    // The declaration file itself is the same refusal, and it says which file.
    let missing = fixture.path().join(declaration_path());
    let error = CorpusDeclaration::load(&missing)
        .err()
        .ok_or("a declaration that is not there was read")?;
    assert_eq!(error.code(), "path.not_found");
    let message = error.to_string();
    assert!(
        message.starts_with("the corpus declaration `")
            && message.contains(&format!("{WORKSPACE_MARKER}/corpus.json")),
        "{message}"
    );
    assert!(message.contains("could not be read"), "{message}");
    assert!(message.contains("No such file or directory"), "{message}");

    // The workspace root itself is the same fact one level up, and it is named
    // as the workspace rather than as a root the declaration made up.
    let error = Corpus::read(&fixture.path().join("gone"), &declaration)
        .err()
        .ok_or("a workspace root that is not there was read")?;
    assert_eq!(error.code(), "path.not_found");
    let message = error.to_string();
    assert!(
        message.starts_with("the workspace root `") && message.contains("gone`"),
        "{message}"
    );
    assert!(message.contains("could not be resolved"), "{message}");
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_root_outside_the_workspace() -> Fallible<()> {
    for path in ["../elsewhere", "/etc", ""] {
        let text = format!(
            r#"{{"version":1,"roots":[{{"id":"r","path":"{path}","kind":"wiki","include":["**/*.md"]}}]}}"#
        );
        let error = CorpusDeclaration::parse(&text)
            .err()
            .ok_or("a root outside the workspace parsed")?;
        assert_eq!(error.code(), "path.outside_workspace");
        let message = error.to_string();
        assert!(
            message.contains("which is not a repository-relative path"),
            "{message}"
        );
    }
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_derived_index_outside_the_workspace() -> Fallible<()> {
    // `derived_index` is the directory a rebuild deletes (X7.9b), so a value
    // that is absolute or climbs with `..` is a delete-anywhere primitive. The
    // field is public here, so the parser is where the rule is cheap: the same
    // one every declared root is held to.
    for path in [
        String::from("/etc"),
        String::from("../elsewhere"),
        format!("{WORKSPACE_MARKER}/../../elsewhere"),
        String::from("."),
        String::from("./"),
    ] {
        let text = format!(
            r#"{{"version":1,"derived_index":"{path}","roots":[
                 {{"id":"r","path":"records","kind":"adr","include":["**/*.md"]}}]}}"#
        );
        let error = CorpusDeclaration::parse(&text)
            .err()
            .ok_or("a derived index outside the workspace parsed")?;
        assert_eq!(error.code(), "path.outside_workspace");
        let message = error.to_string();
        assert!(
            message.starts_with("the corpus declaration's `derived_index` names `"),
            "{message}"
        );
        assert!(message.contains(&path), "{message}");
        assert!(
            message.contains(
                "which is not a repository-relative path to a directory below the workspace root"
            ),
            "{message}"
        );
    }

    // Empty is absent, not a refusal: the field is optional and a declaration
    // that names no derived index names nothing to delete.
    let declaration = CorpusDeclaration::parse(ONE_ROOT)?;
    assert_eq!(declaration.derived_index, "");
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_file_root_that_declares_globs() -> Fallible<()> {
    // `accepts` is reached only from the directory branch, so a glob on a file
    // root was present and inert: a declaration saying a file root includes
    // `**/*.md` reads as a filter and is not one. It is refused rather than
    // applied, because there is nothing for it to filter - the root is one
    // document - and a field that is present and does nothing is a lie the next
    // reader has no way to see.
    let fixture = TempDir::new("absorb-corpus-file-root-filtered")?;
    write(fixture.path(), "docs/coverage.md", "# Matrix\n")?;
    for (fields, declared) in [
        (r#""include":["**/*.md"]"#, "`include`"),
        (r#""exclude":["adr/**"]"#, "`exclude`"),
        (
            r#""include":["**/*.md"],"exclude":["adr/**"]"#,
            "`include` and `exclude`",
        ),
    ] {
        let text = format!(
            r#"{{"version":1,"roots":[{{"id":"coverage","path":"docs/coverage.md","kind":"coverage",{fields}}}]}}"#
        );
        let declaration = CorpusDeclaration::parse(&text)?;
        let error = Corpus::read(fixture.path(), &declaration)
            .err()
            .ok_or("a file root that declares globs was read")?;
        assert_eq!(error.code(), "schema.invalid");
        let message = error.to_string();
        assert!(
            message.starts_with(
                "corpus root `coverage` names the file `docs/coverage.md` and declares "
            ),
            "{message}"
        );
        assert!(message.contains(declared), "{message}");
        assert!(
            message.contains("which a file root never applies"),
            "{message}"
        );
    }
    Ok(())
}

#[test]
fn absorb_corpus_a_kind_is_the_name_its_declaration_spells() -> Fallible<()> {
    // Every variant of the closed set, both ways: the spelling a declaration
    // writes and the name `as_str` answers. `other` is the one no root in
    // `corpus.json` under the marker reaches, and X7.9b depends on it for a root that is
    // neither a record, a wiki page nor the matrix, so the variant and the
    // method are pinned here rather than discovered there.
    for (spelling, kind) in [
        ("adr", DocKind::Adr),
        ("wiki", DocKind::Wiki),
        ("coverage", DocKind::Coverage),
        ("other", DocKind::Other),
    ] {
        let text = format!(
            r#"{{"version":1,"roots":[{{"id":"r","path":"r","kind":"{spelling}","include":["**/*.md"]}}]}}"#
        );
        let declaration = CorpusDeclaration::parse(&text)?;
        assert_eq!(declaration.roots[0].kind, kind, "`{spelling}` parses");
        assert_eq!(kind.as_str(), spelling, "{kind:?} answers its spelling");
    }

    // An unknown kind is not silently `other`: "a kind this tree does not know"
    // and "anything else" are different facts, and only the second is a
    // document.
    let error = CorpusDeclaration::parse(
        r#"{"version":1,"roots":[{"id":"r","path":"r","kind":"report","include":["**/*.md"]}]}"#,
    )
    .err()
    .ok_or("a kind this tree does not know parsed")?;
    assert_eq!(error.code(), "schema.invalid");
    Ok(())
}

#[test]
fn absorb_corpus_refuses_a_directory_root_with_no_include() -> Fallible<()> {
    // "No filter" would read a stray `logo.png` as a document and then refuse
    // the whole corpus for its bytes, so a directory root has to say which
    // files it means.
    let fixture = TempDir::new("absorb-corpus-no-include")?;
    std::fs::create_dir_all(fixture.path().join("records"))?;
    std::fs::write(
        fixture.path().join("records/logo.png"),
        [0x89, b'P', b'N', b'G'],
    )?;
    let declaration = CorpusDeclaration::parse(
        r#"{"version":1,"roots":[{"id":"records","path":"records","kind":"adr"}]}"#,
    )?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("a directory root with no include was read")?;
    let message = error.to_string();
    assert!(
        message.starts_with("corpus root `records` names the directory `records`"),
        "{message}"
    );
    assert!(message.contains("declares no `include` glob"), "{message}");
    Ok(())
}

#[test]
fn absorb_corpus_a_document_with_no_heading_is_one_section() -> Fallible<()> {
    // Prose without a title is still a document a result can point at, so it is
    // one section - the whole file - rather than no section at all.
    let document = parse_document("docs/plain.md", DocKind::Wiki, b"just prose\nmore prose\n")?;
    assert_eq!(document.sections.len(), 1);
    let only = section(&document, "")?;
    assert_eq!(only.level, 0);
    assert_eq!(only.line, 1);
    assert_eq!(only.end_line, 2);
    assert_eq!(only.text, "just prose\nmore prose");
    assert_eq!(
        document.provenance_of(""),
        Some(document.provenance(only)),
        "the whole document is addressable by its bare path"
    );

    // An empty file is the same shape with nothing in it: addressable, empty.
    let empty = parse_document("docs/empty.md", DocKind::Wiki, b"")?;
    assert_eq!(empty.sections.len(), 1);
    assert_eq!(empty.sections[0].text, "");
    assert_eq!(empty.sections[0].end_line, 1);
    Ok(())
}

#[test]
fn absorb_corpus_does_not_follow_a_symlink_out_of_the_workspace() -> Fallible<()> {
    // A link is a path to somewhere else, and the corpus is the workspace. Three
    // places can be a link, and each is refused or skipped where it is found:
    // an entry inside a walked directory, a declared root that is a file link,
    // and a declared root that is a directory link. The last two are the ones
    // `std::fs::metadata` follows, which is why the root is resolved before it
    // is read.
    let fixture = TempDir::new("absorb-corpus-symlink")?;
    write(fixture.path(), "records/0001-a.md", "# ADR-0001: A\n")?;
    write(fixture.path(), "docs/real.md", "# Real\n")?;
    let outside = TempDir::new("absorb-corpus-symlink-target")?;
    write(outside.path(), "secret.md", "# Not the corpus\n")?;
    write(outside.path(), "nested/other.md", "# Also not the corpus\n")?;

    // 1. An entry inside a declared root. `DirEntry::file_type` does not follow
    //    it, so a symlink is neither a directory nor a file and never becomes a
    //    document - a link to a file outside the root would otherwise be read,
    //    hashed and reported under a path that is not the file's.
    std::os::unix::fs::symlink(
        outside.path().join("secret.md"),
        fixture.path().join("records/linked.md"),
    )?;
    let declaration = CorpusDeclaration::parse(ONE_ROOT)?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let ids: Vec<&str> = corpus
        .documents()
        .iter()
        .map(|document| document.id.as_str())
        .collect();
    assert_eq!(ids, vec!["records/0001-a.md"]);

    // 2. A declared root that is a link to a file outside the workspace. Reading
    //    it would hash bytes the workspace does not hold and report them under
    //    the workspace-relative id `docs/linked.md`.
    std::os::unix::fs::symlink(
        outside.path().join("secret.md"),
        fixture.path().join("docs/linked.md"),
    )?;
    let declaration = CorpusDeclaration::parse(
        r#"{"version":1,"roots":[
             {"id":"docs-file","path":"docs/linked.md","kind":"wiki"}]}"#,
    )?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("a declared file root that is a link outside the workspace was read")?;
    assert_eq!(error.code(), "path.outside_workspace");
    let message = error.to_string();
    assert!(
        message.starts_with("corpus root `docs-file` names `docs/linked.md`, which resolves to `"),
        "{message}"
    );
    assert!(message.contains("secret.md`"), "{message}");
    assert!(message.contains("outside the workspace at `"), "{message}");

    // 3. A declared root that is a link to a directory outside the workspace.
    //    This is the case that would add a document the workspace does not
    //    contain, under an id built from the link's name.
    std::os::unix::fs::symlink(
        outside.path().join("nested"),
        fixture.path().join("records/nested"),
    )?;
    let declaration = CorpusDeclaration::parse(
        r#"{"version":1,"roots":[
             {"id":"nested","path":"records/nested","kind":"wiki","include":["**/*.md"]}]}"#,
    )?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("a declared directory root that is a link outside the workspace was read")?;
    assert_eq!(error.code(), "path.outside_workspace");
    let message = error.to_string();
    assert!(
        message.starts_with("corpus root `nested` names `records/nested`, which resolves to `"),
        "{message}"
    );
    assert!(message.contains("nested`"), "{message}");
    assert!(message.contains("outside the workspace at `"), "{message}");

    // 4. A link in the middle of a declared path. `docs/alias` is a link to a
    //    directory outside the workspace, so `docs/alias/nested` is not itself
    //    a link: `symlink_metadata` on it answers "a directory", and only
    //    resolving it shows where it lives. This is why the guard resolves the
    //    root instead of refusing a root that is a link.
    std::os::unix::fs::symlink(outside.path(), fixture.path().join("docs/alias"))?;
    let declaration = CorpusDeclaration::parse(
        r#"{"version":1,"roots":[
             {"id":"deep","path":"docs/alias/nested","kind":"wiki","include":["**/*.md"]}]}"#,
    )?;
    let error = Corpus::read(fixture.path(), &declaration)
        .err()
        .ok_or("a declared root reached through a link outside the workspace was read")?;
    assert_eq!(error.code(), "path.outside_workspace");
    let message = error.to_string();
    assert!(
        message.starts_with("corpus root `deep` names `docs/alias/nested`, which resolves to `"),
        "{message}"
    );

    // An entry link is skipped wherever it points, including back inside the
    // workspace: the walk never follows one, so containment is the root's rule
    // and skipping is the entry's. That is the behaviour this test keeps.
    std::os::unix::fs::symlink(
        fixture.path().join("docs/real.md"),
        fixture.path().join("records/inside.md"),
    )?;
    let declaration = CorpusDeclaration::parse(
        r#"{"version":1,"roots":[
             {"id":"records","path":"records","kind":"adr","include":["**/*.md"]}]}"#,
    )?;
    let corpus = Corpus::read(fixture.path(), &declaration)?;
    let ids: Vec<&str> = corpus
        .documents()
        .iter()
        .map(|document| document.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["records/0001-a.md"],
        "an entry link is still skipped, wherever it points"
    );
    Ok(())
}

#[test]
fn absorb_corpus_an_unreadable_directory_is_refused_not_skipped() -> Fallible<()> {
    // A directory the walker cannot read is a corpus that is shorter than the
    // one declared. Skipping it would leave every later query answering from a
    // corpus nobody said was partial, so it is refused and the root is named.
    let fixture = TempDir::new("absorb-corpus-unreadable")?;
    write(fixture.path(), "records/0001-a.md", "# ADR-0001: A\n")?;
    let closed = fixture.path().join("records/closed");
    std::fs::create_dir(&closed)?;
    write(fixture.path(), "records/closed/hidden.md", "# Hidden\n")?;

    let declaration = CorpusDeclaration::parse(ONE_ROOT)?;
    std::fs::set_permissions(&closed, std::os::unix::fs::PermissionsExt::from_mode(0o000))?;
    let outcome = Corpus::read(fixture.path(), &declaration);
    // Restore before the fixture drops: `TempDir` removes its directory and
    // panics when it cannot, which is the cleanup rule this tree keeps.
    std::fs::set_permissions(&closed, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;

    let error = outcome
        .err()
        .ok_or("a corpus with an unreadable directory was read")?;
    assert_eq!(error.code(), "path.invalid");
    let message = error.to_string();
    assert!(
        message.starts_with("corpus root `records` names `records`, which could not be read"),
        "{message}"
    );
    assert!(message.contains("Permission denied"), "{message}");
    Ok(())
}

#[test]
fn absorb_corpus_reads_crlf_and_lone_cr_line_endings() -> Fallible<()> {
    // The vault's splitter recognises `\n`, `\r\n` and a lone `\r`, and the
    // section lines are counted with the same splitter. `str::lines` would count
    // a lone-CR document as one line, so every body after the first heading
    // would be read from the wrong offset - or out of range.
    for (label, text) in [
        ("lf", "# A\n\nfirst\n\n## B\n\nsecond\n"),
        ("crlf", "# A\r\n\r\nfirst\r\n\r\n## B\r\n\r\nsecond\r\n"),
        ("cr", "# A\r\rfirst\r\r## B\r\rsecond\r"),
    ] {
        let document = parse_document("docs/eol.md", DocKind::Wiki, text.as_bytes())?;
        let anchors: Vec<&str> = document
            .sections
            .iter()
            .map(|section| section.anchor.as_str())
            .collect();
        assert_eq!(anchors, vec!["a", "b"], "{label}: anchors");
        let first = section(&document, "a")?;
        assert_eq!(first.line, 1, "{label}: the title's line");
        assert_eq!(first.text, "\nfirst", "{label}: the title's body");
        let second = section(&document, "b")?;
        assert_eq!(second.line, 5, "{label}: the second heading's line");
        assert_eq!(second.text, "\nsecond", "{label}: the second body");
        assert_eq!(second.end_line, 7, "{label}: the second body's last line");
    }
    Ok(())
}
