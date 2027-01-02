// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared fixtures for this crate's integration tests.
//!
//! [`Fixture`] is a directory under the testkit root, never inside the checkout:
//! a fixture under `target/` is still inside a git repository, and a test that
//! asserts what happens with no repository would find the parent's `.git`.
//! Cleanup raises rather than being swallowed - a silent `ignore_errors` cleanup
//! left thousands of directories behind in a sibling project, and nobody heard
//! about it because nothing was told.
//!
//! [`kernel`] is a real interpreter behind the real supervisor. Every property
//! this crate claims is a property of the whole route, so the tests drive the
//! whole route: `python3 -m replen_runtime`, a cell, a `call` frame, the bridge.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use replen_base::replen_kernel::artifact::ArtifactStore;
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::{Kernel, SpawnSpec};

/// The longest a test waits for the kernel or a cell.
///
/// A test that would otherwise hang fails instead. It is not a synchronisation
/// primitive: every wait in these tests is on a frame or a channel, and this only
/// bounds it.
pub const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A directory under the testkit root, removed when the fixture closes.
///
/// The root is [`replen_base::replen_testkit::tempdir::root`]: `REPLEN_TEST_TMPDIR` when the
/// harness sets it, the host's temporary directory joined with `opencode`
/// otherwise. The local `/tmp/opencode` this used to hardcode ignored the
/// override, so every copy of this suite landed in `/tmp` whatever the host
/// declared. The removal raises when it fails, which the `let _ =` in the
/// old `Drop` did not.
#[derive(Debug)]
pub struct Fixture {
    directory: replen_base::replen_testkit::TempDir,
}

impl Fixture {
    /// Create a fresh, uniquely named directory.
    ///
    /// # Errors
    ///
    /// Returns the operating system error when the directory cannot be made.
    pub fn new(label: &str) -> io::Result<Self> {
        replen_base::replen_testkit::TempDir::new(label)
            .map(|directory| Self { directory })
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    /// A path inside the fixture.
    #[must_use]
    pub fn join(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    /// Remove the directory now.
    ///
    /// [`replen_base::replen_testkit::TempDir`]'s drop is what removes it and what raises when
    /// the removal fails, so this always answers `Ok`; the `Result` is kept
    /// for the call sites that already ask it.
    ///
    /// # Errors
    ///
    /// This implementation never returns an error.
    pub fn close(self) -> io::Result<()> {
        drop(self);
        Ok(())
    }
}

/// The checkout's `python/` directory, where the runtime package lives.
#[must_use]
pub fn python_directory() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-bridge"))
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| PathBuf::from("python"), |root| root.join("python"))
}

/// A kernel started from `python3 -m replen_runtime`, writing into `out`.
///
/// # Errors
///
/// Returns the kernel or artifact refusal when the runtime cannot start.
pub fn kernel(fixture: &Fixture, out: &str) -> Result<Kernel, Box<dyn std::error::Error>> {
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-m".into(), "replen_runtime".into()];
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.env_set
        .push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    // These integration tests exercise the bridge, not the print policy; the
    // Python suite disables guardrails for the same reason.
    spec.env_set
        .push(("REPLEN_GUARDRAILS".into(), "off".into()));
    spec.stderr_log = fixture.join(&format!("{out}.kernel.stderr.log"));
    let store = ArtifactStore::open_in(fixture.path(), out)?;
    Ok(Kernel::spawn(
        &spec,
        store,
        None,
        Deadline::after(TEST_TIMEOUT),
    )?)
}

/// The bytes the cell wrote to stdout.
///
/// # Errors
///
/// Returns the operating system error when stdout cannot be read.
pub fn stdout_of(
    outcome: &replen_base::replen_kernel::CellOutcome,
) -> Result<String, Box<dyn std::error::Error>> {
    Ok(std::fs::read_to_string(&outcome.stdout.path)?)
}
