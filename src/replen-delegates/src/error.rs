//! The typed refusals of a delegate run.
//!
//! Three layers, three shapes. [`BriefError`] is a malformed brief and is
//! refused before a process exists. [`ChildError`] is a process that could not
//! start, wait or be reaped. [`DelegateError`] is the run-level answer: the
//! child crashed, the deadline passed, the parent cancelled it, or the summary
//! cannot be handed back. Every one carries the child's [`SessionId`], because
//! the point of the runtime is that a parent can name the run it lost.

use std::io;
use std::path::PathBuf;

use crate::replen_core::SessionId;
use crate::replen_kernel::journal::JournalError;
use crate::replen_kernel::process::ProcessError;
use crate::replen_roles::{Capability, Refusal};

/// Why a brief was refused before a process was started.
#[derive(Debug)]
pub enum BriefError {
    /// The task is empty.
    EmptyTask,
    /// One of the brief's entries is empty.
    EmptyEntry {
        /// Which section the entry belongs to.
        section: &'static str,
    },
    /// The rendered brief is over the limit, so it cannot be the only input.
    TooLarge {
        /// The rendered size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
}

impl std::fmt::Display for BriefError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyTask => {
                formatter.write_str("a brief needs a task; the child has no other input")
            }
            Self::EmptyEntry { section } => {
                write!(
                    formatter,
                    "the {section} section has an empty entry; remove it"
                )
            }
            Self::TooLarge { bytes, limit } => write!(
                formatter,
                "the brief is {bytes} bytes and the limit is {limit}; split the item or name \
                 fewer context documents"
            ),
        }
    }
}

impl std::error::Error for BriefError {}

/// Why a child process could not be started, waited for or reaped.
#[derive(Debug)]
pub enum ChildError {
    /// The process could not be started.
    Spawn {
        /// What the kernel's process layer said.
        source: ProcessError,
    },
    /// The wait thread could not be joined.
    WaitThread,
    /// `Child::wait` failed after the process existed.
    Wait {
        /// What the operating system said.
        detail: String,
    },
    /// The deadline passed; the process group was signalled and reaped.
    Timeout,
    /// The orphan journal could not be written or cleared.
    Journal {
        /// What the journal said.
        source: JournalError,
    },
    /// The orphan journal is a file inside the root the child's worker writes.
    ///
    /// The journal's descriptor pins the inode and the name, not the bytes: a
    /// worker whose `cwd` is the root can write the file through a path it was
    /// given and change what the next daemon reads, whatever identity the
    /// descriptor holds. The runtime therefore accepts no journal under the
    /// root.
    JournalInRoot {
        /// The journal file.
        path: PathBuf,
        /// The root the child's worker can write.
        root: PathBuf,
    },
    /// A filesystem call failed.
    Io {
        /// What was being attempted.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
    /// The brief could not be written to the child's stdin.
    BriefNotDelivered {
        /// What the operating system said.
        source: io::Error,
    },
}

impl std::fmt::Display for ChildError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn { source } => write!(formatter, "cannot start the child: {source}"),
            Self::WaitThread => {
                formatter.write_str("the child's wait thread stopped; the run's state is unknown")
            }
            Self::Wait { detail } => write!(formatter, "cannot wait for the child: {detail}"),
            Self::Timeout => formatter.write_str("the child passed its deadline"),
            Self::Journal { source } => {
                write!(formatter, "cannot update the orphan journal: {source}")
            }
            Self::JournalInRoot { path, root } => write!(
                formatter,
                "the orphan journal at {} is inside the delegate root {} the worker can \
                 write: a worker that writes the file by name changes what the next daemon \
                 reconciles, so keep the journal outside the root",
                path.display(),
                root.display()
            ),
            Self::Io { what, path, source } => {
                write!(formatter, "{what} at {}: {source}", path.display())
            }
            Self::BriefNotDelivered { source } => {
                write!(formatter, "cannot write the brief to the child: {source}")
            }
        }
    }
}

impl std::error::Error for ChildError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source } => Some(source),
            Self::Journal { source } => Some(source),
            Self::Io { source, .. } | Self::BriefNotDelivered { source } => Some(source),
            _ => None,
        }
    }
}

/// Why a delegate run did not produce a handoff.
#[derive(Debug)]
pub enum DelegateError {
    /// The parent's role cannot reach the capability dispatch was asked for.
    Refused(Refusal),
    /// The proof is for another capability.
    WrongCapability {
        /// What the proof admits.
        found: Capability,
        /// What a dispatch requires.
        wanted: Capability,
    },
    /// The brief is malformed.
    Brief(BriefError),
    /// The child process layer failed before the run had an outcome.
    Child(ChildError),
    /// The child run was cancelled by its parent.
    Cancelled {
        /// The child's session.
        session: SessionId,
    },
    /// The child run passed its deadline and was killed.
    TimedOut {
        /// The child's session.
        session: SessionId,
    },
    /// The child exited non-zero.
    Crashed {
        /// The child's session.
        session: SessionId,
        /// Its exit code, or `None` for a signal.
        code: Option<i32>,
        /// A bounded tail of its stderr.
        stderr: String,
    },
    /// The child exited zero without writing a summary.
    EmptySummary {
        /// The child's session.
        session: SessionId,
    },
    /// The child wrote more than the summary limit.
    SummaryTooLarge {
        /// The child's session.
        session: SessionId,
        /// The bytes it wrote.
        bytes: u64,
        /// The limit.
        limit: usize,
    },
    /// The summary file is gone after a successful exit.
    SummaryMissing {
        /// The child's session.
        session: SessionId,
        /// The path that should hold it.
        path: PathBuf,
    },
}

impl std::fmt::Display for DelegateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refusal) => write!(formatter, "{refusal}"),
            Self::WrongCapability { found, wanted } => write!(
                formatter,
                "this proof admits `{found}`, but dispatch needs `{wanted}`; take the proof \
                 from the parent role's `admit(\"{wanted}\")`"
            ),
            Self::Brief(error) => write!(formatter, "{error}"),
            Self::Child(error) => write!(formatter, "{error}"),
            Self::Cancelled { session } => write!(
                formatter,
                "delegate run {session} was cancelled; its process group was signalled and reaped"
            ),
            Self::TimedOut { session } => write!(
                formatter,
                "delegate run {session} passed its deadline; its process group was signalled and \
                 reaped"
            ),
            Self::Crashed {
                session,
                code,
                stderr,
            } => {
                let code = code.map_or_else(|| String::from("a signal"), |code| code.to_string());
                write!(formatter, "delegate run {session} exited {code}: {stderr}")
            }
            Self::EmptySummary { session } => write!(
                formatter,
                "delegate run {session} exited zero but wrote no summary; a child reports on \
                 stdout"
            ),
            Self::SummaryTooLarge {
                session,
                bytes,
                limit,
            } => write!(
                formatter,
                "delegate run {session} wrote a {bytes}-byte summary; the limit is {limit}"
            ),
            Self::SummaryMissing { session, path } => write!(
                formatter,
                "delegate run {session} exited zero but {} is gone",
                path.display()
            ),
        }
    }
}

impl std::error::Error for DelegateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Refused(refusal) => Some(refusal),
            Self::Brief(error) => Some(error),
            Self::Child(error) => Some(error),
            _ => None,
        }
    }
}

impl From<BriefError> for DelegateError {
    fn from(error: BriefError) -> Self {
        Self::Brief(error)
    }
}

impl From<ChildError> for DelegateError {
    fn from(error: ChildError) -> Self {
        Self::Child(error)
    }
}
