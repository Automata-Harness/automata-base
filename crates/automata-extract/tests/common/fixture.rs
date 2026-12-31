// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reading one extractor fixture file.

use crate::tests_dir::tests_dir;

/// Read one fixture by its path, for tests that only need a single file.
pub fn fixture(path: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(std::fs::read_to_string(tests_dir().join("..").join(path))?)
}
