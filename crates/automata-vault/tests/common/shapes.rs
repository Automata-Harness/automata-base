// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `shapes` tests.

use std::path::{Path, PathBuf};

/// The committed fixture vault.
#[must_use]
pub fn fixture_vault() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/vault")
}
