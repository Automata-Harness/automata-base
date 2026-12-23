//! The typed refusals resuming a session produces.
//!
//! Every variant names what failed in terms the caller can act on: the file,
//! the session, the position, the head. Nothing here is a bare string, for the
//! reason [`automata_store::StoreError`] gives: a caller that has to match on prose
//! is a caller that will one day match the wrong prose.
//!
//! Two of the variants carry the store's own refusal whole rather than
//! restating it. A log this crate cannot fold is a log the store already
//! refused, with a variant that says which row, which column or which session
//! was wrong; re-wrapping that into a sentence here would throw away the half
//! of the diagnosis the store computed.

use core::fmt;
use std::path::PathBuf;

use automata_core::SessionId;
use automata_events::Seq;
use automata_store::{ProjectionError, StoreError};

/// Why a session could not be resumed, or could not be continued.
#[derive(Debug)]
pub enum ResumeError {
    /// The session directory holds no log.
    ///
    /// A resume of a session that was never created is not an empty session:
    /// an empty namespace and an absent one are the two things this whole
    /// module exists to keep apart.
    NoLog {
        /// The path that was looked for.
        path: PathBuf,
    },
    /// The store refused the log: it could not be opened, read or folded.
    ///
    /// The store's refusal is carried whole, so the message names the row, the
    /// column, the tag or the session that was wrong rather than saying that
    /// something was.
    Log {
        /// The log that was refused.
        path: PathBuf,
        /// The store's refusal.
        error: StoreError,
    },
    /// The log holds no creation for the session that was asked for.
    UnknownSession {
        /// The session that was asked for.
        session: SessionId,
    },
    /// A fact about another session was offered to this session's log.
    ///
    /// One directory holds one session's facts. A write that named a second
    /// session would make the log project a state its own file does not
    /// describe.
    Foreign {
        /// The session the fact is about.
        session: SessionId,
        /// The session whose log was open.
        log: SessionId,
    },
    /// The log moved on since it was folded.
    ///
    /// The cursor is the last position folded, and the next append follows it.
    /// A head beyond the cursor means a second writer appended in between, and
    /// appending anyway would skip those facts rather than fold them.
    Stale {
        /// The last position this session folded.
        cursor: Seq,
        /// The last position in the log now.
        head: Option<Seq>,
    },
    /// The fact would not project, so it was not written.
    ///
    /// The fold runs before the append: a log that holds a fact replay refuses
    /// is a log that cannot be resumed, and the cheapest moment to refuse it is
    /// while it is still in memory.
    Refused {
        /// The projection's refusal.
        error: ProjectionError,
    },
}

impl fmt::Display for ResumeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResumeError::NoLog { path } => {
                write!(f, "no session log at {}", path.display())
            }
            ResumeError::Log { path, error } => {
                write!(f, "{} could not be resumed: {error}", path.display())
            }
            ResumeError::UnknownSession { session } => write!(
                f,
                "the log holds no creation for {session}: a session is created by an \
                 event, and this one was not"
            ),
            ResumeError::Foreign { session, log } => write!(
                f,
                "the fact is about {session} and this is the log of {log}: one log \
                 holds one session"
            ),
            ResumeError::Stale { cursor, head } => match head {
                Some(head) => write!(
                    f,
                    "the log is at {head} and this session folded to {cursor}: it moved \
                     on, and an append from here would skip what arrived"
                ),
                None => write!(f, "the log is empty and this session folded to {cursor}"),
            },
            ResumeError::Refused { error } => write!(
                f,
                "the fact was not written because the log would not project it: {error}"
            ),
        }
    }
}

impl std::error::Error for ResumeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ResumeError::Log { error, .. } => Some(error),
            ResumeError::Refused { error } => Some(error),
            _ => None,
        }
    }
}

impl ResumeError {
    /// A refusal that names the log it happened on.
    ///
    /// Written as a helper rather than a `From` implementation because a
    /// `StoreError` does not know which file it came from, and a message that
    /// says "sqlite: no such table" without saying which log is a message the
    /// operator has to guess at.
    pub(crate) fn log(path: &std::path::Path, error: StoreError) -> Self {
        ResumeError::Log {
            path: path.to_path_buf(),
            error,
        }
    }
}
