//! The kernel namespace a resumed session found, or why it is gone.
//!
//! `SPEC.md` section 3 gives `automata-kernel` a lifetime of one agent run: a
//! namespace belongs to the run that made it, and a session is not a process.
//! So resuming does not start an interpreter. That is deliberate and it is the
//! same rule as "a resume calls no model": a resume that started a kernel would
//! be re-running the work, and the point of the log is that it does not have
//! to.
//!
//! What is left for this module is the report. The bytes of a snapshot are
//! written and read by the kernel - `Kernel::snapshot` and `Kernel::restore` in
//! `crates/automata-kernel/src/supervisor.rs` - and this crate does not parse them:
//! a second reader of the runtime's format is a second answer to what a
//! snapshot is, and the two would disagree the first time the format moved.
//! What this crate owes a resumed session is whether a snapshot the next run
//! can be started from is on disk, where it is, and what was lost when it is
//! not.

use std::path::{Path, PathBuf};

/// The file a kernel namespace is written to, beside the session's log.
///
/// `SPEC.md` section 3 puts "event logs and artifacts" in
/// `<workspace>/<marker>/sessions/<id>/`, and a snapshot is an artifact of the run
/// that wrote it. It sits beside `events.sqlite` so that a session is one
/// directory and resuming is one read of it.
pub const SNAPSHOT_FILE: &str = "namespace.snapshot";

/// What became of the namespace when the session was resumed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Namespace {
    /// A snapshot the next run can be started from.
    Snapshot {
        /// The file.
        path: PathBuf,
        /// How large it is, so a reader can tell a real snapshot from a stub.
        bytes: u64,
    },
    /// Nothing survived.
    ///
    /// This is a value and not an error: a session whose namespace is gone is
    /// still resumable, and the transcript, the plan and the budget are still
    /// exact. What must not happen is the fresh namespace going unmentioned.
    Lost {
        /// Why it is gone.
        why: Lost,
    },
}

impl Namespace {
    /// Read the namespace a session directory holds.
    ///
    /// A file that is there but empty is a loss with a different reason from a
    /// file that is not there at all, and the two are kept apart: an empty
    /// snapshot is a writer that died or a serializer that produced nothing,
    /// and a missing one is a run that never asked for a snapshot.
    #[must_use]
    pub fn read(directory: &Path) -> Self {
        let path = directory.join(SNAPSHOT_FILE);
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.len() > 0 => Namespace::Snapshot {
                path,
                bytes: metadata.len(),
            },
            Ok(_) => Namespace::Lost {
                why: Lost::Empty { path },
            },
            Err(_) => Namespace::Lost {
                why: Lost::Missing { path },
            },
        }
    }

    /// Whether a snapshot is there to be restored from.
    #[must_use]
    pub fn is_snapshot(&self) -> bool {
        matches!(self, Namespace::Snapshot { .. })
    }

    /// The file that was looked for, whether or not it is there.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Namespace::Snapshot { path, .. } => path,
            Namespace::Lost { why } => why.path(),
        }
    }
}

/// Why a namespace is not there.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Lost {
    /// The session directory holds no snapshot.
    Missing {
        /// The path that was looked for.
        path: PathBuf,
    },
    /// A snapshot file exists and holds nothing.
    Empty {
        /// The file.
        path: PathBuf,
    },
}

impl Lost {
    /// The file that was looked for.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Lost::Missing { path } | Lost::Empty { path } => path,
        }
    }
}

impl core::fmt::Display for Lost {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Lost::Missing { path } => {
                write!(f, "there is no snapshot at {}", path.display())
            }
            Lost::Empty { path } => {
                write!(f, "the snapshot at {} is empty", path.display())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Fixture;

    #[test]
    fn a_directory_with_no_snapshot_is_a_named_loss() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Fixture::new("namespace-missing")?;
        let namespace = Namespace::read(fixture.path());
        assert!(!namespace.is_snapshot());
        assert_eq!(
            namespace.path(),
            fixture.path().join(SNAPSHOT_FILE),
            "the report names the file that was looked for"
        );
        let Namespace::Lost { why } = &namespace else {
            return Err("a directory with no snapshot cannot report one".into());
        };
        assert!(matches!(why, Lost::Missing { .. }), "unexpected: {why:?}");
        assert!(why.to_string().contains("no snapshot"), "{why}");
        Ok(())
    }

    #[test]
    fn an_empty_snapshot_is_a_different_loss_from_a_missing_one()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Fixture::new("namespace-empty")?;
        std::fs::write(fixture.path().join(SNAPSHOT_FILE), b"")?;
        let Namespace::Lost { why } = Namespace::read(fixture.path()) else {
            return Err("an empty file cannot be a snapshot".into());
        };
        assert!(matches!(why, Lost::Empty { .. }), "unexpected: {why:?}");
        assert!(why.to_string().contains("empty"), "{why}");
        Ok(())
    }

    #[test]
    fn a_snapshot_is_reported_with_its_size() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Fixture::new("namespace-present")?;
        std::fs::write(fixture.path().join(SNAPSHOT_FILE), b"pickled names")?;
        let namespace = Namespace::read(fixture.path());
        assert!(namespace.is_snapshot());
        let Namespace::Snapshot { bytes, .. } = namespace else {
            return Err("the snapshot should have been reported".into());
        };
        assert_eq!(bytes, 13);
        Ok(())
    }
}
