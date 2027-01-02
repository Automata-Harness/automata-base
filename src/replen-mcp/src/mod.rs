//! The MCP client and server: transports, the tool index, the broker in front of
//! every call, and the surface an external client sees.
//!
//! `SPEC.md` 6, mechanism 3, is the constraint the client half implements: an MCP
//! server's tools are reached "behind a search index, not eager schemas", and a
//! session pays one schema for the tool it chose rather than one per tool per
//! request. `SPEC.md` 8 adds the other half: the three first-party servers become
//! crates, and each keeps an MCP adapter "so external clients still work" - which
//! means this crate is the client **and** the server half, the adapters render
//! the payloads, and no crate declares the protocol a third time.
//!
//! # The shape
//!
//! ```text
//!   client half                                  server half
//!   Gate ────────┐                               external client
//!                ▼                                     │
//!   Client ── Transport ──┬── StdioTransport ──   Server::serve (stdio)
//!     │                  └── HttpTransport ──    StreamableHttp::handle
//!     └── ToolIndex ── name, description, server        │
//!                                                Tools ─ Resources ─ Skills
//!                                                       │
//!                                                  Gate + Audit
//! ```
//!
//! - [`Client`] owns the handshake, the id counter, the response correlation,
//!   the index, health and the restart bound. It is written once, over
//!   [`Transport`], so stdio and streamable HTTP are two ways to move a message
//!   and never two clients.
//! - [`Transport`] moves [`Message`]s. [`StdioTransport`] frames them one per
//!   line over a sandboxed child's pipes; [`HttpTransport`] POSTs them to one
//!   endpoint and reads the JSON or SSE reply.
//! - [`ToolIndex`] is what a model sees: `server`, `name`, `description` and
//!   whether the tool is destructive. A schema is reachable only by
//!   [`ToolIndex::schema`], and only for a tool that was discovered.
//! - [`Gate`] is the permission question, asked by [`Client::call`] before the
//!   transport is reached. [`Gate::decide`] returns a [`Verdict`]: `allow`,
//!   `ask` or `deny`, with what it rests on.
//! - [`Server`] is the other end: the handshake, the method table and the same
//!   [`Gate`], over three provider seams ([`Tools`], [`Resources`],
//!   [`Skills`]). [`Server::serve`] moves it over a duplex stream and
//!   [`StreamableHttp`] over one HTTP request at a time.
//!
//! # The four invariants, and where each one lives
//!
//! 1. **Every server call asks the broker.** [`Client::new`] requires a [`Gate`]
//!    and there is no constructor without one; [`Client::call`] has one path to
//!    the transport and it is behind a `match` on the verdict; a refusal is
//!    [`McpError::Denied`], whose type carries the server and the tool. The
//!    server half is the same rule from the other side: [`Server::new`] requires
//!    a [`Gate`], and `tools/call` cannot reach [`Tools::invoke`] without an
//!    `allow`.
//! 2. **A stdio server is a process with the sandbox's rules.** [`ChildSpec`] is
//!    the only way to make a child: its argv is a launcher and a
//!    `--`-terminated profile, its environment is an [`EnvAllowlist`] resolved
//!    from names and never inherited, and its stderr is an artifact the caller
//!    names. The launcher is `crate::replen_sandbox::Launcher` and not a path, so a
//!    program cannot be put in the sandbox's place by this crate; what that
//!    checks is the file's name, its executable bit, and that it is the file
//!    rather than a symlink to one, and [`Launcher`] says so at length.
//! 3. **An HTTP transport carries the network policy and the credential rules.**
//!    This crate opens no socket: the exchange is [`Exchange`], which
//!    `crate::replen_net::Client` implements, and that client owns the policy and the
//!    redaction. The server half's HTTP transport is the same seam from the
//!    other side: [`StreamableHttp`] is a request-to-response function, and the
//!    listener belongs to the daemon. The credential is a [`Credential`] - a
//!    broker key - resolved per request through [`SecretBroker`], refused when
//!    missing, refused over cleartext, and held in a buffer this crate overwrites
//!    when the last clone drops. The one plain `String` on the path is the one
//!    `replen_net`'s header table makes; [`Exchange`] says so.
//! 4. **One client, no second transport implementation.** The client is generic
//!    over [`Transport`]; there is one handshake, one id counter and one index.
//!    The server is one method table over its providers, so a new surface is a
//!    provider and never a second server.
//!
//! # The dependency census, and why the seams are still traits
//!
//! This crate's census row declares `serde`, `serde_json`, `nix`, `zeroize`,
//! `replen-core`, `replen-errors`, `replen-net`, `replen-permissions`, `replen-sandbox` and
//! `replen-secrets`. Each boundary is crossed by a trait **and** by one adapter
//! that binds it, and both live here rather than in a third crate:
//!
//! | seam | adapter | why here |
//! |---|---|---|
//! | [`Gate`] | [`BrokerGate`] over `crate::replen_permissions::Broker` | `Gate` is local, so the `impl` is legal here and nowhere else |
//! | [`Exchange`] | `crate::replen_net::Client` itself | the exchange is the one thing this crate cannot do |
//! | [`SecretBroker`] | [`SecretStore`] over `crate::replen_secrets::Broker` | the key is a broker key and nothing more, and the resolver's inherent `resolve` would shadow the trait's |
//! | [`ChildSpec`]'s launcher | `crate::replen_sandbox::Launcher` | the argv's head is the sandbox's to name |
//! | [`Resources`] | [`Notes`] over `crate::replen_permissions::PathResource` | containment is the broker's path rule, not a second resolver |
//!
//! The traits stay because a test answers each one with a double and a caller may
//! answer it with something else - `DenyAll`, `NoSecrets` and a scripted exchange
//! are how the properties are tested without a socket or a policy. What changed
//! with X7.5b is that the *shipped* answer is no longer missing: before it, the
//! only implementations in the tree were two newtypes in `replen-tools`, which could
//! not construct a client at all.
//!
//! The one thing that did not move is `NetworkMode`'s reason: `replen-net` carries
//! the network mode as a string rather than depending on `replen-sandbox`, because a
//! cycle is a cycle. `replen-mcp` sits below both.
//!
//! # What this crate is not
//!
//! It is not the schema table. The `tools/list` and `tools/call` payloads are
//! rendered by the adapter that owns the schema (`replen-knowledge`, `replen-lsp`,
//! `replen-skills`), because a second declaration of that shape here would be a
//! third copy of it beside the Rust table and the generated Python one; the
//! server carries an entry as JSON and never reads `inputSchema`. It is not the
//! permission model: it asks, and `replen-permissions` answers. And it is not a
//! containment boundary: the launcher applies the ruleset, a profile nobody
//! applied confines nothing, and a resource read is confined by the vault's own
//! path rule.
//!
//! # The legacy SSE transport is not implemented
//!
//! The item allows the pre-2025-03-26 SSE transport "only if a server needs it".
//! No server in this tree's set needs it, and streamable HTTP is the version in
//! the protocol this client speaks, so a second framing of HTTP here would be
//! code with no server to talk to and no test that could go red. The server half
//! does not offer a server-initiated SSE stream either: it sends no requests, so
//! there is nothing to stream, and `GET` is a `405` that says so.
//!
//! # OAuth is not implemented, and no configured server requires it
//!
//! The item's last work line asks for OAuth "where a remote server requires it,
//! with tokens in the secret broker". No server this tree configures requires
//! it: the streamable-HTTP endpoints are reached with a bearer token the broker
//! resolves by key ([`Credential`]) or with no credential at all, so there is no
//! `WWW-Authenticate` challenge to answer, no authorization-code exchange to
//! run, and no refresh to schedule. A token that the endpoint rejects comes back
//! as [`McpError::Http`] naming the server and the status, which is the honest
//! answer: the client cannot mint a token it was never given a way to mint.
//! Building the flow with no server that asks for it would be the same defect as
//! the SSE transport above - code no test in this tree could make red - so it
//! lands with the first server that requires it, and [`SecretBroker`] is already
//! the seam it will use.

#![deny(missing_docs)]
#![forbid(clippy::print_stdout, clippy::print_stderr)]

pub mod child;
pub mod client;
pub mod error;
pub mod gate;
pub mod http;
pub mod index;
pub mod lifecycle;
pub mod line;
pub mod message;
pub mod secret;
pub mod server;
pub mod stdio;
pub mod transport;

pub use child::{ChildSpec, EnvAllowlist, SpawnedChild};
pub use client::{Client, Health, ServerInfo, Servers};
pub use error::McpError;
pub use gate::{ACTION, Basis, BrokerGate, Call, Decision, DenyAll, Destructive, Gate, Verdict};
pub use http::{
    Exchange, ExchangeError, ExchangeRequest, ExchangeResponse, HeaderValue, HttpTransport,
};
pub use index::{ToolEntry, ToolIndex};
pub use lifecycle::{DEFAULT_RESTARTS, Plan};
pub use line::MAX_LINE_BYTES;
pub use message::{Id, Message, Outcome, PROTOCOL_VERSION, ParseError, RpcError};
pub use secret::{Credential, NoSecrets, Secret, SecretBroker, SecretRefusal, SecretStore};
pub use server::WriteAccess;
pub use server::{
    Audit, Audited, Document, Generated, HttpRequest, HttpResponse, NoAudit, Notes, Reach, Refusal,
    Resource, Resources, Served, Server, ServerError, Skill, SkillDocument, Skills, StreamableHttp,
    Tool, Tools,
};
pub use stdio::StdioTransport;
pub use transport::Transport;

/// The launcher type, re-exported because it appears in [`ChildSpec::new`]'s
/// signature.
///
/// A caller that builds a child spec needs one, and reaching it through this
/// crate is the difference between one dependency edge and two: the type is
/// `replen-sandbox`'s and its documentation says what it checks.
pub use crate::replen_sandbox::Launcher;
