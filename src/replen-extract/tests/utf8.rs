//! Byte accuracy: a range's column is a byte offset, not a character offset.
//!
//! # The bug this file exists for
//!
//! The fixture puts multi-byte characters before a symbol on the same line. A
//! character-counting column and a byte-counting column differ there by exactly
//! the extra bytes, so a test that passes on this file passes on both - and a
//! test on an ASCII-only file cannot tell them apart at all.
//!
//! It matters because the graph stores the range the precise tier writes, and
//! SCIP's character position is a byte offset within the line. Two tiers that
//! disagree about a column produce two rows for one symbol.

#[path = "common/fixture.rs"]
mod fixture;
#[path = "common/fixtures.rs"]
mod fixtures;
#[path = "common/tests_dir.rs"]
mod tests_dir;

use replen_base::replen_extract::{Language, extract};

const PATH: &str = "tests/fixtures/rust/utf8.rs";

#[test]
fn a_multibyte_character_before_a_symbol_shifts_the_byte_column()
-> Result<(), Box<dyn std::error::Error>> {
    let source = fixture::fixture(PATH)?;
    let outline = extract(Language::Rust, PATH, &source)?;

    let symbol = outline
        .symbols
        .iter()
        .find(|symbol| symbol.name == "SECOND")
        .ok_or_else(|| format!("{PATH} no longer declares SECOND"))?;
    let line = source
        .lines()
        .nth(symbol.range.start_line as usize)
        .ok_or_else(|| format!("line {} is not in {PATH}", symbol.range.start_line))?;
    // The declaration starts at `const`, and the multibyte `é` earlier on the
    // line is why its byte column and its character column differ.
    let byte_column = line
        .find("const SECOND")
        .ok_or_else(|| format!("`const SECOND` is not on line {}", symbol.range.start_line))?;
    let character_column = line
        .get(..byte_column)
        .ok_or("the byte column is not a character boundary")?
        .chars()
        .count();

    assert_ne!(
        byte_column, character_column,
        "the fixture no longer has a multi-byte character before the symbol"
    );
    assert_eq!(
        symbol.range.start_col as usize, byte_column,
        "the column is a character offset, not a byte offset"
    );
    assert_eq!(
        symbol.span.text(&source),
        Some("const SECOND: u8 = 2;"),
        "the byte span does not cover the declaration"
    );
    Ok(())
}

#[test]
fn a_symbol_whose_own_name_is_multibyte_keeps_its_bytes() -> Result<(), Box<dyn std::error::Error>>
{
    let source = fixture::fixture(PATH)?;
    let outline = extract(Language::Rust, PATH, &source)?;

    let symbol = outline
        .symbols
        .iter()
        .find(|symbol| symbol.name == "NAÏVE")
        .ok_or_else(|| format!("{PATH} no longer declares `NAÏVE`"))?;
    let written = symbol
        .span
        .text(&source)
        .ok_or("the span of NAÏVE is not on a character boundary")?;
    assert_eq!(written, "const NAÏVE: u8 = 3;");
    assert!(
        symbol.span.len() > written.chars().count(),
        "the fixture's symbol name is no longer multi-byte"
    );
    // One line, so the range's width and the span's width are the same number
    // of bytes: a character-counting column would report fewer.
    assert_eq!(
        (symbol.range.end_col - symbol.range.start_col) as usize,
        symbol.span.len()
    );
    Ok(())
}

#[test]
fn a_doc_comment_with_accents_survives_the_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let source = fixture::fixture(PATH)?;
    let outline = extract(Language::Rust, PATH, &source)?;
    let symbol = outline
        .symbols
        .iter()
        .find(|symbol| symbol.name == "after_unicode")
        .ok_or_else(|| format!("{PATH} no longer declares after_unicode"))?;
    assert_eq!(
        symbol.doc.as_deref(),
        Some("Doc with accents: café."),
        "the doc comment did not survive the byte ranges"
    );
    Ok(())
}

#[test]
fn every_span_of_every_fixture_slices_its_own_text() -> Result<(), Box<dyn std::error::Error>> {
    for fixture in fixtures::fixtures()? {
        let outline = extract(fixture.language, &fixture.path, &fixture.source)?;
        for symbol in &outline.symbols {
            assert!(
                symbol.span.text(&fixture.source).is_some(),
                "{}: the span of `{}` is not on a character boundary",
                fixture.path,
                symbol.qualified
            );
        }
        for reference in &outline.references {
            assert!(
                reference.span.text(&fixture.source).is_some(),
                "{}: the span of `{}` is not on a character boundary",
                fixture.path,
                reference.name
            );
        }
        for import in &outline.imports {
            assert!(
                import.span.text(&fixture.source).is_some(),
                "{}: the span of `{}` is not on a character boundary",
                fixture.path,
                import.text
            );
        }
    }
    Ok(())
}
