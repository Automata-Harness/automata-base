//! The append-only event store, projections and replay.
//!
//! The harness keeps one log per session directory and treats it as the only
//! source of truth. A user message, a model call, a tool call, a plan mutation,
//! a state transition, a budget reservation and an approval are all rows in
//! that log; the terminal UI, the cost report and the audit trail are folds
//! over it. Nothing is stored twice, so nothing can disagree.
//!
//! This crate is the writing side. The vocabulary - what an event is and how a
//! body is spelled - lives in [`crate::replen_events`], and nothing here invents a fact.
//!
//! # The four properties
//!
//! 1. **Append-only.** `UPDATE` and `DELETE` on the log are refused by
//!    triggers. A record that can be edited is not a record.
//! 2. **Idempotent.** A draft carrying an idempotency key that is already in
//!    the log writes nothing and returns the position of the append that did.
//! 3. **Atomic.** An append is one transaction. A process killed mid-append
//!    leaves no partial event; the crash test kills one and checks.
//! 4. **Deterministic.** [`Store::replay`] folds the log with no clock, no
//!    randomness, no socket and no model, so the same log yields the same
//!    state, twice. Every map in a projection is ordered, so the rendering is
//!    too.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_core::SessionId;
//! use replen_base::replen_events::{Actor, EventDraft, Payload, Timestamp};
//! use replen_base::replen_store::Store;
//!
//! let mut store = Store::open_in_memory()?;
//! let session = SessionId::parse("sess_0000000000000000000000000a")?;
//! let created = EventDraft::new(
//!     Timestamp::from_millis(1_700_000_000_000),
//!     Actor::User,
//!     Payload::SessionCreated { session, title: String::from("first light") },
//! );
//! let receipt = store.append(&created)?;
//! assert_eq!(receipt.seq.get(), 1);
//! assert!(!receipt.duplicate);
//!
//! let projections = store.replay()?;
//! assert_eq!(projections.sessions.len(), 1);
//! assert_eq!(projections.head(), Some(receipt.seq));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod error;
pub mod fingerprint;
pub mod projection;
pub mod schema;
pub mod store;
mod verified;

pub use error::{ProjectionError, StoreError};
pub use fingerprint::{Canonical, Fingerprint};
pub use projection::{
    AuditEntry, AuditProjection, BudgetProjection, BudgetSummary, PlanNodeSummary, PlanProjection,
    PlanSummary, Projections, RunBudget, RunProjection, RunSummary, SessionProjection,
    SessionSummary,
};
pub use store::{AppendReceipt, LogIdentity, Store};
