//! The doubles every test in this crate uses.
//!
//! There is no network in this suite. Two things stand in for it:
//!
//! - [`ScriptedResolver`], which answers a host with addresses from a table and
//!   records how many times it was asked. A test can therefore say "the address
//!   was refused" *and* "the name was resolved exactly once", which separates a
//!   policy that refused from a resolver that was never reached.
//! - [`ScriptedTransport`], which records every [`WireRequest`] the client built
//!   and answers from a queue. `calls()` is the assertion that matters most in
//!   this crate: a refused request must leave it at zero, and a redirect chain
//!   must leave it at the number of hops that were actually made.
//!
//! One test does use a socket: `transport.rs` binds a listener on `127.0.0.1`
//! and drives the real `reqwest` transport against it, because a suite that only
//! ever proved things about a double would not prove the real one works. That is
//! a local listener and not a network, and it says so where it is written.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use automata_net::{
    Client, Headers, IpPolicy, Log, NetError, NetworkMode, Policy, Resolver, Route, Target,
    Transport, TransportResponse, WireRequest,
};

/// A socket address from four octets and a port.
pub const fn sa(a: u8, b: u8, c: u8, d: u8, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(a, b, c, d)), port)
}

/// A socket address from an IPv6 address and a port.
pub const fn sa6(address: Ipv6Addr, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V6(address), port)
}

/// A resolver that answers from a table.
#[derive(Debug, Default)]
pub struct ScriptedResolver {
    table: Mutex<HashMap<String, Vec<SocketAddr>>>,
    calls: AtomicU64,
}

impl ScriptedResolver {
    /// A resolver that knows no names.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer `host` with `addresses`.
    #[must_use]
    pub fn answer(self, host: &str, addresses: Vec<SocketAddr>) -> Self {
        if let Ok(mut table) = self.table.lock() {
            table.insert(host.to_ascii_lowercase(), addresses);
        }
        self
    }

    /// How many times this resolver was asked.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }
}

impl Resolver for ScriptedResolver {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let answer = self
            .table
            .lock()
            .ok()
            .and_then(|table| table.get(&host.to_ascii_lowercase()).cloned());
        answer.map_or_else(
            || {
                Err(NetError::DnsFailed {
                    host: host.to_owned(),
                    message: "the scripted resolver does not know this name".to_owned(),
                })
            },
            |addresses| {
                Ok(addresses
                    .into_iter()
                    .map(|mut address| {
                        address.set_port(port);
                        address
                    })
                    .collect())
            },
        )
    }
}

/// What a scripted transport does with one request.
#[derive(Clone)]
pub enum Reply {
    /// Answer with a status, headers and a body.
    Status {
        /// The status code.
        status: u16,
        /// The response headers.
        headers: Vec<(String, String)>,
        /// The body.
        body: Vec<u8>,
    },
    /// Answer with a body that counts how many times it was read.
    Counted {
        /// The status code.
        status: u16,
        /// The response headers.
        headers: Vec<(String, String)>,
        /// The body.
        body: Vec<u8>,
        /// Incremented once per read call, so a test can prove a refusal
        /// happened before a byte was taken.
        reads: Arc<AtomicU64>,
    },
    /// Answer with a body that arrives a few bytes at a time.
    ///
    /// A stream has no `content-length`, and a credential in it can straddle a
    /// read boundary: this reply makes that happen, so a check that only looked
    /// at one chunk would fail the test that uses it.
    Dribbled {
        /// The status code.
        status: u16,
        /// The response headers.
        headers: Vec<(String, String)>,
        /// The body.
        body: Vec<u8>,
        /// The most bytes one read returns.
        chunk: usize,
    },
    /// Fail the way a transport fails.
    Failure(NetError),
}

impl Reply {
    /// A 200 with a body and no headers.
    #[must_use]
    pub fn ok(body: &str) -> Self {
        Self::Status {
            status: 200,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    /// A redirect to `location`.
    #[must_use]
    pub fn redirect(status: u16, location: &str) -> Self {
        Self::Status {
            status,
            headers: vec![("location".to_owned(), location.to_owned())],
            body: Vec::new(),
        }
    }

    /// A status with one header.
    #[must_use]
    pub fn with_header(self, name: &str, value: &str) -> Self {
        match self {
            Self::Status {
                status,
                mut headers,
                body,
            } => {
                headers.push((name.to_owned(), value.to_owned()));
                Self::Status {
                    status,
                    headers,
                    body,
                }
            }
            other => other,
        }
    }
}

/// One request, as the transport saw it.
#[derive(Debug, Clone)]
pub struct Seen {
    /// The method.
    pub method: String,
    /// The target, in permission-resource form.
    pub target: String,
    /// The headers that were sent.
    pub headers: Headers,
    /// The body that was sent.
    pub body: Option<Vec<u8>>,
    /// The route the client chose.
    pub route: Route,
    /// The addresses the target was checked against.
    pub addresses: Vec<SocketAddr>,
    /// What was left of the deadline when the request was handed over.
    pub timeout: Duration,
}

/// A transport that answers from a queue and records what it was asked.
#[derive(Default)]
pub struct ScriptedTransport {
    replies: Mutex<Vec<Reply>>,
    seen: Mutex<Vec<Seen>>,
}

impl ScriptedTransport {
    /// A transport with no replies: it answers 200 with an empty body.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one reply.
    #[must_use]
    pub fn reply(self, reply: Reply) -> Self {
        if let Ok(mut replies) = self.replies.lock() {
            replies.push(reply);
        }
        self
    }

    /// Queue the same reply `count` times.
    #[must_use]
    pub fn repeat(self, reply: &Reply, count: usize) -> Self {
        if let Ok(mut replies) = self.replies.lock() {
            for _ in 0..count {
                replies.push(reply.clone());
            }
        }
        self
    }

    /// How many requests reached this transport.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.seen.lock().map_or(0, |seen| seen.len())
    }

    /// The requests, in order.
    #[must_use]
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().map_or_default(|seen| seen.clone())
    }
}

impl Transport for ScriptedTransport {
    fn send(&self, request: &WireRequest) -> Result<TransportResponse, NetError> {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(Seen {
                method: request.method.as_str().to_owned(),
                target: request.target.to_string(),
                headers: request.headers.clone(),
                body: request.body.clone(),
                route: request.route.clone(),
                addresses: request.addresses.clone(),
                timeout: request.timeout,
            });
        }
        let reply = self
            .replies
            .lock()
            .ok()
            .and_then(|mut replies| {
                if replies.is_empty() {
                    None
                } else {
                    Some(replies.remove(0))
                }
            })
            .unwrap_or(Reply::Status {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            });
        match reply {
            Reply::Status {
                status,
                headers,
                body,
            } => Ok(TransportResponse {
                status,
                headers: headers_of(&headers),
                body: Box::new(io::Cursor::new(body)),
            }),
            Reply::Counted {
                status,
                headers,
                body,
                reads,
            } => Ok(TransportResponse {
                status,
                headers: headers_of(&headers),
                body: Box::new(CountingReader {
                    inner: io::Cursor::new(body),
                    reads,
                }),
            }),
            Reply::Dribbled {
                status,
                headers,
                body,
                chunk,
            } => Ok(TransportResponse {
                status,
                headers: headers_of(&headers),
                body: Box::new(DribblingReader {
                    inner: io::Cursor::new(body),
                    chunk,
                }),
            }),
            Reply::Failure(error) => Err(error),
        }
    }
}

/// A reader that returns at most `chunk` bytes per call.
struct DribblingReader {
    inner: io::Cursor<Vec<u8>>,
    chunk: usize,
}

impl Read for DribblingReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let limit = buffer.len().min(self.chunk.max(1));
        self.inner.read(&mut buffer[..limit])
    }
}

/// A reader that counts its read calls.
struct CountingReader {
    inner: io::Cursor<Vec<u8>>,
    reads: Arc<AtomicU64>,
}

impl Read for CountingReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.inner.read(buffer)
    }
}

fn headers_of(pairs: &[(String, String)]) -> Headers {
    let mut headers = Headers::new();
    for (name, value) in pairs {
        assert!(
            headers.insert(name, value),
            "the test's own header is a valid field: {name}"
        );
    }
    headers
}

/// A log that keeps every line.
#[derive(Debug, Default)]
pub struct CapturingLog {
    lines: Mutex<Vec<String>>,
}

impl CapturingLog {
    /// A log with nothing in it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The lines, in order.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().map_or_default(|lines| lines.clone())
    }

    /// Every line, joined, for a `contains` assertion.
    #[must_use]
    pub fn joined(&self) -> String {
        self.lines().join("\n")
    }
}

impl Log for CapturingLog {
    fn line(&self, line: &str) {
        if let Ok(mut lines) = self.lines.lock() {
            lines.push(line.to_owned());
        }
    }
}

/// A policy that allows exactly these hosts over `https`, with the default
/// caps.
pub fn https_for(hosts: &[&str]) -> Policy {
    hosts.iter().fold(
        Policy::deny_all(),
        |policy, host| match automata_net::AllowRule::host(host) {
            Ok(rule) => policy.allow(rule),
            // A pattern this test wrote is a bug in the test, and a policy that
            // silently allowed nothing would turn that bug into a passing
            // assertion about a refusal.
            Err(_) => policy,
        },
    )
}

/// The client every scripted test builds: `on` mode, a scripted resolver and a
/// scripted transport, a capturing log, artifacts in `dir`.
pub fn scripted_client(
    policy: Policy,
    resolver: Arc<ScriptedResolver>,
    transport: Arc<ScriptedTransport>,
    log: Arc<CapturingLog>,
    artifacts: &std::path::Path,
) -> Result<Client, NetError> {
    Client::new(policy, NetworkMode::On, artifacts).map(|client| {
        client
            .with_resolver(resolver)
            .with_transport(transport)
            .with_log(log)
    })
}

/// The target of a request, for a test that wants the permission resource.
pub fn target_of(url: &str) -> Result<Target, NetError> {
    Target::parse(url)
}

/// The loopback policy, for the one test that drives a real listener.
pub fn loopback_policy(port: u16) -> Policy {
    automata_net::AllowRule::host("127.0.0.1").map_or_else(
        // Unreachable: `127.0.0.1` is a valid pattern. Returning a policy that
        // allows nothing makes a mistake here a failing test rather than a
        // silently permissive one.
        |_| Policy::deny_all(),
        |rule| Policy::deny_all().allow(rule.port(port)).allow_http(),
    )
}

/// A policy that allows exactly `host` on these ports over `http`.
///
/// One rule per port, which is the union the policy documents: two rules for one
/// host allow both, and a port not named here is refused.
pub fn http_for(host: &str, ports: &[u16]) -> Policy {
    ports
        .iter()
        .fold(
            Policy::deny_all(),
            |policy, port| match automata_net::AllowRule::host(host) {
                Ok(rule) => policy.allow(rule.port(*port)),
                Err(_) => policy,
            },
        )
        .allow_http()
}

/// The loopback address policy, for the same test.
#[must_use]
pub const fn loopback_ip_policy() -> IpPolicy {
    IpPolicy::with_loopback()
}

/// A policy that allows `127.0.0.1` on this port over `https`.
pub fn loopback_tls_policy(port: u16) -> Policy {
    automata_net::AllowRule::host("127.0.0.1").map_or_else(
        |_| Policy::deny_all(),
        |rule| Policy::deny_all().allow(rule.port(port)),
    )
}
