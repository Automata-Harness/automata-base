//! Keyless paper and citation lookup.
//!
//! This crate is the `research-mcp` absorption (`X7.8`). It keeps what that
//! server knew how to do - three keyless live sources, one normalised record, a
//! capped store of what a caller deliberately kept, and honest degradation - and
//! drops the separate process, the `rmcp` tool surface and the `curl` transport.
//! The REPL reaches it as `ai.research`; [`mcp`] is the projection of the same
//! schema table for an external client.
//!
//! # What it answers
//!
//! - [`sources`] - Crossref, `OpenAlex` and arXiv, keyless. A source that fails is
//!   named in `degraded` with a typed reason and the others still answer; only
//!   when every selected source fails is the call a refusal. arXiv's one
//!   request every three seconds is respected by not sending, not by sleeping.
//! - [`work`] - the normalised record every source is projected onto, identifier
//!   parsing, and the RFC 3339 access timestamp a citation anchors on.
//! - [`store`] - the deliberate store: append-only JSON Lines, capped, only what
//!   a caller asked to keep. An empty library means "nothing was kept", never
//!   "no such paper exists".
//! - [`http`] - the transport, `automata-net`'s client with its host policy, SSRF
//!   check, response cap and redaction. The reference's `curl` shell-out is
//!   dropped: this tree already has the client, and a second transport would be
//!   a second policy to keep right.
//! - [`tools`] - `ai.research.search`, `get`, `citations` and `library`, their
//!   schemas, their handlers and the four-bytes-per-token budget envelope.
//!
//! # What is deliberately not here
//!
//! The reference's `main.rs`, its `rmcp` `#[tool]` handlers and its
//! `BUILD_REVISION` are not taken: the first two are a second process and a
//! second declaration of the same four capabilities, and the revision belongs to
//! a build identity this tree reports elsewhere. Its `CurlFetcher` and
//! `FixtureFetcher` are not taken either: the first is the transport `automata-net`
//! replaced, and the second is a test fixture, which the tests define locally
//! over the transport seam. Its optional `OpenAlex` key is not taken: a key is a
//! configuration surface this item does not own, and the source answers without
//! one.
//!
//! # The records
//!
//! Several units are the reference's lines with this tree's names around them -
//! the RFC 3339 conversion, the identifier grammar, the source projections, the
//! store and the budget packer - and this header says so rather than claiming an
//! adaptation from scratch. The reference is the owner's own `research-mcp`, so
//! the units are recorded here for maintenance and not as a licence record.

#![deny(missing_docs)]

mod confine;

pub mod error;
pub mod http;
pub mod mcp;
pub mod sources;
pub mod store;
pub mod tools;
pub mod work;

pub use error::ResearchError;
pub use http::{Answer, Fetcher, NetFetcher};
pub use sources::{Direction, Scope, SearchOutcome, Sources};
pub use store::{Store, StoreEntry, StoreReport};
pub use tools::Research;
pub use work::{Identifier, Work};
