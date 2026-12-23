//! Shared fixture plumbing for the extractor's integration tests.
//!
//! A fixture is a file under `tests/fixtures/<language>/`; its golden is the
//! same stem under `tests/golden/<language>/` with an `.outline` extension. The
//! two are committed together, so a change in what the extractor sees is a diff
//! in the commit rather than a silently different answer.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use automata_extract::Language;

/// One fixture file and the golden it is compared against.
pub struct Fixture {
    /// The language the directory names.
    pub language: Language,
    /// The path the file is extracted as, project-relative and slash-separated.
    pub path: String,
    /// The file's text.
    pub source: String,
    /// The committed golden.
    pub golden: PathBuf,
}

/// The crate's `tests` directory.
#[must_use]
pub fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// Every fixture, ordered by language then by file name.
///
/// A missing fixture directory is an error rather than an empty list: an
/// extractor with no fixture for a language it claims is a hole, and a test that
/// silently iterates nothing would not notice.
pub fn fixtures() -> Result<Vec<Fixture>, Box<dyn std::error::Error>> {
    let mut found: Vec<Fixture> = Vec::new();
    for language in Language::ALL {
        let directory = tests_dir().join("fixtures").join(language.name());
        let entries = std::fs::read_dir(&directory)
            .map_err(|error| format!("no fixtures for {}: {error}", language.name()))?;
        let mut names: Vec<PathBuf> = entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?;
        names.sort();
        for file in names {
            let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(stem) = name.split('.').next() else {
                continue;
            };
            found.push(Fixture {
                language: *language,
                path: format!("tests/fixtures/{}/{}", language.name(), name),
                source: std::fs::read_to_string(&file)?,
                golden: tests_dir()
                    .join("golden")
                    .join(language.name())
                    .join(format!("{stem}.outline")),
            });
        }
    }
    Ok(found)
}

/// Read one fixture by its path, for tests that only need a single file.
pub fn fixture(path: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(std::fs::read_to_string(tests_dir().join("..").join(path))?)
}
