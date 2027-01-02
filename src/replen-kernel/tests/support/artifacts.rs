// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `artifacts` tests.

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

/// The process group id of a live process, from field 5 of `/proc/<pid>/stat`.
///
/// `/proc` is the source the journal uses for an identity, so a test that asks
/// "is this process in that group" asks the same question the teardown answers.
#[must_use]
pub fn process_group_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is parenthesised and may contain spaces, so the fields
    // after it are counted from the last `)`.
    let close = stat.rfind(')')?;
    stat.get(close + 1..)?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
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

/// Open a fifo for writing, returning when the other side has opened its end.
///
/// The `open` is what waits, so there is no poll: it returns the moment a reader
/// is there. The thread and the channel are only a bound, so a reader that never
/// arrives fails the test instead of hanging it.
pub fn open_fifo_for_write(path: &Path) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let path = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let opened = std::fs::OpenOptions::new().write(true).open(&path);
        let _ = done.send(opened);
    });
    let opened = waited
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "the other side never opened its end of the fifo")?;
    Ok(opened?)
}

/// Open a fifo for reading, returning when a writer has opened its end.
///
/// The same shape as [`open_fifo_for_write`] and for the same reason: the open
/// is the condition, and the thread is only the bound on it.
pub fn open_fifo_for_read(path: &Path) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let path = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let opened = std::fs::File::open(&path);
        let _ = done.send(opened);
    });
    let opened = waited
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "no writer ever opened the fifo")?;
    Ok(opened?)
}
