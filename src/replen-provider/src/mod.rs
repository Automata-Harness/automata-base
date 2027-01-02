//! The provider trait and its adapters.
//!
//! `SPEC.md` section 7.1 gives this crate one job: one trait, an adapter for
//! each protocol the table names, and normalisation of everything those
//! protocols actually do. The point is not the adapter. The point is that no
//! provider detail leaks past it.
//!
//! # The pipeline
//!
//! ```text
//! bytes -> SseParser -> SseEvent -> wire::* -> Frame -> TurnBuilder -> Event
//! ```
//!
//! Each arrow is a module, and each module owns one kind of knowledge:
//!
//! - [`sse`] knows the event-stream format and nothing about any provider.
//! - `wire` knows the field names, one module per protocol: `chat` for the
//!   `choices`/`delta`/`[DONE]` shape, `responses` for the named-event shape,
//!   `anthropic` for `content_block` deltas, `tool_use` blocks and
//!   `cache_control` markers. This is the only place a provider's spelling
//!   appears. Its `net` module is the exception that is not a spelling: it is
//!   the one transport that sends any of them through `replen-net`.
//! - `frame` is the normalised statement layer, the shape `replen-testkit`'s fake
//!   also speaks.
//! - `turn` knows the quirks, and the rule that the accumulated tool calls
//!   decide the turn rather than the word the wire used.
//! - [`Event`] and [`Completion`] are what a caller sees, and they carry no
//!   provider vocabulary at all.
//!
//! Three protocols share one turn builder, which is why there is one quirk table
//! and one set of fixtures rather than three of each.
//!
//! # Two adapters, one trait
//!
//! [`CompatibleProvider`] serves the `OI` spectrum on either of its two paths;
//! [`AnthropicProvider`] serves the messages protocol, which needs a version
//! header, explicit cache markers and its own pre-flight limits. Neither adds a
//! method to [`Provider`]: a second provider is a second *protocol*, and the
//! trait is where that stops mattering.
//!
//! # The conformance verdict, published
//!
//! [`conformance`] is the table of what the fixtures in `tests/conformance` say
//! about each provider. It is in the library rather than in the test target so
//! that `replen models explain` can report a measurement it links rather than a
//! name comparison of its own. It does **not** decide admission: [`admission`]
//! answers "may this provider be called" from the catalogue's `kind` and the
//! approved list, and a provider nobody has proved is admitted with
//! [`Capability::unproven`]. The table's remaining authority is the one that
//! belongs to evidence: a row whose fixtures *fail* is still refused, and a
//! proven row supplies the capability record its fixtures measured.
//!
//! # No provider detail leaks past the adapter
//!
//! A caller never sees `finish_reason`, `prompt_tokens`, `cached_tokens`, or a
//! provider's name for a cache hit. It sees [`TurnEnd`], which says what the
//! turn did, and [`Usage`], which is one shape. `tests/quirks.rs` proves it
//! mechanically for the `OI` path, and `anthropic.rs`'s own fixtures repeat the
//! proof for the messages path: they serialise a finished [`Completion`] and
//! fail on any provider field name in the result.
//!
//! # One socket, and only where it belongs
//!
//! The crate has one transport that can leave the process: [`NetTransport`],
//! which sends through `crate::replen_net::Client`. It enforces no policy of its own -
//! the address check, the redirect checks, the caps and the redaction are the
//! client's - and every other test in this crate runs with no socket at all.
//! The transport's own tests bind a listener on `127.0.0.1`, so the proof that
//! a request reaches the wire never becomes a proof that the internet is
//! reachable.
//!
//! ```
//! use replen_base::replen_provider::{
//!     Capability, CapabilityTable, CompatibleProvider, CompletionRequest, Provider,
//!     ScriptedTransport, TurnEnd,
//! };
//!
//! let body = concat!(
//!     "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
//!     "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
//!     "data: [DONE]\n\n",
//! );
//! let provider = CompatibleProvider::new(
//!     ScriptedTransport::once(body),
//!     "https://example/v1",
//!     CapabilityTable::new().with("model", Capability::reference()),
//! );
//! let completion = provider.complete(&CompletionRequest::new("model"))?;
//! assert_eq!(completion.text, "hello");
//! assert_eq!(completion.end, TurnEnd::Answer);
//! # Ok::<(), replen_base::replen_provider::Error>(())
//! ```

#![deny(missing_docs)]

pub mod adapter;
pub mod admission;
pub mod anthropic;
pub mod capability;
pub mod completion;
pub mod conformance;
pub mod discovery;
pub mod error;
pub mod gemini;
pub mod message;
pub mod protocol;
pub mod provider;
pub mod request;
pub mod sse;
pub mod stream;
pub mod testing;
pub mod transport;
pub mod usage;

// Private on purpose. `frame` carries the normalised wire vocabulary, and
// `WireFinish` names the reasons a provider gives for ending a turn - which is
// the `finish_reason` a caller must never see. Keeping the module private is
// what makes "no provider detail leaks past the adapter" a property of the
// public surface rather than a promise about how callers behave.
mod frame;
mod turn;
mod wire;

pub use adapter::CompatibleProvider;
pub use admission::{AdapterKind, Admitted, Refusal, Routed, admit};
pub use anthropic::AnthropicProvider;
pub use capability::{
    Bounded, CacheReporting, Capability, CapabilityTable, Feature, Field, Provenance, Quirks,
    Reasoning, ToolSupport,
};
pub use completion::{Completion, Event, ToolCall, TurnEnd};
pub use error::{Error, excerpt};
pub use gemini::GeminiProvider;
pub use message::{Content, Conversation, Message, Part, ReasoningBlock, Role, ToolResult};
pub use protocol::Protocol;
pub use provider::Provider;
pub use request::{
    CacheBreakpoint, CompletionRequest, MAX_CACHE_BREAKPOINTS, ReasoningEffort, ToolChoice,
    ToolDefinition, UnknownEffort, cache_breakpoint_placeable,
};
pub use sse::{SseEvent, SseParser};
pub use stream::EventStream;
pub use testing::{BreakpointShape, Scripted, ScriptedTransport, breakpoint_shapes};
pub use transport::{Auth, HttpMethod, HttpRequest, Response, Transport};
pub use usage::{Reported, Usage};

// The live transport and the one piece of `replen-net` its constructor needs.
// `replen-net` is a dependency of this crate, not of every caller: a run asks for
// a `NetTransport` and names the mode; it does not need the client's surface to
// do it, and a second crate depending on the HTTP surface is how a second
// client gets written.
pub use crate::replen_net::NetworkMode;
pub use wire::net::NetTransport;
