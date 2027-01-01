//! The round trip: a note parsed and rendered again is the same bytes.
//!
//! # Why this compares bytes and not structures
//!
//! Comparing parsed values proves the parser agrees with itself. Two
//! implementations that both normalise CRLF to LF parse to the same structure
//! and both "round-trip" under that test, while the file on disk is rewritten
//! on the first edit and the user's diff shows every line changed. So every
//! assertion here is `rendered.as_bytes() == bytes_read_from_disk`.
//!
//! # What each fixture is for
//!
//! | Fixture | What a normalising parser would break |
//! |---|---|
//! | `welcome.md` | the ordinary case, so a failure is not a strange-input story |
//! | `wikilinks.md` | links that must not be rewritten, an escape, a code span |
//! | `callouts.md` | the `>` prefix of every line inside a callout |
//! | `fences.md` | code that looks like Markdown, and trailing whitespace in code |
//! | `frontmatter-order.md` | key order, a comment, a nested map |
//! | `trailing-space.md` | trailing spaces and a tab on prose lines |
//! | `no-final-newline.md` | a missing terminator at end of file |
//! | `block-ids.md` | `^id` markers and duplicate headings |
//! | `inline-syntax.md` | code spans, escapes, tags that are not tags |
//! | `_meta/index.md` | the vault's own scaffolding, and a list of links |
//!
//! # The partition assertion
//!
//! `render()` being exact is only meaningful if the parser actually *read* the
//! file rather than storing it. So each fixture is also checked against the
//! structural half: the frontmatter's lines plus every block's lines must equal
//! the number of lines the source splits into. A parser that dropped a block
//! and a renderer that happened to omit it would pass a byte comparison only if
//! both were wrong in the same way; the partition check is the independent
//! statement that nothing was skipped.

#[path = "common/roundtrip.rs"]
mod common;

use std::error::Error;

use replen_base::replen_vault::parse::{Document, line};
use replen_base::replen_vault::{NotePath, Vault};

#[test]
fn roundtrip_is_byte_identical_for_all_ten_fixture_notes() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    let found = vault.note_paths()?;
    let names: Vec<&str> = found.iter().map(NotePath::as_str).collect();
    assert_eq!(names, common::NOTES, "the fixture set changed");

    for path in &found {
        let on_disk = std::fs::read(vault.path_of(path))?;
        let note = vault.read(path)?;

        assert_eq!(
            note.render().as_bytes(),
            on_disk.as_slice(),
            "{path}: a parse and a render changed the bytes"
        );
        assert_eq!(
            note.source().as_bytes(),
            on_disk.as_slice(),
            "{path}: the parser was handed different bytes than the file holds"
        );
    }

    Ok(())
}

#[test]
fn roundtrip_partitions_every_line_of_every_fixture() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;

    for path in vault.note_paths()? {
        let source = std::fs::read_to_string(vault.path_of(&path))?;
        let document = Document::parse(&source)?;

        assert_eq!(
            document.line_count(),
            line::split(&source).len(),
            "{path}: the blocks and the frontmatter do not cover every line"
        );
        assert_eq!(
            document.render(),
            source,
            "{path}: render is not the source"
        );
    }

    Ok(())
}

#[test]
fn roundtrip_survives_a_normalised_write_and_read_back() -> Result<(), Box<dyn Error>> {
    // Normalising is a different operation from reading, and it is the only one
    // that may change the bytes. It must still be idempotent: writing the same
    // note twice cannot produce two files.
    let vault = Vault::open(&common::fixture_vault())?;

    for path in vault.note_paths()? {
        let note = vault.read(&path)?;
        let normalized = note.render_normalized();
        let reparsed = Document::parse(&normalized)?;
        assert_eq!(
            reparsed.render_normalized(),
            normalized,
            "{path}: normalising twice gave two different files"
        );
        assert_eq!(
            reparsed.line_count(),
            line::split(&normalized).len(),
            "{path}: the normalised form does not partition"
        );
    }

    Ok(())
}

#[test]
fn roundtrip_holds_for_endings_the_fixtures_do_not_commit() -> Result<(), Box<dyn Error>> {
    // CRLF is not committed as a fixture: a checkout with `core.autocrlf` set
    // would rewrite it and the test would fail for a reason that is not the
    // parser's. It is still a shape the parser must survive, so it is written
    // at run time, outside the checkout.
    let cases: [(&str, &str); 6] = [
        (
            "crlf",
            "---\r\ntitle: A\r\n---\r\n\r\n# Heading\r\n\r\nbody\r\n",
        ),
        ("lone-cr", "one\rtwo\rthree\r"),
        ("mixed", "one\r\ntwo\nthree\rfour"),
        ("bom", "\u{feff}---\ntitle: A\n---\nbody\n"),
        ("empty", ""),
        ("only-newlines", "\n\n\n"),
    ];

    for (name, source) in cases {
        let document = Document::parse(source)?;
        assert_eq!(
            document.render().as_bytes(),
            source.as_bytes(),
            "{name}: the round trip changed the bytes"
        );
        assert_eq!(
            document.line_count(),
            line::split(source).len(),
            "{name}: the partition lost a line"
        );
    }

    // The same, through the vault, so the file is really read from disk and not
    // only handed to the parser as a string.
    let notes: [(&str, &str); 2] = [
        ("internal/crlf.md", "---\r\ntitle: A\r\n---\r\nbody\r\n"),
        ("internal/lf.md", "---\ntitle: A\n---\nbody\n"),
    ];
    let workspace = common::workspace("endings-vault", &notes)?;
    let vault = Vault::discover(workspace.path())?;
    for path in vault.note_paths()? {
        let on_disk = std::fs::read(vault.path_of(&path))?;
        let note = vault.read(&path)?;
        assert_eq!(note.render().as_bytes(), on_disk.as_slice(), "{path}");
    }

    Ok(())
}

#[test]
fn roundtrip_of_a_document_parsed_twice_is_the_same_document() -> Result<(), Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;

    for path in vault.note_paths()? {
        let source = std::fs::read_to_string(vault.path_of(&path))?;
        let once = Document::parse(&source)?;
        let twice = Document::parse(&once.render())?;
        assert_eq!(
            once, twice,
            "{path}: parsing is not a function of the bytes"
        );
    }

    Ok(())
}
