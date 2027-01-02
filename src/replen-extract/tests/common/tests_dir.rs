// SPDX-License-Identifier: MIT OR Apache-2.0
//! Path helpers for the extractor test fixtures.

use std::path::{Path, PathBuf};

/// The crate's `tests` directory.
#[must_use]
pub fn tests_dir() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-extract")).join("tests")
}
