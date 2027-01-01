//! The wire, behind a seam, with `reqwest` as the only real implementation.
//!
//! Three things are true of the real transport and are worth stating where they
//! are built, because they are the properties a reviewer checks for:
//!
//! - **Redirects are not followed.** `reqwest` is configured with
//!   `redirect::Policy::none()`, so a 3xx is a response and not a continuation.
//!   The client decides whether to follow it, and re-runs the whole policy on
//!   the new target before it does. A client that lets the library follow a
//!   redirect has checked the first hop and none of the others, which is the
//!   bug this crate exists to not have.
//! - **No ambient proxy.** `reqwest` reads `HTTP_PROXY` and friends unless it is
//!   told not to, so a request this client believed was direct could be leaving
//!   through a proxy nobody chose. `no_proxy()` is called for `on`, and an
//!   explicit proxy for `proxy` (which disables the system one as a side
//!   effect). There is no path where the environment decides. The proxy the
//!   mode names is the only one dialled, and its own address is pinned like the
//!   target's, so a `proxy:localhost:PORT` endpoint is reached from the table
//!   and never looked up; both halves are covered by a real proxy listener in
//!   `tests/transport.rs`.
//! - **The addresses dialled are the addresses checked.** One client is built
//!   per request and its resolver answers only from that request's
//!   [`WireRequest::addresses`], so the window between "this name is public" and
//!   "connect to it" holds one request's answer and nobody else's. A shared
//!   client would have to hold a table every request writes to, and `reqwest`
//!   asks its resolver for a name and never for a port, so one request's pin
//!   would overwrite another's.
//!
//! TLS is rustls with the bundled webpki roots, chosen by the manifest's feature
//! set rather than by a call here, and certificate verification is on: there is
//! no switch in this crate that turns it off, so an `insecure` mode cannot be
//! added by passing a flag.

use core::fmt;
use std::collections::HashMap;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use crate::replen_net::error::NetError;
use crate::replen_net::headers::Headers;
use crate::replen_net::mode::{NetworkMode, ProxyEndpoint};
use crate::replen_net::policy::Method;
use crate::replen_net::target::Target;

/// Which route a request was given, recorded so a test can prove the mode was
/// obeyed.
///
/// The real transport is built for one route and cannot disagree with this; a
/// scripted transport reads it and asserts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Straight to the checked address.
    Direct,
    /// Through this proxy.
    Proxy(ProxyEndpoint),
}

impl fmt::Display for Route {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Direct => formatter.write_str("direct"),
            Self::Proxy(endpoint) => write!(formatter, "proxy {endpoint}"),
        }
    }
}

/// One request, as the client hands it to a transport.
#[derive(Clone)]
pub struct WireRequest {
    /// The method.
    pub method: Method,
    /// The target, already checked against the policy.
    pub target: Target,
    /// The headers to send.
    pub headers: Headers,
    /// The body, if any.
    pub body: Option<Vec<u8>>,
    /// The addresses the target was checked against, and the only ones this
    /// request may be dialled at. A transport that resolves the name again is a
    /// transport with an SSRF hole; the real one installs these as its only
    /// resolver answers, for this request and no other.
    pub addresses: Vec<SocketAddr>,
    /// The route the client chose.
    pub route: Route,
    /// What is left of the exchange deadline.
    pub timeout: Duration,
}

impl fmt::Debug for WireRequest {
    /// Renders the request without its credentials.
    ///
    /// A derived `Debug` prints every header value, which is a log line away
    /// from the leak this crate exists to prevent: `tracing::debug!("{request:?}")`
    /// in a daemon would print `Authorization`. The body is a length rather than
    /// its bytes, and the target and headers go through the pattern filter for
    /// the credentials this crate was not told the shape of.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let target = crate::replen_secrets::redact(&self.target.to_string());
        let body = self
            .body
            .as_ref()
            .map(|body| format!("{} bytes", body.len()));
        formatter
            .debug_struct("WireRequest")
            .field("method", &self.method)
            .field("target", &target)
            .field("headers", &self.headers)
            .field("body", &body)
            .field("addresses", &self.addresses)
            .field("route", &self.route)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// A response, with its body still to be read.
///
/// The body is a reader rather than a buffer so the cap is applied while the
/// bytes arrive. A transport that buffered would have to be trusted to have
/// buffered a bounded amount, and no transport can promise that.
pub struct TransportResponse {
    /// The status code.
    pub status: u16,
    /// The response headers.
    pub headers: Headers,
    /// The body.
    pub body: Box<dyn Read + Send>,
}

impl fmt::Debug for TransportResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TransportResponse")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

/// What puts a request on the wire.
pub trait Transport: Send + Sync {
    /// Send one request and return the answer with its body unread.
    ///
    /// # Errors
    ///
    /// [`NetError::Transport`] or [`NetError::Timeout`].
    fn send(&self, request: &WireRequest) -> Result<TransportResponse, NetError>;
}

/// The addresses a name was checked against, and the only answers the real
/// transport can get.
///
/// This is the second half of the SSRF defence. [`crate::replen_net::resolve::Resolver`]
/// checks the answer; this hands that exact answer to `reqwest`, so the
/// transport cannot resolve the name a second time and get a different one. A
/// name with no pin fails to resolve, which fails the request, which is the
/// direction to fail in.
///
/// # Why the key is the host *and* the port
///
/// `reqwest` asks its resolver for a name and never for a port, so a table keyed
/// by the name alone cannot answer for two ports: pinning `two.example.com:8443`
/// erased `two.example.com:443`, and a request to either then dialled whichever
/// was pinned last. Two pins for one host on two ports must coexist, so the key
/// is the pair. A resolver holding both is asked a question it cannot answer -
/// which port? - and refuses rather than guessing: the transport builds one
/// resolver per request, so the ambiguity a shared table would have is a refusal
/// here instead of a request to a port the policy never checked.
#[derive(Debug, Default)]
pub struct PinnedResolver {
    pinned: Mutex<HashMap<(String, u16), Vec<SocketAddr>>>,
}

impl PinnedResolver {
    /// A resolver that has been told nothing and therefore answers nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the addresses `host` was checked against at `port`.
    pub fn pin(&self, host: &str, port: u16, addresses: &[SocketAddr]) {
        let host = host.to_ascii_lowercase();
        // A poisoned lock is a panic in another thread. Refusing to pin fails
        // the next request closed, which is the right direction: an unpinned
        // name cannot be resolved at all.
        if let Ok(mut map) = self.pinned.lock() {
            map.insert((host, port), addresses.to_vec());
        }
    }

    /// The addresses pinned for `host` at `port`, if it was pinned.
    #[must_use]
    pub fn pinned(&self, host: &str, port: u16) -> Option<Vec<SocketAddr>> {
        let host = host.to_ascii_lowercase();
        self.pinned
            .lock()
            .ok()
            .and_then(|map| map.get(&(host, port)).cloned())
    }
}

impl Resolve for PinnedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_ascii_lowercase();
        let answer = match self.pinned.lock() {
            Ok(map) => {
                let mut ports: Vec<u16> = map
                    .keys()
                    .filter(|(pinned, _)| *pinned == host)
                    .map(|(_, port)| *port)
                    .collect();
                ports.sort_unstable();
                match ports.as_slice() {
                    [port] => Ok(map.get(&(host, *port)).cloned().unwrap_or_default()),
                    [] => Err(format!(
                        "`{host}` was not checked before the request was built"
                    )),
                    _ => Err(format!(
                        "`{host}` was checked on more than one port, so no single answer \
                         is the checked one"
                    )),
                }
            }
            Err(_) => Err(format!(
                "`{host}` cannot be resolved: the pin table was poisoned"
            )),
        };
        Box::pin(std::future::ready(match answer {
            Ok(addresses) => Ok(Box::new(addresses.into_iter()) as Addrs),
            Err(message) => Err(message.into()),
        }))
    }
}

/// `reqwest` with rustls, no redirect following and no ambient proxy.
///
/// One client per request, and that is the point rather than an oversight.
/// `reqwest` fixes its resolver when the client is built, so a client shared by
/// every request would need a table every request writes to - and one request's
/// pin could land between another's pin and its connection. Building the client
/// for the one request means the only answers it can get are that request's
/// checked addresses.
pub struct ReqwestTransport {
    mode: NetworkMode,
}

impl ReqwestTransport {
    /// Build the real transport for a mode.
    ///
    /// The client itself is built per request, because its resolver is fixed
    /// when it is built. What is settled here is the mode: `off` has no
    /// transport at all, and the proxy URL is validated once so a malformed one
    /// is refused before any request exists.
    ///
    /// # The validation below is defensive, and unreachable through the parser
    ///
    /// [`ProxyEndpoint::parse`] already refuses an empty host, port 0 and a
    /// non-loopback host, so [`ProxyEndpoint::url`] always builds a URL
    /// `reqwest::Proxy::all` accepts. Deleting this check leaves the suite green
    /// and cannot do otherwise, so no test pins it and none claims to. It stays
    /// because it costs one branch and because a future constructor that does
    /// not go through the parser would otherwise meet the refusal on a request
    /// instead of at construction. It is not the reason a client exists: a
    /// client exists because the mode allowed one.
    ///
    /// # Errors
    ///
    /// [`NetError::NetworkOff`] when asked for a transport in `off` mode (there
    /// is none), and [`NetError::Transport`] when the proxy URL is malformed -
    /// which, through [`ProxyEndpoint::parse`], it never is.
    pub fn new(mode: &NetworkMode) -> Result<Self, NetError> {
        if !mode.allows_requests() {
            return Err(NetError::NetworkOff);
        }
        if let NetworkMode::Proxy(endpoint) = mode {
            reqwest::Proxy::all(endpoint.url()).map_err(|error| NetError::Transport {
                host: String::new(),
                message: error.to_string(),
            })?;
        }
        Ok(Self { mode: mode.clone() })
    }

    /// The client for one request, pinned to the addresses it was checked
    /// against.
    ///
    /// The two mode arms are the wiring a green suite cannot see: `no_proxy()`
    /// and `proxy()` decide whether an operator's proxy is obeyed or bypassed,
    /// and both are driven against a real listener in `tests/transport.rs`.
    fn client(&self, request: &WireRequest) -> Result<reqwest::blocking::Client, NetError> {
        let pins = Arc::new(PinnedResolver::new());
        pins.pin(
            request.target.host(),
            request.target.port(),
            &request.addresses,
        );
        if let NetworkMode::Proxy(endpoint) = &self.mode {
            // The proxy is dialled by this transport, so its own address is
            // pinned as well; it is loopback by construction and needs no
            // lookup. This pin is what makes a `proxy:HOST:PORT` mode with a
            // *name* work: `reqwest` asks this resolver for the proxy host, and
            // an unpinned name fails to resolve. The proxy test in
            // `tests/transport.rs` reddens when this line is deleted.
            pins.pin(endpoint.host(), endpoint.port(), &endpoint.addresses());
        }
        let builder = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            // Belt and braces, not a load-bearing line: with `Policy::none()`
            // `reqwest` never follows a redirect, and it only synthesises a
            // `Referer` when it does. This client builds each hop's headers
            // itself, so nothing a `Referer` would carry is sent either way.
            // It stays because it states the intent at the builder; no test can
            // pin it, and none tries.
            .referer(false)
            .dns_resolver(pins);
        let builder = match &self.mode {
            NetworkMode::Off => return Err(NetError::NetworkOff),
            NetworkMode::On => builder.no_proxy(),
            NetworkMode::Proxy(endpoint) => {
                let proxy =
                    reqwest::Proxy::all(endpoint.url()).map_err(|error| NetError::Transport {
                        host: String::new(),
                        message: error.to_string(),
                    })?;
                builder.proxy(proxy)
            }
        };
        builder.build().map_err(|error| NetError::Transport {
            host: String::new(),
            message: error.to_string(),
        })
    }
}

/// How long one body read may wait for bytes before the exchange is treated
/// as stalled. An SSE keepalive or any content frame resets the wait.
const IDLE_READ_TIMEOUT: Duration = Duration::from_secs(90);

/// A blocking reader with a per-read idle deadline.
///
/// `reqwest`'s blocking client has no per-read timeout in the pinned version,
/// and the exchange deadline covers the whole response, so a silently dead
/// LLM socket would otherwise hang until the run's wall clock. A worker thread
/// owns the original reader and forwards chunks; the caller waits at most
/// `IDLE_READ_TIMEOUT` for each chunk and receives a `TimedOut` error that the
/// streaming layer maps to `net.timeout` and the agent retry policy.
struct IdleReader {
    receiver: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    pending: Vec<u8>,
    offset: usize,
    timeout: Duration,
}

impl IdleReader {
    fn new(mut inner: Box<dyn Read + Send>, timeout: Duration) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name(String::from("replen-net-body-reader"))
            .spawn(move || {
                let mut buffer = vec![0_u8; 16 * 1024];
                loop {
                    match inner.read(&mut buffer) {
                        Ok(0) => {
                            let _ = sender.send(Ok(Vec::new()));
                            break;
                        }
                        Ok(count) => {
                            if sender.send(Ok(buffer[..count].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = sender.send(Err(error));
                            break;
                        }
                    }
                }
            });
        Self {
            receiver,
            pending: Vec::new(),
            offset: 0,
            timeout,
        }
    }
}

impl Read for IdleReader {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        while self.offset >= self.pending.len() {
            match self.receiver.recv_timeout(self.timeout) {
                Ok(Ok(chunk)) if chunk.is_empty() => return Ok(0),
                Ok(Ok(chunk)) => {
                    self.pending = chunk;
                    self.offset = 0;
                }
                Ok(Err(error)) => return Err(error),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "the response body was idle past its read deadline",
                    ));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the response body reader stopped",
                    ));
                }
            }
        }
        let available = &self.pending[self.offset..];
        let count = available.len().min(output.len());
        output[..count].copy_from_slice(&available[..count]);
        self.offset += count;
        Ok(count)
    }
}
impl Transport for ReqwestTransport {
    fn send(&self, request: &WireRequest) -> Result<TransportResponse, NetError> {
        let client = self.client(request)?;
        let mut builder = client
            .request(to_reqwest(request.method), request.target.url().clone())
            .timeout(request.timeout);
        for (name, value) in request.headers.iter() {
            builder = builder.header(name, value);
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }
        let response = builder.send().map_err(|error| classify(&error, request))?;
        let status = response.status().as_u16();
        let mut headers = Headers::new();
        for (name, value) in response.headers() {
            if let Ok(text) = value.to_str() {
                // A server's invalid field is dropped rather than failing the
                // response: the rest of the answer is still usable, and the
                // client has no caller input to report here. A refused
                // *request* header is counted and logged by `Request` and
                // `Client`.
                let _ = headers.insert(name.as_str(), text);
            }
        }
        Ok(TransportResponse {
            status,
            headers,
            body: Box::new(IdleReader::new(Box::new(response), IDLE_READ_TIMEOUT)),
        })
    }
}

/// The `reqwest` method for one of ours.
const fn to_reqwest(method: Method) -> reqwest::Method {
    match method {
        Method::Get => reqwest::Method::GET,
        Method::Head => reqwest::Method::HEAD,
        Method::Post => reqwest::Method::POST,
        Method::Put => reqwest::Method::PUT,
        Method::Patch => reqwest::Method::PATCH,
        Method::Delete => reqwest::Method::DELETE,
    }
}

/// Classify a `reqwest` failure.
///
/// A DNS failure never appears here: the only resolver this transport has is
/// [`PinnedResolver`], which answers from a table and does no I/O, so a name
/// that could not be resolved was already refused by
/// [`crate::replen_net::resolve::Resolver`] and carries `net.dns_failed`. What is left is a
/// deadline and a connection that failed.
fn classify(error: &reqwest::Error, request: &WireRequest) -> NetError {
    if error.is_timeout() {
        return NetError::Timeout {
            host: request.target.host().to_owned(),
            limit_ms: u64::try_from(request.timeout.as_millis()).unwrap_or(u64::MAX),
        };
    }
    NetError::Transport {
        host: request.target.host().to_owned(),
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::PinnedResolver;
    use reqwest::dns::{Name, Resolve};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::str::FromStr;
    use std::task::{Context, Poll, Waker};

    /// One poll of the resolver's future, without a runtime.
    fn answer(pins: &PinnedResolver, host: &str) -> Result<Vec<SocketAddr>, String> {
        let Ok(name) = Name::from_str(host) else {
            return Err("the test's own name is not a DNS name".to_owned());
        };
        let mut future = pins.resolve(name);
        let mut context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut context) {
            Poll::Ready(Ok(addresses)) => Ok(addresses.collect()),
            Poll::Ready(Err(error)) => Err(error.to_string()),
            Poll::Pending => Err("the resolver did not answer".to_owned()),
        }
    }

    fn address(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), port)
    }

    #[test]
    fn a_name_is_resolved_only_from_what_was_pinned() {
        let pins = PinnedResolver::new();
        let checked = address(443);
        pins.pin("docs.example.com", 443, &[checked]);
        assert_eq!(answer(&pins, "docs.example.com").ok(), Some(vec![checked]));
        // A name nobody pinned cannot be resolved at all. This is the property
        // that closes the rebinding window: the transport has no second
        // opinion available to it.
        assert!(
            answer(&pins, "rebind.example.com").is_err(),
            "an unpinned name must not resolve"
        );
    }

    #[test]
    fn a_pin_is_lowercased() {
        let pins = PinnedResolver::new();
        let checked = address(443);
        pins.pin("Docs.Example.COM", 443, &[checked]);
        assert_eq!(answer(&pins, "docs.example.com").ok(), Some(vec![checked]));
    }

    #[test]
    fn two_pins_for_one_host_on_two_ports_coexist() {
        // The key is the host and the port. Keyed by the host alone, the second
        // pin erased the first, and a request to either port dialled whichever
        // was pinned last.
        let pins = PinnedResolver::new();
        let first = address(443);
        let second = address(8443);
        pins.pin("two.example.com", 443, &[first]);
        pins.pin("two.example.com", 8443, &[second]);
        assert_eq!(pins.pinned("two.example.com", 443), Some(vec![first]));
        assert_eq!(pins.pinned("two.example.com", 8443), Some(vec![second]));
        // A resolver holding both is asked for the name and never for the port,
        // so it cannot answer without guessing at one. It refuses instead, and
        // the real transport never has to ask: it builds one resolver per
        // request, pinned with that request's one target.
        assert!(
            answer(&pins, "two.example.com").is_err(),
            "a name pinned on two ports must not answer for either"
        );
    }
}
