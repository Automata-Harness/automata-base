//! Session state as a projection, and resume.
//!
//! A session outlives the process that was working on it. `SPEC.md` section 3
//! gives the daemon the state and the event log the truth, so a session is a
//! directory holding an append-only log rather than an object in memory: kill
//! the process, start another, fold the log, and the transcript, the plan, the
//! budget and the position to continue from are all there.
//!
//! This crate is that fold and that continuation. [`Session::resume`] reads a
//! session's log and rebuilds what the dead process knew; [`Session::append`]
//! writes the next fact to the same log, caused by the last position folded.
//! What it cannot rebuild it names: [`Namespace`] says whether the kernel's
//! namespace is on disk or gone, and [`Notice`] is the typed record of a
//! namespace that was lost and of a call the process died inside.
//!
//! # A resume is not a re-run
//!
//! Folding a log takes no clock, opens no socket and calls no model, and this
//! crate does not depend on `replen-provider`, `replen-kernel` or `replen-agent` at all.
//! That is the same discipline `replen replay` holds itself to, and here it is
//! enforced by the manifest before it is enforced by the code: there is nothing
//! to call a model with. Starting a kernel is the same argument - `SPEC.md`
//! gives a kernel one agent run - so a resume reports the snapshot the next run
//! can be started from rather than starting one itself.
//!
//! # The three properties a reader should check
//!
//! 1. **The fold is the replay.** [`Session::projections`] is the value
//!    `Store::replay` produces for the same log, because it is the same fold
//!    over the same rows. A resumed session and a replay cannot disagree.
//! 2. **The continuation is the same log.** [`Session::cursor`] is the last
//!    position folded, and [`Session::append`] refuses to write unless the log
//!    still ends there. The next fact lands in the same file, so replaying the
//!    result folds the session's whole history rather than its second half.
//! 3. **A loss is named.** A log that cannot be folded is
//!    [`ResumeError::Log`], carrying the store's own refusal. A log that can be
//!    folded but lost something on the way is a [`Notice`]: a namespace that is
//!    not on disk, a call that started and never finished.
//!
//! Every field of a [`Session`] is derived - the projections and the transcript
//! from the log, the namespace from the file beside it, the cursor from the
//! last row - so there is no state a caller could set to something the log does
//! not say. That is the item's "no state is only in memory" held by the shape
//! of the type rather than by discipline.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_core::SessionId;
//! use replen_base::replen_events::{Actor, EventDraft, Payload, Timestamp};
//! use replen_base::replen_session::Session;
//! use replen_base::replen_store::Store;
//!
//! let session = SessionId::parse("sess_0000000000000000000000000a")?;
//! let mut store = Store::open_in_memory()?;
//! let created = EventDraft::new(
//!     Timestamp::from_millis(1_700_000_000_000),
//!     Actor::User,
//!     Payload::SessionCreated { session, title: String::from("first light") },
//! );
//! let receipt = store.append(&created)?;
//!
//! // No directory: an in-memory log has no file, so the namespace beside it is
//! // reported as lost rather than silently assumed.
//! let resumed = Session::resume_open(store, "/nonexistent", session)?;
//! assert_eq!(resumed.cursor(), receipt.seq);
//! assert!(resumed.transcript().is_empty());
//! assert_eq!(resumed.notices().len(), 1, "the namespace is named as lost");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod error;
#[cfg(test)]
mod fixture;
pub mod memory;
pub mod namespace;
pub mod notice;
pub mod search;
pub mod session;
pub mod terminal;
pub mod transcript;

pub use error::ResumeError;
pub use memory::{
    MemoryEntry, MemoryError, MemoryMatch, MemoryPolicy, MemoryProvenance, MemoryScope, MemoryStore,
};
pub use namespace::{Lost, Namespace, SNAPSHOT_FILE};
pub use notice::Notice;
pub use search::{
    SearchDocument, SearchError, SearchFilter, SearchHit, SessionSearchIndex, document_from_event,
};
pub use session::{LOG_FILE, Session};
pub use terminal::{
    DEFAULT_MAX_PURPOSE_CHARS, DEFAULT_MAX_TERMINALS, MAIN_TERMINAL_ID, MAX_TERMINAL_ID_BYTES,
    TERMINAL_REGISTRY_SCHEMA, TerminalCreate, TerminalError, TerminalKind, TerminalLimits,
    TerminalRecord, TerminalRegistry, TerminalState, TerminalStatus, TerminalTombstone,
};
pub use transcript::Entry;
