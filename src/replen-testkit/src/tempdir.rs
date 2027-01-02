//! The scratch directory every fixture in this tree is built in.
//!
//! One implementation, because there were nineteen. Each crate had grown its
//! own `fn temp_dir(label: &str) -> PathBuf`, and every one of them defaulted
//! to the process temporary directory - `/tmp` here - which is a 16 GiB quota'd
//! tmpfs. It has filled once already: a hundred runs of a suite that made a
//! fixture per test and never removed it left four and a half thousand
//! directories and 27 MiB behind, and the session died with `EDQUOT` on an
//! unrelated write. Nothing reported it, because nothing was told.
//!
//! # Why `/tmp/opencode` and not `/tmp`
//!
//! `/tmp/opencode` is the directory the environment approves for external
//! access, and it is a subdirectory rather than the temporary directory itself
//! so a leaked fixture lands somewhere a person can find and reclaim it without
//! guessing which of the thousand entries in `/tmp` was a test's. `target/` is
//! worse than either: it is inside a git repository, so a test that asserts
//! "this is not a repository" - which several in this tree do - would find the
//! checkout's own `.git` by walking up and pass for the wrong reason.
//!
//! `REPLEN_TEST_TMPDIR` overrides the root, so a machine with a small `/tmp` can
//! move the whole suite somewhere else. The default is the host's temporary
//! directory joined with [`SCRATCH`], which is `/tmp/opencode` on this machine.
//! The single call to `temp_dir()` in this file is the only one allowed in the
//! tree: `scripts/gates/tmpdir.py` counts occurrences and fails on a second, so
//! a new fixture cannot quietly reintroduce the leak.
//!
//! # Why cleanup raises
//!
//! `let _ = std::fs::remove_dir_all(...)` is a cleanup that cannot fail, which
//! is the same as no cleanup: the directory stays, the test stays green, and
//! the leak is discovered by whoever finds the disk full. [`TempDir`] removes
//! its directory when the test ends and **panics if it cannot**, so a fixture
//! that leaks fails the test that leaked it.
//!
//! The one exception is a drop that runs while the thread is already panicking:
//! the test has failed and is unwinding, and a second panic there aborts the
//! whole process instead of reporting the first failure. In that case the path
//! goes to stderr, where it is visible, rather than being raised.
//!
//! # Why a failed removal is retried with the write bit restored
//!
//! A fixture can be made read-only on purpose: a reviewer checkout, a frozen
//! tree. Emptying a directory is a write on that directory, so a `0555` tree
//! cannot be removed as it stands, and a test that panicked between freezing and
//! discarding it would leak the whole fixture - the leak this module exists to
//! prevent. `remove` therefore restores owner write permission on every
//! directory of a failed removal and tries once more; the second failure is the
//! one raised, so a genuine error still reaches the test.
//!
//! # Why the leaf is created with `create_dir`
//!
//! `create_dir_all` on the leaf would silently reuse a directory that already
//! exists. The name is unique - label, process id, a counter and the clock - so
//! an existing directory means the uniqueness is broken, and the honest answer
//! is a hard error rather than a fixture shared with a stale run.

use std::error::Error;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The directory name fixtures live under, inside the host's temporary
/// directory.
pub const SCRATCH: &str = "opencode";

/// The variable that moves the whole suite somewhere else.
pub const OVERRIDE: &str = "REPLEN_TEST_TMPDIR";

/// The process-wide counter that keeps two fixtures in one process apart.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The base directory every fixture is created in, created when it is missing.
///
/// # Errors
///
/// Returns the operating system's reason when the base directory cannot be
/// created, which is a broken host rather than a broken test: a fixture that
/// silently fell back to the temporary directory would be the leak again.
pub fn root() -> std::io::Result<PathBuf> {
    let base = std::env::var_os(OVERRIDE).map_or_else(default_base, PathBuf::from);
    std::fs::create_dir_all(&base)?;
    Ok(base)
}

/// The default base: the host's temporary directory joined with [`SCRATCH`].
///
/// Kept apart from [`root`] so the default can be asserted without the
/// `REPLEN_TEST_TMPDIR` override. A test that returned early when the override
/// was set never exercised the default in a lane, where the override is always
/// set - the one place the default matters.
fn default_base() -> PathBuf {
    std::env::temp_dir().join(SCRATCH)
}

/// A directory under [`root`], removed when the test ends.
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Create a directory named after `label`.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the base directory cannot be
    /// created, when a directory of that name already exists, or when the leaf
    /// cannot be created.
    pub fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        let base = root()?;

        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = base.join(format!(
            "replen-{label}-{}-{sequence}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&path)?;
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

/// The guard reads as the path it guards, so a call site can pass `&root` where
/// a `&Path` is wanted and `root.join(..)` without unwrapping it first.
///
/// This is what `tempfile::TempDir` does, and it is the reason a test reads the
/// same whether the fixture is a bare `PathBuf` or a guard. The guard is still
/// the thing that deletes the directory, so it must be bound to a name that
/// outlives its uses: `fixture("x")?.0` drops at the end of the statement.
impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        remove(&self.path);
    }
}

/// Remove a fixture directory, raising unless the thread is already unwinding.
///
/// A tree that was frozen read-only cannot be emptied until its directories are
/// writable again, so a first failure restores the owner write bit and retries.
/// The retry's error is the one reported: a repair that did not help must not
/// turn a real failure into a silent leak.
///
/// The one implementation of the rule, because [`TempDir`] and
/// [`crate::replen_testkit::TempWorkspace`] both apply it and a second copy would be a second
/// chance to get the unwind case wrong.
pub(crate) fn remove(path: &Path) {
    if let Err(first) = std::fs::remove_dir_all(path) {
        if restore_write(path).is_err() {
            // The repair itself failed - an unreadable directory, a vanished
            // tree. Report the original removal error, which is the one that
            // names the fixture.
            report(path, &first);
            return;
        }
        if let Err(error) = std::fs::remove_dir_all(path) {
            report(path, &error);
        }
    }
}

/// Report a removal that could not be completed.
///
/// Panicking while unwinding would abort the process and hide the failure that
/// started the unwind, so in that case the path goes to stderr instead.
fn report(path: &Path, error: &std::io::Error) {
    if std::thread::panicking() {
        eprintln!(
            "replen-testkit: left the fixture at {} behind: {error}",
            path.display()
        );
    } else {
        panic!("cannot remove the fixture at {}: {error}", path.display());
    }
}

/// Restore owner read, write and execute permission on every directory of
/// `root`, so a frozen tree can be emptied.
///
/// Only directories are touched: removing a directory needs write permission on
/// it, and the unlink of a file is a write on its parent. A symlink is never
/// followed - it is neither descended into nor `chmod`ed through - so the repair
/// cannot reach outside the fixture.
fn restore_write(root: &Path) -> std::io::Result<()> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&directory)?;
        if !metadata.is_dir() {
            continue;
        }
        let mode = metadata.permissions().mode();
        if mode & 0o700 != 0o700 {
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode | 0o700))?;
        }
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{OVERRIDE, SCRATCH, TempDir, default_base, root};

    #[test]
    fn the_default_base_is_the_scratch_directory() {
        // `default_base` is the part of `root` that does not read the override,
        // so this assertion holds whether or not `REPLEN_TEST_TMPDIR` is set. The
        // old form returned early on the override and therefore passed
        // vacuously in every lane, which is the one place the default was never
        // exercised.
        let base = default_base();
        assert_eq!(
            base.file_name().and_then(|name| name.to_str()),
            Some(SCRATCH),
            "the base must be a named directory, not the temporary directory itself"
        );
        assert!(
            base.parent()
                .is_some_and(|parent| !parent.as_os_str().is_empty()),
            "the scratch directory must sit inside the temporary directory"
        );
    }

    #[test]
    fn the_override_names_the_base() {
        // The other half of `root`: when the harness declares a root, it is the
        // root. This runs in a lane, where the override is set; the default test
        // above runs in the gate and on the release host, where it is not.
        let Some(value) = std::env::var_os(OVERRIDE) else {
            return;
        };
        let base = match root() {
            Ok(base) => base,
            Err(error) => panic!("the fixture root must be creatable: {error}"),
        };
        assert_eq!(
            base,
            std::path::PathBuf::from(value),
            "REPLEN_TEST_TMPDIR must name the fixture root exactly"
        );
    }

    #[test]
    fn two_fixtures_do_not_share_a_directory() {
        let first = match TempDir::new("shared") {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture must be creatable: {error}"),
        };
        let second = match TempDir::new("shared") {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture must be creatable: {error}"),
        };
        assert_ne!(first.path(), second.path());
    }

    #[test]
    fn a_fixture_removes_itself() {
        let path = {
            let dir = match TempDir::new("cleanup") {
                Ok(dir) => dir,
                Err(error) => panic!("the fixture must be creatable: {error}"),
            };
            if let Err(error) = std::fs::write(dir.join("file"), "a fixture file") {
                panic!("the fixture must be writable: {error}");
            }
            assert!(dir.exists());
            dir.path().to_path_buf()
        };
        assert!(!path.exists(), "the fixture outlived its guard");
    }

    #[test]
    fn a_read_only_fixture_is_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt as _;

        // The shape A6.5's reviewer found: a fixture frozen `0555` between
        // `freeze()` and `discard()`. Emptying a directory is a write on it, so
        // a bare `remove_dir_all` fails and, while unwinding, only printed. The
        // guard must repair the permission and remove the tree, and the
        // assertion below is what reddens when it does not.
        let path = {
            let dir = match TempDir::new("read-only") {
                Ok(dir) => dir,
                Err(error) => panic!("the fixture must be creatable: {error}"),
            };
            let frozen = dir.join("frozen");
            if let Err(error) = std::fs::create_dir(&frozen) {
                panic!("the frozen directory must be creatable: {error}");
            }
            if let Err(error) = std::fs::write(frozen.join("file"), "a frozen file") {
                panic!("the frozen file must be writable: {error}");
            }
            if let Err(error) =
                std::fs::set_permissions(&frozen, std::fs::Permissions::from_mode(0o555))
            {
                panic!("the fixture must be freezable: {error}");
            }
            dir.path().to_path_buf()
        };
        assert!(
            !path.exists(),
            "a read-only fixture must be removed by its guard, not left behind"
        );
    }

    #[test]
    fn a_failed_removal_panics_naming_the_path() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        // A fixture inside a parent that cannot be written: the child can be
        // emptied, but unlinking it needs write permission on its parent, and
        // `restore_write` only repairs directories at or below the fixture.
        // Both the first removal and the retry fail, so the drop must raise
        // rather than leak. Without this test, rewriting `remove` to
        // `let _ = fs::remove_dir_all(path)` left the whole crate green.
        let holder = match TempDir::new("panic") {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture must be creatable: {error}"),
        };
        let child = holder.join("fixture");
        if let Err(error) = std::fs::create_dir(&child) {
            panic!("the fixture must be creatable: {error}");
        }
        if let Err(error) =
            std::fs::set_permissions(holder.path(), std::fs::Permissions::from_mode(0o555))
        {
            panic!("the holder must be freezable: {error}");
        }

        let guard = TempDir {
            path: child.clone(),
        };
        let caught = catch_unwind(AssertUnwindSafe(|| drop(guard)));

        // Thaw the holder whatever happened, so its own drop can clean up and
        // the next test is not left with a read-only directory.
        if let Err(error) =
            std::fs::set_permissions(holder.path(), std::fs::Permissions::from_mode(0o755))
        {
            panic!("the holder must be thawed for cleanup: {error}");
        }

        let payload = match caught {
            Ok(()) => panic!(
                "dropping a fixture that cannot be removed must panic, not leak \
                 silently at {}",
                child.display()
            ),
            Err(payload) => payload,
        };
        let message = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                payload
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_owned())
            })
            .unwrap_or_default();
        assert!(
            message.contains(&child.display().to_string()),
            "the panic must name the fixture at {}: {message}",
            child.display()
        );
    }
}
