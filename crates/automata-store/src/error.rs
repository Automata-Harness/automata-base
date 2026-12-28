//! The typed refusals the store produces.
//!
//! Every variant names what failed in terms the caller can act on: the column,
//! the position, the tag, the session. A refusal is never a bare string,
//! because a caller that has to match on prose is a caller that will one day
//! match the wrong prose.
//!
//! `Display` and `Error` are written out rather than derived: `thiserror` is
//! not a dependency of this crate, and adding one would edit `Cargo.toml` and
//! `Cargo.lock`, which no single work item owns.

use core::fmt;

use automata_core::{NodeId, PlanId, RunId, SessionId, VersionMismatch};
use automata_events::{ActorError, ItemState, PayloadError, Seq, SeqError};

/// Why a store operation was refused.
#[derive(Debug)]
pub enum StoreError {
    /// SQLite refused the statement.
    Sqlite(rusqlite::Error),
    /// The database schema is newer than this build understands.
    SchemaTooNew {
        /// The version recorded in the database.
        found: u32,
        /// The newest version this build knows how to produce.
        supported: u32,
    },
    /// The event wire schema recorded in the database is newer than this build
    /// speaks.
    EventSchema {
        /// The mismatch, naming both sides.
        mismatch: VersionMismatch,
    },
    /// A stored body does not match its tag.
    Payload {
        /// The decoder's refusal.
        error: PayloadError,
    },
    /// A stored actor is not one this build knows.
    Actor {
        /// The parser's refusal.
        error: ActorError,
    },
    /// A stored position is not a position.
    Sequence {
        /// The parser's refusal.
        error: SeqError,
    },
    /// The event this one says caused it is not in the log yet.
    ///
    /// A cause that has not happened cannot have caused anything, so the
    /// append is refused rather than recorded with a dangling reference.
    CausationAhead {
        /// The position that was claimed as the cause.
        cause: Seq,
        /// The last position actually in the log, when there is one.
        head: Option<Seq>,
    },
    /// An event that must have a cause has none.
    Uncaused {
        /// The tag of the offending event.
        kind: String,
    },
    /// An integer did not fit the column it was going into.
    Number {
        /// Which column.
        field: &'static str,
    },
    /// The database reported an integrity problem.
    Integrity {
        /// What the check said.
        detail: String,
    },
    /// A projection refused the log.
    Projection {
        /// The projection's refusal.
        error: ProjectionError,
    },
    /// A verified open found a symlink where it needs a regular file.
    ///
    /// The log and the `-wal`/`-shm` siblings SQLite derives from its name are
    /// names a cell can write. A link at one of them aims the open at an inode
    /// the host did not create, so the read is refused rather than followed and
    /// the write is refused rather than made.
    Symlink {
        /// The path a verified open would have followed.
        path: std::path::PathBuf,
    },
    /// A verified open found an entry that is not a regular file.
    ///
    /// A FIFO is the case that matters: an unchecked read would wait for a
    /// writer instead of failing.
    NotAFile {
        /// The entry that is not a regular file.
        path: std::path::PathBuf,
    },
    /// A verified open found a file with more than one name.
    Linked {
        /// The file with a second name.
        path: std::path::PathBuf,
        /// How many names the inode has.
        links: u64,
    },
    /// A log moved: the inode is no longer what the name means.
    ///
    /// A checkpoint moves the main file and a commit moves the WAL while a
    /// reader copies them, so the copy is discarded and retried, and this is
    /// the refusal when it never settles. A writer that reopens the log meets
    /// the same refusal when the name no longer resolves to the inode the fold
    /// verified, whether it is the log's name or one of its siblings'.
    Moved {
        /// The log, or the sibling, that moved.
        path: std::path::PathBuf,
    },
    /// A read-only open found an older schema, and it does not migrate.
    SchemaOld {
        /// The version recorded in the database.
        found: u32,
        /// The version this build reads.
        supported: u32,
    },
    /// A write was attempted on a store opened read-only.
    ReadOnly,
    /// A private copy could not be created.
    Scratch {
        /// The directory that could not be created or written.
        path: std::path::PathBuf,
        /// The operating system's refusal.
        error: std::io::Error,
    },
    /// A private copy could not be removed.
    ///
    /// Creating and removing are two operations with two diagnoses: a caller
    /// that reads "cannot create" after a removal has been told the wrong
    /// thing failed, and will look at the wrong directory.
    ScratchRemove {
        /// The directory that could not be removed.
        path: std::path::PathBuf,
        /// The operating system's refusal.
        error: std::io::Error,
    },
    /// A path that had to be a directory is not one.
    NotADirectory {
        /// The path that is not a directory.
        path: std::path::PathBuf,
    },
    /// A file operation failed.
    Io {
        /// The file that could not be opened, read or written.
        path: std::path::PathBuf,
        /// The operating system's refusal.
        error: std::io::Error,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Sqlite(error) => write!(f, "sqlite: {error}"),
            StoreError::SchemaTooNew { found, supported } => write!(
                f,
                "the database schema is version {found} and this build writes {supported}"
            ),
            StoreError::EventSchema { mismatch } => {
                write!(f, "the event schema is refused: {mismatch}")
            }
            StoreError::Payload { error } => write!(f, "a stored event is unreadable: {error}"),
            StoreError::Actor { error } => write!(f, "a stored actor is unreadable: {error}"),
            StoreError::Sequence { error } => write!(f, "a stored position is unreadable: {error}"),
            StoreError::CausationAhead { cause, head } => match head {
                Some(head) => write!(
                    f,
                    "caused by {cause}, but the log ends at {head}: a cause must already exist"
                ),
                None => write!(
                    f,
                    "caused by {cause}, but the log is empty: a cause must already exist"
                ),
            },
            StoreError::Uncaused { kind } => write!(
                f,
                "`{kind}` has no cause: only a session creation may start a chain"
            ),
            StoreError::Number { field } => {
                write!(f, "the value in `{field}` does not fit its column")
            }
            StoreError::Integrity { detail } => {
                write!(f, "the database is not intact: {detail}")
            }
            StoreError::Projection { error } => write!(f, "the log does not project: {error}"),
            StoreError::Symlink { path } => write!(
                f,
                "refused a symlink at {}: a verified open takes a regular file",
                path.display()
            ),
            StoreError::NotAFile { path } => write!(
                f,
                "refused {}: a verified open takes a regular file, not this",
                path.display()
            ),
            StoreError::Linked { path, links } => write!(
                f,
                "refused {}: the file has {links} names and a verified open takes one",
                path.display()
            ),
            StoreError::Moved { path } => write!(
                f,
                "{} moved: it is no longer the inode that was verified",
                path.display()
            ),
            StoreError::SchemaOld { found, supported } => write!(
                f,
                "the database schema is version {found} and this build reads {supported}: \
                 a read-only open does not migrate it"
            ),
            StoreError::ReadOnly => write!(f, "the store was opened read-only"),
            StoreError::Scratch { path, error } => {
                write!(
                    f,
                    "cannot create the private copy {}: {error}",
                    path.display()
                )
            }
            StoreError::ScratchRemove { path, error } => {
                write!(
                    f,
                    "cannot remove the private copy {}: {error}",
                    path.display()
                )
            }
            StoreError::NotADirectory { path } => {
                write!(f, "refused {}: not a directory", path.display())
            }
            StoreError::Io { path, error } => write!(f, "{}: {error}", path.display()),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Sqlite(error) => Some(error),
            StoreError::Payload { error } => Some(error),
            StoreError::Actor { error } => Some(error),
            StoreError::Sequence { error } => Some(error),
            StoreError::EventSchema { mismatch } => Some(mismatch),
            StoreError::Projection { error } => Some(error),
            StoreError::Scratch { error, .. }
            | StoreError::ScratchRemove { error, .. }
            | StoreError::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::Sqlite(error)
    }
}

impl From<PayloadError> for StoreError {
    fn from(error: PayloadError) -> Self {
        StoreError::Payload { error }
    }
}

impl From<ActorError> for StoreError {
    fn from(error: ActorError) -> Self {
        StoreError::Actor { error }
    }
}

impl From<SeqError> for StoreError {
    fn from(error: SeqError) -> Self {
        StoreError::Sequence { error }
    }
}

impl From<ProjectionError> for StoreError {
    fn from(error: ProjectionError) -> Self {
        StoreError::Projection { error }
    }
}

/// Why a projection refused a log.
///
/// A projection is a validator as well as a view: it refuses a log that could
/// not have been produced by the harness, so replaying a corrupt log fails
/// loudly instead of producing plausible nonsense.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionError {
    /// An event named a session that was never created.
    UnknownSession {
        /// The position of the offending event.
        seq: Seq,
        /// The session it named.
        session: SessionId,
    },
    /// An event named a run that was never started.
    UnknownRun {
        /// The position of the offending event.
        seq: Seq,
        /// The run it named.
        run: RunId,
    },
    /// An event named a plan that was never created.
    UnknownPlan {
        /// The position of the offending event.
        seq: Seq,
        /// The plan it named.
        plan: PlanId,
    },
    /// An event named a plan item that was never created.
    UnknownNode {
        /// The position of the offending event.
        seq: Seq,
        /// The plan it named.
        plan: PlanId,
        /// The item it named.
        node: NodeId,
    },
    /// A session was created twice.
    DuplicateSession {
        /// The position of the second creation.
        seq: Seq,
        /// The session.
        session: SessionId,
    },
    /// A plan item was created twice.
    DuplicateNode {
        /// The position of the second creation.
        seq: Seq,
        /// The plan.
        plan: PlanId,
        /// The item.
        node: NodeId,
    },
    /// A transition said it was leaving a state the item was not in.
    StaleTransition {
        /// The position of the offending event.
        seq: Seq,
        /// The item.
        node: NodeId,
        /// The state the transition claimed to leave.
        expected: ItemState,
        /// The state the item was actually in.
        found: ItemState,
    },
    /// An event arrived out of order.
    NonMonotonic {
        /// The position of the offending event.
        seq: Seq,
        /// The last position applied before it.
        last: Seq,
    },
}

impl fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectionError::UnknownSession { seq, session } => {
                write!(f, "{seq}: session {session} was never created")
            }
            ProjectionError::UnknownRun { seq, run } => {
                write!(f, "{seq}: run {run} was never started")
            }
            ProjectionError::UnknownPlan { seq, plan } => {
                write!(f, "{seq}: plan {plan} was never created")
            }
            ProjectionError::UnknownNode { seq, plan, node } => {
                write!(f, "{seq}: plan {plan} has no item {node}")
            }
            ProjectionError::DuplicateSession { seq, session } => {
                write!(f, "{seq}: session {session} was already created")
            }
            ProjectionError::DuplicateNode { seq, plan, node } => {
                write!(f, "{seq}: plan {plan} already has item {node}")
            }
            ProjectionError::StaleTransition {
                seq,
                node,
                expected,
                found,
            } => write!(
                f,
                "{seq}: item {node} is `{found}` and the transition said `{expected}`"
            ),
            ProjectionError::NonMonotonic { seq, last } => {
                write!(f, "{seq}: the log went backwards, {last} came before it")
            }
        }
    }
}

impl std::error::Error for ProjectionError {}
