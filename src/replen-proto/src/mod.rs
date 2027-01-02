//! The client protocol: JSON-RPC methods and events.
//!
//! One protocol, one shape, every client: the TUI, the CLI, an editor over ACP,
//! an MCP client, `ai-manager`, and any web or desktop app that comes later.
//! This crate is the whole contract, and it is deliberately small:
//!
//! - [`frame`]: one JSON-RPC message per line, UTF-8, bounded, no literal
//!   newline in a frame;
//! - [`message`]: the JSON-RPC 2.0 envelope, parsed strictly, so an unknown
//!   member is a typed refusal and not a silent default;
//! - [`error`]: the refusal every client branches on, with a JSON-RPC integer
//!   for the transport and the `docs/errors.md` envelope for the contract;
//! - [`handshake`]: the version check, the feature flags and the client's name;
//! - [`method`]: the method table and its typed parameters;
//! - [`app`]: the application adapter protocol, carried on the same frames;
//! - [`event`]: the event envelope, its cursor and the subscription filter;
//! - [`stop`]: the typed `stop` of `run.finished`, so the daemon and a client
//!   name the same vocabulary instead of matching literals;
//! - [`server`]: the hub, the connections and the replay-from-cursor guarantee;
//! - [`client`]: the reference client, which is also how this crate's tests
//!   speak the protocol.
//!
//! What the protocol does not carry is as important as what it does. There is no
//! model, no provider, no temperature and no token limit: routing is the
//! daemon's, configured in `workspace.toml`, because a client that could name a
//! provider could route around the budget. A provider detail belongs in an
//! event payload, which the protocol treats as opaque.
//!
//! `docs/protocol.md` is the prose contract; this crate is the implementation
//! and the two are checked against each other by the tests here.

#![deny(missing_docs)]

pub mod app;
pub mod archive;
pub mod auth;
pub mod client;
pub mod error;
pub mod event;
pub mod frame;
pub mod handshake;
pub mod identity;
pub mod message;
pub mod method;
pub mod server;
pub mod stop;

pub use crate::replen_core::Surface;
pub use app::{
    ActVia, AppAct, AppActed, AppDescribe, AppDescribed, AppHello, AppInspect, AppList,
    AppListResult, AppNode, AppObserve, AppObserved, AppPostcondition, AppSnapshot,
    AppSnapshotTaken, AppStep, AppStepped, AppTarget, AppTree, AppWaitFor, AppWaited, Artifact,
    Coupling, Observation, Predicate, PredicateOn, REDACTED, StepMode,
};
pub use archive::{
    ARCHIVE_SCHEMA_VERSION, ArchiveAttachment, ArchiveEncryption, ArchiveError, ArchiveEvent,
    ArchiveFile, ArchiveIntegrity, ArchiveSession, ArchiveSignature, RedactionPolicy,
    RedactionReport, SessionArchive, redact_event_body, redact_value,
};
pub use auth::{
    AuthAudit, AuthFailure, AuthGrant, Authenticator, Principal, RequiredScope, SCOPE_ADMIN,
    SCOPE_READ, SCOPE_WRITE,
};
pub use client::{Client, ClientError};
pub use error::{Class, Code, ErrorObject, Refusal};
pub use event::{
    CELL_ORIGIN, DAEMON_ORIGIN, EVENT_METHOD, EventEnvelope, ORIGIN, PendingEvent,
    SubscriptionFilter,
};
pub use frame::{FrameError, MAX_FRAME_BYTES, read_frame, write_frame};
pub use handshake::{ClientInfo, FeatureSet, Hello, ServerIdentity, Welcome};
pub use message::{Message, Notification, Request, RequestId, Response};
pub use method::Method;
pub use server::{Backend, CallContext, Disconnect, Hub, Limits, Publisher};
pub use stop::Stop;

/// The JSON value type the protocol's payloads are made of.
///
/// Re-exported so a backend that builds an event payload uses the same `Value`
/// the protocol names, without taking its own dependency on `serde_json`. One
/// type, one version, no chance of two crates disagreeing about which `Value`
/// crosses the wire.
pub use serde_json::{self, Value};
