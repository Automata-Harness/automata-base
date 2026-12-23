//! A scratch directory for the tests that need a log on disk.
//!
//! Most of this crate's tests fold an in-memory log and never touch a
//! filesystem. Three properties cannot be shown that way, because they are
//! about a process that went away: a log that survives a restart, a log that
//! was truncated, and a log whose bytes are not a database at all. Each of them
//! needs a file, and a file needs a place to live.
//!
//! # Why `/tmp/opencode` and not the process temporary directory
//!
//! `/tmp` here is a 16 GiB quota'd tmpfs and it has filled once already, from a
//! fixture per test that nobody removed. `/tmp/opencode` is the directory the
//! environment approves for external access and the one every other crate in
//! this tree uses. A fixture inside `target/` would be worse rather than
//! better: it is inside a git repository.
//!
//! # Why this is not `automata_testkit::TempDir`
//!
//! It should be. `automata-session` declares no test-only dependency, the census in
//! `scripts/scaffold.py` owns the manifest, and adding one is a change no item
//! in this wave may make. So the guard is repeated here, deliberately, and the
//! item's report names the manifest row that would delete it.
//!
//! # Why cleanup raises
//!
//! A cleanup that cannot fail is the same as no cleanup: the directory stays,
//! the test stays green, and the leak is found by whoever meets the full disk.
//! The guard removes its directory when the test ends and panics if it cannot,
//! so a fixture that leaks fails the test that leaked it. The one exception is
//! a drop while the thread is already panicking, where a second panic would
//! abort the process and hide the first failure.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A counter, so two tests with the same name in one process cannot collide.
static SERIAL: AtomicU32 = AtomicU32::new(0);

/// A directory that removes itself.
pub struct Fixture {
    path: PathBuf,
}

impl Fixture {
    /// Create an empty directory for one test.
    pub(crate) fn new(name: &str) -> std::io::Result<Self> {
        let root = std::env::var_os("AUTOMATA_TEST_TMPDIR")
            .map_or_else(|| PathBuf::from("/tmp/opencode"), PathBuf::from);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            "automata-session-{name}-{}-{serial}",
            std::process::id()
        ));
        // A previous run of this test that was killed leaves its directory
        // behind. Removing it first means a fixture is empty when it is handed
        // over, rather than whatever the last run left in it.
        if path.exists() {
            std::fs::remove_dir_all(&path)?;
        }
        std::fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    /// The directory.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            if std::thread::panicking() {
                return;
            }
            panic!("the fixture {} leaked: {error}", self.path.display());
        }
    }
}
