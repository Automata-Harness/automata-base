//! The application adapter protocol, and the desktop adapter that proves it.
//!
//! One protocol, one client surface, four adapters - a desktop, a browser, a
//! game engine and a fixture - because the alternative - a vocabulary per
//! application - is one way to lose per application and a prompt that grows with
//! every connection.
//!
//! # What is here
//!
//! - [`adapter`]: [`Adapter`], the one trait an application is driven through,
//!   and [`AppError`], the refusal vocabulary every verb shares.
//! - [`apps`]: [`Apps`], the registry the daemon holds. Every call goes through
//!   it, and it asks a [`Gate`] before it asks an adapter - an adapter is a
//!   capability surface, so driving one is a permission decision like any other.
//! - [`artifact`]: [`ArtifactStore`], which turns bytes into a path, a blake3
//!   digest and a length. Nothing in this crate ever puts bytes in a frame.
//! - [`desktop`]: the first adapter, AT-SPI 2 over D-Bus behind the [`Bus`] seam,
//!   with element actions before coordinates and password fields redacted by
//!   role.
//! - [`browser`]: `WebDriver` `BiDi` over a WebSocket, with CDP as the optional
//!   companion for the full AX tree, the console and the network, and the page
//!   tree's canvas fallback named as the desktop adapter on the window.
//! - [`engine`]: the fourth adapter, a typed command surface over a game engine's
//!   scene graph, with `step`, `snapshot` and a replay recording.
//! - [`cassette`]: a recorded bus, so the desktop adapter's tree, actions and
//!   postconditions replay in a gate with no display and no session bus.
//!
//! # The protocol is `replen-proto`'s
//!
//! Every type on this crate's public surface is [`crate::replen_proto::app`]'s. The
//! adapter hop and the client hop speak one vocabulary, which is what keeps the
//! daemon from growing a field the adapter never learns about; a second dialect
//! here would be the second protocol the repo profile forbids. This crate adds
//! the behaviour - what a gate is, what an artifact is, how the desktop answers -
//! and no wire shape at all.
//!
//! # What this crate must not do
//!
//! - No per-application server and no second action vocabulary: the verbs are
//!   the protocol's eight, and an application's words are data it declares.
//! - No screenshot-first loop, no `sleep`, no retry-as-synchronisation:
//!   [`Apps::wait_for`] is the only wait and it is bounded by a deadline.
//! - No acting on the live desktop by default: the gate denies `app.control`
//!   until a rule allows it, per target.

#![deny(missing_docs)]

pub mod adapter;
pub mod apps;
pub mod artifact;
pub mod browser;
pub mod cassette;
pub mod desktop;
pub mod engine;

pub use adapter::{Adapter, AppError};
pub use apps::{Apps, Clock, Denial, Gate, SystemClock};
pub use artifact::{ArtifactError, ArtifactStore};
pub use desktop::{Bus, BusError, BusNode, DesktopAdapter};
pub use engine::{Bridge, EngineAdapter};

/// The permission class driving an application needs, by name.
///
/// It is one word for every adapter, and it is the resource's class rather than
/// the action's: `app.control` names a target, and a rule that allows one target
/// does not allow the next. Default deny, because driving an application is
/// the permission vocabulary's `Remote` class - it changes state the workspace does not
/// own.
pub const CONTROL_ACTION: &str = "app.control";
