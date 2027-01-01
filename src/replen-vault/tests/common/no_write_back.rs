// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `no_write_back` tests.

use std::path::{Path, PathBuf};

/// The ten committed fixture notes, vault-relative.
///
/// Named rather than discovered, so that adding a file to `fixtures/vault`
/// cannot quietly change what the round-trip test proves.
pub const NOTES: [&str; 10] = [
    "_meta/index.md",
    "internal/notes/block-ids.md",
    "internal/notes/frontmatter-order.md",
    "internal/notes/inline-syntax.md",
    "internal/notes/no-final-newline.md",
    "internal/notes/trailing-space.md",
    "public/guide/callouts.md",
    "public/guide/fences.md",
    "public/guide/wikilinks.md",
    "public/welcome.md",
];

/// The committed fixture vault.
#[must_use]
pub fn fixture_vault() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-vault")).join("../../fixtures/vault")
}

/// The crate's own source directory, for the tests that read it.
#[must_use]
pub fn crate_source() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-vault")).join("src")
}
