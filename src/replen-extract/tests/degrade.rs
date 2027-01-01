//! Degradation: a syntax error yields a partial outline, never a crash.
//!
//! # What "never a crash" means here
//!
//! tree-sitter parses anything, so the extractor never has to refuse a file for
//! being wrong. The two things that could still go wrong are a panic while
//! walking a malformed tree and an empty outline that hides the failure. This
//! file pins both: the symbols before the error are still there, the error count
//! is not zero, and no input produces a panic.

#[path = "common/fixture.rs"]
mod fixture;
#[path = "common/tests_dir.rs"]
mod tests_dir;

use replen_base::replen_extract::{Language, extract};

const BROKEN: &str = "tests/fixtures/rust/broken.rs";

#[test]
fn a_syntax_error_degrades_to_a_partial_outline() -> Result<(), Box<dyn std::error::Error>> {
    let source = fixture::fixture(BROKEN)?;
    let outline = extract(Language::Rust, BROKEN, &source)?;

    let names: Vec<&str> = outline
        .symbols
        .iter()
        .map(|symbol| symbol.name.as_str())
        .collect();
    assert!(
        names.contains(&"first"),
        "the symbol before the error was lost: {names:?}"
    );
    assert!(
        names.contains(&"second"),
        "the symbol before the error was lost: {names:?}"
    );
    assert!(
        outline.errors > 0,
        "a file with a syntax error reported no error"
    );
    // The outline is renderable, which is the property that matters to a caller:
    // a partial answer it can print, rather than an error it must handle.
    assert!(outline.render().contains("errors: "));
    Ok(())
}

#[test]
fn an_unparseable_file_still_yields_an_outline() -> Result<(), Box<dyn std::error::Error>> {
    // Every language, on a file that is nothing but noise. The answer is an
    // outline with whatever the grammar could salvage, and no panic.
    for language in Language::ALL {
        let path = format!(
            "tests/fixtures/{}/noise.{}",
            language.name(),
            language.name()
        );
        let outline = extract(*language, &path, "@@@ !!! ??? {{{ }}} <<< >>>")?;
        assert!(
            outline.errors > 0,
            "{} parsed pure noise without an error",
            language.name()
        );
        assert!(outline.render().ends_with('\n'));
    }
    Ok(())
}

#[test]
fn an_empty_file_is_an_empty_outline() -> Result<(), Box<dyn std::error::Error>> {
    for language in Language::ALL {
        let path = format!("tests/fixtures/{}/empty", language.name());
        let outline = extract(*language, &path, "")?;
        assert!(outline.symbols.is_empty(), "{}", language.name());
        assert_eq!(outline.errors, 0, "{}", language.name());
        assert_eq!(outline.references.len(), 0, "{}", language.name());
    }
    Ok(())
}

#[test]
fn a_truncated_file_keeps_what_it_could_parse() -> Result<(), Box<dyn std::error::Error>> {
    // A truncation at every byte of a real fixture: no cut may panic, and every
    // cut must produce an outline.
    let source = fixture::fixture("tests/fixtures/rust/demo.rs")?;
    let whole = extract(Language::Rust, "tests/fixtures/rust/demo.rs", &source)?;
    for cut in 0..source.len() {
        let Some(prefix) = source.get(..cut) else {
            continue;
        };
        let outline = extract(Language::Rust, "tests/fixtures/rust/demo.rs", prefix)?;
        assert!(
            outline.symbols.len() <= whole.symbols.len() + 1,
            "a truncated file produced {} symbols against {} for the whole file",
            outline.symbols.len(),
            whole.symbols.len()
        );
    }
    Ok(())
}
