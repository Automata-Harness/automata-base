//! The grammar versions: recorded in code, pinned in `Cargo.lock`, and checked
//! against what the binary actually compiled.
//!
//! # Three places, one version
//!
//! A grammar version lives in `Cargo.toml` (what is fetched), in
//! [`replen_base::replen_extract::Language::grammar`] (what a reader finds), and in the compiled
//! artefact (what runs). A bump that updates one and not the others is the
//! failure this file exists to catch, because the failure is silent: the
//! extractor keeps working and produces a different outline.
//!
//! `Cargo.lock` is the link between the manifest and the build. It is a
//! repository file, not host state, so reading it here is deterministic.

use std::path::Path;

use replen_base::replen_extract::{Language, TREE_SITTER_ABI, TREE_SITTER_VERSION};

/// The version `Cargo.lock` pins for a package.
fn locked_version(lock: &str, package: &str) -> Option<String> {
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() != format!("name = \"{package}\"") {
            continue;
        }
        let next = lines.next()?;
        let version = next.trim().strip_prefix("version = \"")?;
        return Some(version.trim_end_matches('"').to_owned());
    }
    None
}

fn lock_file() -> Result<String, Box<dyn std::error::Error>> {
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-extract"))
        .join("../../Cargo.lock");
    Ok(std::fs::read_to_string(&path)?)
}

#[test]
fn the_recorded_grammar_version_is_the_locked_one() -> Result<(), Box<dyn std::error::Error>> {
    let lock = lock_file()?;
    for language in Language::ALL {
        let grammar = language.grammar();
        let locked = locked_version(&lock, grammar.crate_name)
            .ok_or_else(|| format!("{} is not in Cargo.lock", grammar.crate_name))?;
        assert_eq!(
            locked, grammar.crate_version,
            "{} is locked at {locked} and recorded at {}",
            grammar.crate_name, grammar.crate_version
        );
    }
    Ok(())
}

#[test]
fn the_tree_sitter_version_is_recorded_and_locked() -> Result<(), Box<dyn std::error::Error>> {
    let lock = lock_file()?;
    let locked = locked_version(&lock, "tree-sitter")
        .ok_or_else(|| "tree-sitter is not in Cargo.lock".to_owned())?;
    assert_eq!(locked, TREE_SITTER_VERSION);
    Ok(())
}

#[test]
fn every_compiled_grammar_is_the_recorded_one() {
    for language in Language::ALL {
        let grammar = language.grammar();
        let compiled = language.tree_sitter();
        assert_eq!(
            compiled.abi_version(),
            grammar.abi,
            "{} compiles at ABI {} and is recorded at {}",
            grammar.crate_name,
            compiled.abi_version(),
            grammar.abi
        );
        assert!(
            grammar.abi >= TREE_SITTER_ABI.0 && grammar.abi <= TREE_SITTER_ABI.1,
            "{} is ABI {}, outside the {}..={} this tree-sitter accepts",
            grammar.crate_name,
            grammar.abi,
            TREE_SITTER_ABI.0,
            TREE_SITTER_ABI.1
        );
    }
}

#[test]
fn every_query_names_the_grammar_it_was_written_against() -> Result<(), Box<dyn std::error::Error>>
{
    // A query file is data compiled against a grammar, so its first line names
    // the grammar version it was written for. The header is what makes a query
    // bump reviewable; the assertion is what makes it true.
    for language in Language::ALL {
        let grammar = language.grammar();
        let header = language
            .query_source()
            .lines()
            .find(|line| line.starts_with("; grammar: "))
            .ok_or_else(|| format!("{} has no grammar header", language.name()))?;
        let expected = format!(
            "; grammar: {} {} abi={}",
            grammar.crate_name, grammar.crate_version, grammar.abi
        );
        assert_eq!(header.trim(), expected, "{}", language.name());
    }
    Ok(())
}

#[test]
fn a_grammar_that_cannot_be_locked_is_reported_not_ignored()
-> Result<(), Box<dyn std::error::Error>> {
    let lock = lock_file()?;
    assert!(locked_version(&lock, "tree-sitter-not-a-crate").is_none());
    // And the parser finds a package whose name is a prefix of another's.
    assert!(locked_version(&lock, "tree-sitter").is_some());
    assert!(locked_version(&lock, "tree-sitter-rust").is_some());
    Ok(())
}
