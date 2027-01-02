//! The event vocabulary: one type per fact.
//!
//! The harness is event-sourced. Every user message, model call, tool call,
//! plan mutation, state transition, budget reservation and approval is a row in
//! an append-only log. State, the terminal UI, cost and the audit trail are
//! projections over that log, and nothing else is a source of truth.
//!
//! This crate is the vocabulary and only the vocabulary. It has no database,
//! no clock, no filesystem and no network: it says what an event is, how it is
//! spelled on the wire, and how a row is decoded. `replen-store` is what writes
//! rows and rebuilds projections.
//!
//! Three modules, and the split is the design:
//!
//! - [`json`]: the canonical text encoding of a payload body. Canonical means
//!   sorted object members, integers only, and one escaping rule, so the same
//!   value always produces the same bytes.
//! - [`event`]: the eight fields of a row, the draft that becomes a row, and
//!   the identifiers the harness already owns (`Seq`, `Timestamp`, `Actor`).
//! - [`payload`]: one variant per fact, the tag table, and the decode that
//!   keeps a kind this build does not know instead of dropping it.
//!
//! # The compatibility rule
//!
//! A new fact is an additive change. Adding a variant and a tag never breaks a
//! reader, because the tag is a string and an unknown one decodes to
//! [`Payload::Unknown`], which keeps the tag and the body byte for byte. Adding
//! a field to an existing body never breaks a reader either, because fields are
//! read by name and an unknown member is ignored. Removing a field, renaming a
//! tag or changing a field's type does break a reader, and none of the three is
//! allowed without a new major version of [`EVENT_SCHEMA`].
//!
//! # Example
//!
//! ```
//! use replen_base::replen_core::SessionId;
//! use replen_base::replen_events::{Actor, EventDraft, Payload, Timestamp};
//!
//! let session = SessionId::parse("sess_0000000000000000000000000a")?;
//! let draft = EventDraft::new(
//!     Timestamp::from_millis(1_700_000_000_000),
//!     Actor::User,
//!     Payload::SessionCreated {
//!         session,
//!         title: String::from("first light"),
//!     },
//! );
//!
//! let body = draft.payload.body();
//! assert_eq!(body, r#"{"session":"sess_0000000000000000000000000a","title":"first light"}"#);
//! assert_eq!(Payload::decode(draft.payload.kind(), &body), Ok(draft.payload));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod event;
pub mod json;
pub mod payload;

pub use crate::replen_core::Version;
pub use event::{
    Actor, ActorError, Correlation, Event, EventDraft, IdempotencyKey, Seq, SeqError, Timestamp,
    TimestampError,
};
pub use json::{Json, JsonError};
pub use payload::{
    CredentialOutcome, CredentialSource, ItemState, KNOWN_KINDS, Payload, PayloadError,
    SkillTestRefusal, SkillTestStatus, SkillTestSuite, kinds,
};

/// The version of the event wire schema this build writes.
///
/// It moves when the meaning of an existing tag changes, not when a tag is
/// added. The store records it in its metadata and refuses to open a log whose
/// recorded version is newer than this one: a build that does not understand a
/// body must not write to the log that holds it.
pub const EVENT_SCHEMA: Version = Version::new(1, 0);
