// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `kernel_process` tests.

use replen_base::replen_testkit::TempDir;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The longest a test waits for the peer or the kernel to reach a condition.
///
/// A test that would otherwise hang fails instead. It is not a synchronisation
/// primitive: every wait is on a channel, and this only bounds it.
pub const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A directory under the testkit root, removed when the fixture closes.
#[derive(Debug)]
pub struct Fixture {
    directory: TempDir,
}

impl Fixture {
    /// Create a fresh, uniquely named directory under the testkit root.
    ///
    /// The root is [`replen_base::replen_testkit::tempdir::root`]: `REPLEN_TEST_TMPDIR` when it is
    /// set, otherwise the host's temporary directory joined with `opencode`.
    /// Every test in this crate therefore moves with the override instead of
    /// landing at the hardcoded `/tmp/opencode` the fixture used to name.
    /// [`TempDir`] removes the directory when it drops and raises when it
    /// cannot, so a fixture cannot leak quietly.
    pub fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            directory: TempDir::new(label)?,
        })
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    /// A path inside the fixture.
    #[must_use]
    pub fn join(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    /// Remove the directory now.
    ///
    /// [`TempDir`]'s drop is what removes it and what raises when the removal
    /// fails, so this always answers `Ok`; the `Result` is kept for the call
    /// sites that already ask it.
    pub fn close(self) -> io::Result<()> {
        drop(self);
        Ok(())
    }
}

/// Create a fifo, which `mkfifo` is coreutils for.
pub fn mkfifo(path: &Path) -> std::io::Result<()> {
    let status = std::process::Command::new("mkfifo").arg(path).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "mkfifo {} exited with {status}",
            path.display()
        )))
    }
}
