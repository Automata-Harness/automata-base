// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `roundtrip` tests.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The counter that keeps two fixtures made in the same nanosecond apart.
static COUNTER: AtomicU64 = AtomicU64::new(0);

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

/// A directory under `/tmp/opencode`, removed when the test ends.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Create a directory named after `label`.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the base directory or the
    /// fixture directory cannot be created.
    pub fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        let base = std::env::var_os("REPLEN_TEST_TMPDIR")
            .map_or_else(|| PathBuf::from("/tmp/opencode"), PathBuf::from);
        std::fs::create_dir_all(&base)?;

        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = base.join(format!(
            "replen-vault-{label}-{}-{unique}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A path inside the directory.
    #[must_use]
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            if std::thread::panicking() {
                // Raising here would abort the process instead of reporting the
                // test's own failure, which is worse than a leaked directory.
                eprintln!(
                    "replen-vault: left the fixture at {} behind: {error}",
                    self.path.display()
                );
            } else {
                panic!(
                    "cannot remove the fixture at {}: {error}",
                    self.path.display()
                );
            }
        }
    }
}

/// A workspace with a vault holding `notes`.
///
/// `notes` are vault-relative: `("public/a.md", "text")` writes
/// `<dir>/.replen/vault/public/a.md`.
///
/// # Errors
///
/// Returns the operating system's reason when the fixture cannot be created.
pub fn workspace(label: &str, notes: &[(&str, &str)]) -> Result<TempDir, Box<dyn Error>> {
    let dir = TempDir::new(label)?;
    let vault = dir.join(WORKSPACE_MARKER).join("vault");
    for folder in ["public", "internal", "_meta"] {
        std::fs::create_dir_all(vault.join(folder))?;
    }
    for (path, text) in notes {
        let target = vault.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, text)?;
    }
    Ok(dir)
}
