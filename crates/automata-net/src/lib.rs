//! HTTP with host policy, SSRF protection and redaction.
//!
//! One surface for outbound HTTP, and four properties it is built to keep. Each
//! one is a refusal rather than a promise, because the failures this crate
//! prevents are all failures of a client that meant well:
//!
//! 1. **SSRF is refused before the request leaves.** A host resolving to a
//!    private, link-local, loopback or metadata address is refused by class and
//!    address, and so is a redirect to one. The check runs on the resolver's
//!    answer, and the checked addresses are pinned into the transport, so
//!    nothing resolves the name a second time and gets a different answer.
//! 2. **The network mode is honoured, not decided.** [`NetworkMode::Off`] means
//!    no request at all: no parse, no resolution, no socket. `Proxy` sends
//!    through the proxy; `On` is direct. The mode is given to the client, never
//!    inferred by it.
//! 3. **A secret reaches no log, no error, no redirect target and no
//!    artifact.** Headers that carry a credential are a closed list, every log
//!    line is built through it, every refusal is passed through
//!    `automata-secrets`' filter, a redirect that changes the origin drops them, and
//!    a body carrying a value registered with the filter is refused instead of
//!    written.
//! 4. **A timeout is a deadline.** Taken once per exchange, covering every
//!    redirect, handed to the transport as what remains. Nothing here retries.
//!
//! ```text
//! let policy = Policy::deny_all()
//!     .allow(AllowRule::host("docs.example.com")?)
//     .with_max_response_bytes(2 * 1024 * 1024);
//! let client = Client::new(policy, NetworkMode::parse("on")?, "/tmp/opencode/automata-net")?;
//! let answer = client.send(&Request::get("https://docs.example.com/guide"))?;
//! println!("{} bytes at {}", answer.body().len(), answer.body().path().display());
//! ```
//!
//! # What a caller has to supply
//!
//! A [`Policy`] (an allowlist, a method set, caps and a deadline), a
//! [`NetworkMode`], and a directory for artifacts. Everything else has a
//! default: the system resolver, the `reqwest` transport, a null log, a strict
//! address policy and a redactor with no registered values.
//!
//! The artifact directory is per **run**, not per session: the client's body
//! counter starts at zero on every client, so two runs given one directory
//! would write the same names. The caller names the directory after the run id
//! and collects the older ones; `automata run` does, and `docs/providers.md` states
//! the retention rule.
//!
//! # What this crate is not
//!
//! It is not the permission model. `docs/permissions.md` gives an outbound
//! request the action `net.http` and the resource
//! `scheme://host:port/path`, which is [`Target::resource`]; a `Broker` answers
//! whether the caller may make the request at all, and this crate answers what
//! the request may reach once it is made. Two questions, two layers, one
//! resource form - and it never carries the query. `automata-tools::http` hands this
//! crate's [`Target::resource`] to the broker unchanged; there is no second
//! builder of a [`NetworkTarget`].
//!
//! [`NetworkTarget`]: automata_permissions::NetworkTarget
//!
//! It is also not a retry policy. A refusal from here is terminal unless
//! [`NetError::is_retryable`] says otherwise, and the retry that follows one of
//! those belongs to the caller, where it can be bounded and recorded.
//!
//! # The dependency this crate does not have
//!
//! `automata-sandbox` owns [`NetworkMode`]'s vocabulary, and this crate cannot depend
//! on it: the census declares this crate's dependencies and that edge is not one
//! of them. The boundary is therefore the wire form (`off`, `on`,
//! `proxy:HOST:PORT`), which both parse with the same rules, so a mode cannot
//! change meaning by crossing it. See [`NetworkMode::parse`].

#![deny(missing_docs)]

pub mod client;
pub mod error;
pub mod headers;
pub mod ip;
pub mod log;
pub mod mode;
pub mod notify;
pub mod policy;
pub mod request;
pub mod resolve;
pub mod target;
pub mod transport;

pub use client::Client;
pub use error::NetError;
pub use headers::Headers;
pub use ip::{IpClass, IpPolicy};
pub use log::{Log, NullLog};
pub use mode::{NetworkMode, ProxyEndpoint};
pub use policy::{AllowRule, HostPattern, Method, Policy, Scheme};
pub use request::{Artifact, Request, Response, StreamResponse};
pub use resolve::{Resolver, SystemResolver};
pub use target::Target;
pub use transport::{
    PinnedResolver, ReqwestTransport, Route, Transport, TransportResponse, WireRequest,
};
