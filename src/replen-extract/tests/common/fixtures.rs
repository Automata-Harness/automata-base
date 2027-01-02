// SPDX-License-Identifier: MIT OR Apache-2.0
//! Enumerating the extractor fixture files.

use std::path::PathBuf;

use replen_base::replen_extract::Language;

use crate::tests_dir::tests_dir;

/// One fixture file and its language.
pub struct Fixture {
    /// The language the directory names.
    pub language: Language,
    /// The path the file is extracted as, project-relative and slash-separated.
    pub path: String,
    /// The file's text.
    pub source: String,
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
            found.push(Fixture {
                language: *language,
                path: format!("tests/fixtures/{}/{}", language.name(), name),
                source: std::fs::read_to_string(&file)?,
            });
        }
    }
    Ok(found)
}
