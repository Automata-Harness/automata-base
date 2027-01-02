// SPDX-License-Identifier: MIT OR Apache-2.0
//! Minimal fixture and timeout for the stub drift tests.

use std::io;
use std::time::Duration;

/// The longest a test waits for the kernel or a cell.
pub const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A directory under the testkit root, removed when the fixture closes.
#[derive(Debug)]
pub struct Fixture {
    directory: replen_base::replen_testkit::TempDir,
}

impl Fixture {
    /// Create a fresh, uniquely named directory.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the temporary directory cannot be created.
    pub fn new(label: &str) -> io::Result<Self> {
        replen_base::replen_testkit::TempDir::new(label)
            .map(|directory| Self { directory })
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// Remove the directory now.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when removal fails.
    pub fn close(self) -> io::Result<()> {
        drop(self.directory);
        Ok(())
    }
}
