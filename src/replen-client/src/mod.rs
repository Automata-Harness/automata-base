//! The client that speaks the daemon protocol.
//!
//! One daemon per workspace, one protocol, and one client library for every
//! process that talks to it. Today that is the terminal client; the CLI's
//! thin-client mode, when it lands, links this crate rather than growing a
//! second connection path.
//!
//! # What is here
//!
//! - [`attach`](fn@attach) - the attach-or-start lifecycle: connect, handshake, resolve
//!   the session, and start the daemon only when the socket says nobody is
//!   listening. [`Policy`] is the `--no-start` switch, and the daemon's log and
//!   the stale-socket rule live here.
//! - [`launch`] - the one place a process is created: the exact `replend` binary,
//!   argv only, an environment allowlist, a `0600` log and the detach marker.
//! - [`app`] - the eight calls of `ai.app`: targets, describe, inspect, act,
//!   observe, step, snapshot and a bounded wait. One surface for every
//!   application, because the vocabulary is the adapter's data.
//! - [`runner`] - the four operations an external runner asks of one workspace
//!   (`report`, `evidence`, `ask`, `status`), each a wrapper over the protocol
//!   or a fold over the events it already publishes.
//! - [`mod@selftest`] - start the shipped `replend` (or, for a unit test, the hub
//!   it serves) on a real socket and complete the handshake: the harness's half
//!   of `serve --selftest`.
//!
//! # The protocol is not re-derived
//!
//! Framing, the handshake, the method table and the refusal vocabulary are
//! [`crate::replen_proto`]'s, and `crate::replen_proto::client::Client` is the reference client.
//! This crate adds the workspace-aware layer on top: where the socket is, how a
//! session is chosen, and what it takes to bring the daemon up. It adds no
//! method, no frame and no socket rule of its own.
//!
//! # Errors are the daemon's words
//!
//! Every refusal carries the daemon's stable code and its own sentence, and
//! names the socket it came from. A client that turned one into "connection
//! failed" would be hiding the answer the daemon already gave.

#![deny(missing_docs)]

pub mod app;
pub mod attach;
pub mod graph;
pub mod launch;
pub mod runner;
pub mod selftest;
pub mod workflow;

pub use app::observation;
pub use attach::{
    AttachError, Connection, EXIT_GRACE, HANDSHAKE_DEADLINE, PROBE_INTERVAL, Policy,
    START_DEADLINE, SocketClient, StartFailure, attach,
};
pub use launch::{
    DAEMON_BINARY, DAEMON_ENV, DETACH_MARKER, INHERITED_ENV, LaunchError, daemon_program,
};
pub use runner::{
    Evidence, EvidenceRow, Status, ask, evidence, question, report, sessions, status,
};
pub use selftest::{SELFTEST_DEADLINE, SelftestError, SelftestReport, daemon_selftest, selftest};
