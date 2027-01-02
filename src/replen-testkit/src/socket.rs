//! A Unix socket path short enough for the kernel, whatever the environment
//! says.
//!
//! `bind` refuses a path that does not fit in `sockaddr_un.sun_path`, with
//! `path must be shorter than SUN_LEN`. On Linux that field is 108 bytes
//! **including** the terminating NUL, so the budget for a socket path is 107
//! bytes. The client's lifecycle suite used to build its socket under
//! [`crate::replen_testkit::tempdir`], which follows the environment's temporary directory: a
//! lane whose scratch root was 120 bytes long reddened 13 of its 14 tests with
//! that message, and the code under test was never involved.
//!
//! # Why the base is a literal
//!
//! The length of the path must not depend on a variable the caller sets. A
//! helper that bounded a *label* under the caller's temporary directory would
//! still be one directory deeper every time the caller moved its scratch root,
//! and the sum would be a property of the shell rather than of the test.
//! [`BASE`] is fixed, so the arithmetic below holds for every caller.
//!
//! It is `/tmp/opencode` rather than `/tmp` because that is the directory the
//! environment approves for external access and the one a leaked fixture can be
//! found in; it is not [`crate::replen_testkit::tempdir`]'s root because that root moves with
//! the environment. A socket fixture is one directory holding one socket file,
//! so the fixed location costs no meaningful space even on a small `/tmp`.
//!
//! # The arithmetic, at its worst
//!
//! Every part of the name is bounded, so the worst case is a sum rather than a
//! hope. The limit is [`PATH_LIMIT`]; the parts are:
//!
//! ```text
//!   /tmp/opencode                                              13
//!   /                                                          +1 = 14
//!   replen-                                                       +4 = 18
//!   label (at most LABEL_MAX)                                 +16 = 34
//!   - and a pid in hex (pid_max 4194304 is six hex digits)      +7 = 41
//!   - and the counter in hex (a u64)                           +17 = 58
//!   - and the clock in hex (a u64)                             +17 = 75
//!   /replen.sock                                                   +9 = 84
//! ```
//!
//! 84 bytes, 23 short of 107. A real path is shorter still: today's pid is a
//! six-digit decimal, the counter is in its first few numbers and the clock is
//! 16 hex digits, which puts a client fixture near 60 bytes.
//!
//! [`SocketDir::new`] checks the sum it is about to create and refuses a path
//! over the limit, so a later change to the naming scheme fails where it is
//! made instead of in a lane's `bind`.
//!
//! # What it keeps from [`crate::replen_testkit::tempdir::TempDir`]
//!
//! The two properties the existing tests rely on: a unique directory per test
//! (pid, process counter and clock in the name, and `create_dir` rather than
//! `create_dir_all` so a collision is an error) and cleanup that fails loudly
//! (`crate::replen_testkit::tempdir::remove`, which raises unless the thread is already
//! unwinding).
//!
//! # Why there is no `TMPDIR` test in this module that sets the variable
//!
//! Edition 2024 marks `set_var` as requiring a block this workspace forbids
//! outside `replen-sandbox-exec`, so the test below spawns this test binary with
//! `TMPDIR` and `REPLEN_TEST_TMPDIR` set to a path longer than the limit instead:
//! the child process is a test process whose environment is deliberately long,
//! which is the property that matters, without a write to the parent's
//! environment.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The fixed base every socket fixture is created in.
pub const BASE: &str = "/tmp/opencode";

/// The process-wide counter that keeps two fixtures in one process apart.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The longest socket path Linux accepts: `sun_path` is 108 bytes including
/// the terminating NUL.
///
/// Re-exported from [`crate::replen_core::SOCKET_PATH_LIMIT`], the one definition:
/// the daemon's check, the client's start and this fixture must not answer a
/// kernel fact three different ways.
pub use crate::replen_core::SOCKET_PATH_LIMIT as PATH_LIMIT;

/// The most bytes a socket fixture's label may occupy.
///
/// The label is the one caller-supplied part of the path, so it is the one part
/// that needs a bound. Sixteen bytes is four times the longest label the client
/// suite uses and leaves 23 bytes of the budget unused even at the worst case.
pub const LABEL_MAX: usize = 16;

/// The file name of the socket inside its directory.
pub const NAME: &str = "replen.sock";

/// A directory under [`BASE`] whose socket path fits [`PATH_LIMIT`], removed
/// when the test ends.
#[derive(Debug)]
pub struct SocketDir {
    path: PathBuf,
}

/// The clock component of a fixture name, capped at `u64::MAX`.
///
/// The path budget spends hex digits, not nanoseconds: the pid and the process
/// counter carry uniqueness, so the clock only has to move between two fixtures
/// in one process. A clock past `u64::MAX` is capped rather than truncated to
/// its low 64 bits, because a truncated clock could repeat a value another
/// fixture already used.
fn clock_component(nanos: u128) -> u64 {
    u64::try_from(nanos).unwrap_or(u64::MAX)
}

impl SocketDir {
    /// Create a socket fixture directory named after `label`.
    ///
    /// # Errors
    ///
    /// Returns an error when the label is longer than [`LABEL_MAX`], when it
    /// contains anything but ASCII letters, digits and `-`, when the resulting
    /// socket path would exceed [`PATH_LIMIT`], or when the operating system
    /// cannot create the base or the leaf. A collision with an existing
    /// directory is an error too: the name is unique, so an existing one means
    /// uniqueness is broken.
    pub fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        if label.len() > LABEL_MAX {
            return Err(format!(
                "socket fixture label {label:?} is {} bytes, over the {LABEL_MAX}-byte bound \
                 the socket path budget leaves",
                label.len()
            )
            .into());
        }
        if !label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(format!(
                "socket fixture label {label:?} must be ASCII letters, digits or '-'"
            )
            .into());
        }

        std::fs::create_dir_all(BASE)?;

        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        // The clock component is capped at u64::MAX, never truncated: a
        // truncated high clock could repeat a low value (including zero) and
        // collide with another fixture. See `clock_component`.
        let clock = clock_component(nanos);
        let path = Path::new(BASE).join(format!(
            "replen-{label}-{:x}-{sequence:x}-{clock:x}",
            std::process::id()
        ));

        let socket = path.join(NAME);
        let bytes = socket.as_os_str().len();
        if bytes > PATH_LIMIT {
            return Err(format!(
                "the socket path {} is {bytes} bytes, over the kernel's {PATH_LIMIT}: \
                 the label or the naming scheme grew",
                socket.display()
            )
            .into());
        }

        std::fs::create_dir(&path)?;
        Ok(Self { path })
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The socket path inside the directory.
    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.path.join(NAME)
    }

    /// A path inside the directory, for the log, the probe records and the
    /// executables a fixture installs.
    #[must_use]
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        crate::replen_testkit::tempdir::remove(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::{BASE, LABEL_MAX, PATH_LIMIT, SocketDir, clock_component};
    use std::error::Error;

    /// A prefix longer than the whole socket budget, so a fixture that still
    /// followed the environment could not fit under it by luck.
    const LONG: &str = "/tmp/opencode/a-temporary-directory-that-is-deliberately-longer-than-\
                        the-one-hundred-and-seven-byte-socket-path-limit-linux-imposes";

    #[test]
    fn a_socket_fixture_fits_the_kernel_limit() -> Result<(), Box<dyn Error>> {
        let directory = SocketDir::new("fits")?;
        let socket = directory.socket();
        let bytes = socket.as_os_str().len();
        eprintln!(
            "replen-socket-len: path={} bytes={bytes} limit={PATH_LIMIT}",
            socket.display()
        );
        assert!(
            bytes <= PATH_LIMIT,
            "the socket path is {bytes} bytes, over the {PATH_LIMIT}-byte kernel limit: {}",
            socket.display()
        );
        assert!(
            socket.starts_with(BASE),
            "the socket path left the fixed base: {}",
            socket.display()
        );
        Ok(())
    }

    #[test]
    fn a_clock_past_u64_is_capped_not_truncated() {
        assert_eq!(clock_component(u128::from(u64::MAX)), u64::MAX);
        assert_eq!(
            clock_component(u128::from(u64::MAX) + 1),
            u64::MAX,
            "a clock past u64::MAX is capped; the old truncation answered 0"
        );
    }

    #[test]
    fn a_label_over_the_bound_is_refused() {
        let label = "x".repeat(LABEL_MAX + 1);
        assert!(
            SocketDir::new(&label).is_err(),
            "a label the budget cannot hold must be refused, not truncated"
        );
    }

    #[test]
    fn two_socket_fixtures_do_not_share_a_directory() -> Result<(), Box<dyn Error>> {
        let first = SocketDir::new("shared")?;
        let second = SocketDir::new("shared")?;
        assert_ne!(first.path(), second.path());
        assert_ne!(first.socket(), second.socket());
        Ok(())
    }

    #[test]
    fn a_socket_fixture_removes_itself() -> Result<(), Box<dyn Error>> {
        let path = {
            let directory = SocketDir::new("cleanup")?;
            std::fs::write(directory.join("file"), "a fixture file")?;
            assert!(directory.path().exists());
            directory.path().to_path_buf()
        };
        assert!(!path.exists(), "the fixture outlived its guard");
        Ok(())
    }

    /// The child of [`a_long_temporary_directory_cannot_move_the_socket`]: a
    /// test process whose environment names a temporary directory longer than
    /// the limit, asserting the fixture ignored it.
    #[test]
    #[ignore = "spawned by a_long_temporary_directory_cannot_move_the_socket"]
    fn socket_path_under_a_long_environment() -> Result<(), Box<dyn Error>> {
        let long = std::env::var_os("TMPDIR").ok_or("the child needs TMPDIR set to a long path")?;
        let directory = SocketDir::new("long-env")?;
        let socket = directory.socket();
        let bytes = socket.as_os_str().len();
        eprintln!(
            "replen-socket-len: TMPDIR={} long_root_bytes={} path={} bytes={bytes} limit={PATH_LIMIT}",
            long.to_string_lossy(),
            long.to_string_lossy().len(),
            socket.display()
        );
        assert!(
            bytes <= PATH_LIMIT,
            "the socket path followed TMPDIR and is {bytes} bytes, over the \
             {PATH_LIMIT}-byte kernel limit: {}",
            socket.display()
        );
        assert!(
            socket.starts_with(BASE),
            "the socket path followed TMPDIR out of the fixed base: {}",
            socket.display()
        );
        Ok(())
    }

    #[test]
    fn a_long_temporary_directory_cannot_move_the_socket() -> Result<(), Box<dyn Error>> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "replen_testkit::socket::tests::socket_path_under_a_long_environment",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            // Both variables a fixture could have followed, set to a prefix
            // longer than the limit itself.
            .env("TMPDIR", LONG)
            .env("REPLEN_TEST_TMPDIR", LONG)
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        // The marker is on stderr (the child eprintln!s it), and libtest writes
        // its own summary on stdout. A run that matched no test exits 0 with no
        // marker, which is why the marker is asserted before the status.
        let reported = format!("{stdout}{stderr}");
        assert!(
            reported.contains("replen-socket-len:"),
            "the child never reported the path, so the test name or the filter is wrong\n\
             stdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            output.status.success(),
            "a long TMPDIR moved the socket path\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        eprintln!("{stderr}");
        Ok(())
    }
}
