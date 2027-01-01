//! The client: one exchange, checked at every hop, bounded end to end.
//!
//! # The shape of one call
//!
//! ```text
//! Request
//!   |  mode is off?            -> NetError::NetworkOff, nothing resolved
//!   |  body within the cap?    -> NetError::RequestTooLarge
//!   v
//! Target::parse                 scheme, userinfo, fragment, IPv6 literal
//!   |
//! Policy::permits               method, scheme, host, port, path
//!   |
//! Resolver::resolve             the answer, not the name
//!   |
//! IpPolicy::check               every address, denied by class
//!   |
//! WireRequest.addresses         the only addresses the transport may dial
//!   |
//! Transport::send               one hop, deadline-bounded
//!   |
//! 3xx? -> Location -> Target::parse -> the whole list again, from the top
//!   |
//! body -> filtered and capped while it arrives -> artifact
//! ```
//!
//! # Four properties, and where each one is kept
//!
//! 1. **SSRF is refused before the request leaves.** The address check runs on
//!    the resolver's answer, before the transport is called, and every address a
//!    name answers with is checked: one denied address refuses the name. The
//!    checked addresses then travel with the request and become the transport's
//!    only resolver answers for that request, so the window between "checked"
//!    and "dialled" is closed rather than narrowed, and no other request can
//!    change what this one dials.
//! 2. **A redirect is a new request.** `reqwest` is told not to follow one, and
//!    the loop above re-runs the entire list - parse, policy, resolve, address
//!    check, hand over - on the new target. A chain that ends at
//!    `169.254.169.254` is refused at the hop that names it, with the transport
//!    called once. The headers that describe the connection - `Host`,
//!    `Content-Length`, `Transfer-Encoding`, `Forwarded`, the `X-Forwarded-*`
//!    family and `X-Real-IP` - are the client's to write, so a caller's copies
//!    are dropped before the first hop: a redirect cannot carry a `Host` or a
//!    forwarding header naming an authority the policy never checked, and a
//!    stale `Content-Length` cannot describe a body the client capped or
//!    replaced.
//! 3. **A secret reaches no log, no error, no redirect target and no
//!    artifact.** Headers that carry one are dropped when a redirect changes
//!    the origin, every log line is built through
//!    [`crate::replen_net::headers::Headers::describe`], every refusal leaving this type is
//!    passed through every [`Redactor`] the call carries, and a body carrying a
//!    value registered with one of those filters is refused before a file is
//!    created: see [`Client::send`], which names the two filters, and
//!    [`NetError::BodyCarriesCredential`].
//! 4. **A timeout is a deadline.** It is taken once, at the start of the
//!    exchange, covers every redirect, and is what the transport is given for
//!    the hop. Nothing here retries: a retry is the caller's decision, bounded
//!    there, and a client that retried a policy refusal would be a retry storm
//!    that can never succeed.

use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::replen_secrets::{Redactor, Secret};

use crate::replen_net::error::NetError;
use crate::replen_net::headers::Headers;
use crate::replen_net::ip::IpPolicy;
use crate::replen_net::log::{Log, NullLog};
use crate::replen_net::mode::NetworkMode;
use crate::replen_net::policy::{Method, Policy};
use crate::replen_net::request::{Artifact, Request, Response, StreamResponse};
use crate::replen_net::resolve::{Resolver, SystemResolver};
use crate::replen_net::target::Target;
use crate::replen_net::transport::{ReqwestTransport, Route, Transport, WireRequest};

/// The chunk a response body is read in.
///
/// 8 KiB is one page: the cap is checked once per chunk, and a chunk larger than
/// a page buys nothing when the destination is a file.
const CHUNK: usize = 8 * 1024;

/// The statuses that mean "look somewhere else".
const REDIRECTS: [u16; 5] = [301, 302, 303, 307, 308];

/// The pinned artifact directory and the counter that names bodies inside it.
///
/// Shared with a streaming reader so it can write the finished body after
/// the client has returned its response.
struct Artifacts {
    /// Where a frame spells a body: the caller's directory, for reports.
    path: PathBuf,
    /// The same directory, held open so a body file is created through its
    /// inode rather than through a name a cell can swap.
    directory: File,
    sequence: AtomicU64,
}

impl Artifacts {
    /// Allocate the next `body-N.bin` name without creating it.
    fn next(&self) -> (u64, PathBuf) {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        (sequence, self.path.join(format!("body-{sequence}.bin")))
    }

    /// Create `body-N.bin` through the pinned directory and write `body`.
    ///
    /// The rule is `replen_kernel`'s session-file rule, applied at the one name
    /// this crate writes: the entry is unlinked first, which drops a symlink,
    /// a hardlink, a FIFO or a plain file a previous run left and never the
    /// target it names; the create is `O_CREAT | O_EXCL | O_NOFOLLOW` through
    /// `/proc/self/fd/<directory>`, so the inode is this client's even if the
    /// directory has been renamed or replaced since the pin; and a directory at
    /// the name is refused because unlinking one is not a drop.
    ///
    /// `write` rather than `fs::write` is the point: `fs::write` resolves the
    /// name, and a symlink planted at `body-0.bin` in a cell-writable session
    /// directory had the client append a provider's SSE to the target.
    fn write_body(&self, sequence: u64, body: &[u8]) -> Result<PathBuf, NetError> {
        let path = self.path.join(format!("body-{sequence}.bin"));
        let anchored = anchored(&self.directory, &format!("body-{sequence}.bin"));
        match std::fs::remove_file(&anchored) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(NetError::Artifact {
                    path,
                    message: format!("cannot clear the body name: {error}"),
                });
            }
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(&anchored)
            .map_err(|error| NetError::Artifact {
                path: path.clone(),
                message: format!("cannot create the body artifact: {error}"),
            })?;
        file.write_all(body).map_err(|error| NetError::Artifact {
            path: path.clone(),
            message: error.to_string(),
        })?;
        Ok(path)
    }
}

/// One HTTP surface with a host policy, SSRF protection and redaction.
pub struct Client {
    mode: NetworkMode,
    policy: Policy,
    ip: IpPolicy,
    resolver: Arc<dyn Resolver>,
    transport: Option<Arc<dyn Transport>>,
    log: Arc<dyn Log>,
    redactor: Arc<Redactor>,
    artifacts: Arc<Artifacts>,
}

impl Client {
    /// Build a client for one mode.
    ///
    /// `artifacts` is where response bodies are written. It is required rather
    /// than defaulted, because the alternative - handing the body back as a
    /// value - is the failure this crate is written against.
    ///
    /// It is **one run's** directory, not a session's: the body counter starts
    /// at zero on every client, so a second client given the same directory
    /// writes over the first one's names. The caller names the directory after
    /// the run id and collects the older ones; `replen run` does, and
    /// `docs/providers.md` states the rule.
    ///
    /// The directory is opened and the descriptor is kept: every body is
    /// created through `/proc/self/fd/<fd>`, so the name cannot be re-aimed
    /// between the pin and the write. A plain path is opened with
    /// `O_DIRECTORY | O_NOFOLLOW`, so a symlink at the final component is
    /// refused here rather than followed. The one exception is a path that
    /// re-enters a descriptor and nothing else - exactly
    /// `/proc/self/fd/<digits>`, checked component by component, not as a
    /// string prefix, so `/proc/self/fd/../etc` is a plain path like any
    /// other. That single path is a symlink by construction and is the
    /// caller's pin: it is the shape `replen-cli` passes, after the session walk
    /// has already refused a planted link at `http/`. What this crate owns is
    /// the name inside the directory, and `Client::write_body` applies the
    /// session-file rule to it.
    ///
    /// # Errors
    ///
    /// [`NetError::Artifact`] when the directory cannot be created or opened,
    /// and whatever [`ReqwestTransport::new`] refuses. In `off` mode no
    /// transport is built at all, so nothing that could dial exists.
    pub fn new(
        policy: Policy,
        mode: NetworkMode,
        artifacts: impl Into<PathBuf>,
    ) -> Result<Self, NetError> {
        let artifacts = artifacts.into();
        std::fs::create_dir_all(&artifacts).map_err(|error| NetError::Artifact {
            path: artifacts.clone(),
            message: error.to_string(),
        })?;
        let mut flags = nix::libc::O_DIRECTORY | nix::libc::O_CLOEXEC;
        if !caller_pinned(&artifacts) {
            // A plain path is a name a caller can be handed after a cell
            // planted a link at it. A descriptor re-entry is already the pin.
            flags |= nix::libc::O_NOFOLLOW;
        }
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(&artifacts)
            .map_err(|error| NetError::Artifact {
                path: artifacts.clone(),
                message: error.to_string(),
            })?;
        let transport = if mode.allows_requests() {
            let transport = ReqwestTransport::new(&mode)?;
            Some(Arc::new(transport) as Arc<dyn Transport>)
        } else {
            None
        };
        Ok(Self {
            mode,
            policy,
            ip: IpPolicy::strict(),
            resolver: Arc::new(SystemResolver),
            transport,
            log: Arc::new(NullLog),
            redactor: Arc::new(Redactor::new()),
            artifacts: Arc::new(Artifacts {
                path: artifacts,
                directory,
                sequence: AtomicU64::new(0),
            }),
        })
    }

    /// Replace the transport.
    ///
    /// For tests, which script one, and for a caller that has its own. The
    /// address check still runs before the transport is called, and the checked
    /// addresses are handed over in [`WireRequest::addresses`] - but a
    /// replacement transport is **trusted** to dial them. One that ignores them
    /// and resolves the name itself bypasses the pin entirely: the check has
    /// then been made against an answer nothing connects to. A transport used
    /// outside a test has to resolve from the addresses it is given.
    #[must_use]
    pub fn with_transport<T: Transport + 'static>(mut self, transport: Arc<T>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Replace the transport with an already-erased shared transport.
    #[must_use]
    pub fn with_shared_transport(mut self, transport: Arc<dyn Transport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Replace the resolver.
    #[must_use]
    pub fn with_resolver<T: Resolver + 'static>(mut self, resolver: Arc<T>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Replace the DNS resolver with an already-erased shared resolver.
    #[must_use]
    pub fn with_shared_resolver(mut self, resolver: Arc<dyn Resolver>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Record request lines here.
    #[must_use]
    pub fn with_log<T: Log + 'static>(mut self, log: Arc<T>) -> Self {
        self.log = log;
        self
    }

    /// Register a credential for redaction.
    ///
    /// The pattern filter in `replen-secrets` catches the shapes it knows. A value
    /// this process resolved has a known shape, and registering it is what
    /// catches it in a place no pattern anticipated - a transport's error
    /// message quoting the request, say.
    #[must_use]
    pub fn with_credential(mut self, secret: &Secret) -> Self {
        self.redactor = Arc::new(self.redactor.with_registered(secret));
        self
    }

    /// Replace the address policy.
    ///
    /// The only relaxation available is loopback, for a listener on this
    /// machine. See [`IpPolicy`] for why nothing else moves.
    #[must_use]
    pub const fn with_ip_policy(mut self, ip: IpPolicy) -> Self {
        self.ip = ip;
        self
    }

    /// Replace the exchange deadline.
    ///
    /// The policy's default is 30 seconds, which is shorter than a reasoning
    /// model's first response when tools and large instructions are in the
    /// request. Callers with a configured provider timeout set it here.
    #[must_use]
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.policy = self.policy.with_deadline(deadline);
        self
    }

    /// The mode this client was built for.
    #[must_use]
    pub const fn mode(&self) -> &NetworkMode {
        &self.mode
    }

    /// The policy this client was built with.
    #[must_use]
    pub const fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Send one request and put the body in an artifact.
    ///
    /// This call carries the client's own [`Redactor`]: that filter builds the
    /// request line, redacts the refusal, and is the one that looks for a
    /// registered value in the body before a file is created for it.
    ///
    /// # Errors
    ///
    /// Every refusal in [`NetError`], already redacted. A body carrying a value
    /// registered with the client is [`NetError::BodyCarriesCredential`], and
    /// that refusal leaves no artifact: no file is created, not even an empty
    /// one.
    pub fn send(&self, request: &Request) -> Result<Response, NetError> {
        self.exchange(request, None)
            .map_err(|error| error.redacted(&self.redactor))
    }

    /// Send one request with a second [`Redactor`] joined to the client's own.
    ///
    /// A surface that keeps its own registry - `crate::replen_tools::http::Http` is the
    /// one that does - would otherwise carry two disjoint filters: a value
    /// registered at the surface would guard the answer's headers and nothing
    /// the client writes. Handing the surface's filter to this call makes one
    /// registration guard both seams. The client's own filter still runs, so a
    /// value registered with [`Client::with_credential`] keeps guarding the
    /// writer and the refusals of a call that also passes a filter.
    ///
    /// Both filters are consulted for a registered value in the body before the
    /// artifact is created, and a refusal is rendered through both. `redactor`
    /// is borrowed rather than cloned, because `replen-secrets` refuses to clone a
    /// registered value.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Client::send`], already redacted by both filters.
    pub fn send_with(&self, request: &Request, redactor: &Redactor) -> Result<Response, NetError> {
        self.exchange(request, Some(redactor))
            .map_err(|error| error.redacted(&self.redactor).redacted(redactor))
    }

    /// Send one request and stream the response body as it arrives.
    ///
    /// Unlike [`Client::send`], this returns before the body is complete. The
    /// reader still enforces the response cap and the registered-credential
    /// check; it buffers the body for the artifact and holds back enough bytes
    /// that a credential split across a read boundary is never emitted even in
    /// part. The filtered body is written to `body-N.bin` at EOF.
    ///
    /// # Errors
    ///
    /// The same pre-body refusals as [`Client::send`]. A refusal found while
    /// reading the body is returned by the reader as an [`std::io::Error`]
    /// whose inner error is the typed [`NetError`].
    pub fn send_streaming(&self, request: &Request) -> Result<StreamResponse, NetError> {
        self.open(request)
            .and_then(|opened| self.finish_stream(&opened.target, opened.method, opened.answer))
            .map_err(|error| error.redacted(&self.redactor))
    }

    /// The exchange, before the refusal is redacted.
    fn exchange(&self, request: &Request, extra: Option<&Redactor>) -> Result<Response, NetError> {
        let opened = self.open(request)?;
        self.finish(&opened.target, opened.method, opened.answer, extra)
    }

    /// Send the request through every redirect hop and return the final answer
    /// with its body still unread.
    fn open(&self, request: &Request) -> Result<Opened, NetError> {
        if !self.mode.allows_requests() {
            return Err(NetError::NetworkOff);
        }
        let Some(transport) = self.transport.as_ref() else {
            // Unreachable through `new`, which builds a transport whenever the
            // mode allows one, but the field is optional so the compiler cannot
            // know that. Failing closed costs one branch.
            return Err(NetError::NetworkOff);
        };
        self.check_request_size(request)?;
        let started = Instant::now();
        let deadline = started.checked_add(self.policy.deadline());
        let limit_ms = u64::try_from(self.policy.deadline().as_millis()).unwrap_or(u64::MAX);

        let mut method = request.method();
        let mut body = request.body_bytes().map(<[u8]>::to_vec);
        let mut headers = request.headers().clone();
        // The request headers the client writes itself are not the caller's to
        // choose: `reqwest` derives `Host` from the checked target and
        // `Content-Length` from the capped body, and a caller's copy would
        // describe a request nobody checked. Dropping them once, before the
        // first hop, is what makes the redirect path carry none of them too.
        if request.refused_headers() > 0 {
            self.log.line(&format!(
                "dropped {} caller request header(s) that were not valid fields",
                request.refused_headers()
            ));
        }
        let dropped = headers.strip_reserved();
        if dropped > 0 {
            self.log.line(&format!(
                "dropped {dropped} caller request header(s) the client writes itself"
            ));
        }
        let mut vetted = self.vet(&Target::parse(request.url())?, method)?;
        let mut hops = 0usize;

        loop {
            let remaining = deadline.map_or_else(
                || self.policy.deadline(),
                |at| at.saturating_duration_since(Instant::now()),
            );
            if remaining.is_zero() {
                return Err(NetError::Timeout {
                    host: vetted.target.host().to_owned(),
                    limit_ms,
                });
            }
            self.log
                .line(&self.describe(method, &vetted.target, &headers));
            let wire = WireRequest {
                method,
                target: vetted.target.clone(),
                headers: headers.clone(),
                body: body.clone(),
                addresses: vetted.addresses.clone(),
                route: self.route(),
                timeout: remaining,
            };
            let answer = transport.send(&wire)?;
            if !REDIRECTS.contains(&answer.status) {
                return Ok(Opened {
                    target: vetted.target,
                    method,
                    answer,
                });
            }

            hops += 1;
            if hops > self.policy.max_redirects() {
                return Err(NetError::TooManyRedirects {
                    limit: self.policy.max_redirects(),
                });
            }
            let Some(location) = answer.headers.get("location") else {
                return Err(NetError::RedirectWithoutLocation {
                    status: answer.status,
                    host: vetted.target.host().to_owned(),
                });
            };
            let next = vetted.target.join(location)?;
            // The method a redirect leaves us with, before the new target is
            // checked: 303 means "read this instead", and a 301 or 302 after a
            // POST is the same in practice.
            let (next_method, next_body) = match answer.status {
                303 if method != Method::Head => (Method::Get, None),
                301 | 302 if method == Method::Post => (Method::Get, None),
                _ => (method, body.clone()),
            };
            let next_vetted = self.vet(&next, next_method)?;
            if !vetted.target.same_origin(&next_vetted.target) {
                let dropped = headers.strip_sensitive();
                if dropped > 0 {
                    let line = format!(
                        "dropped {dropped} credential header(s): the redirect leaves {}",
                        vetted.target
                    );
                    self.log.line(&self.redactor.redact(&line));
                }
            }
            method = next_method;
            body = next_body;
            vetted = next_vetted;
        }
    }

    /// Parse, check the policy, resolve, check the addresses.
    fn vet(&self, target: &Target, method: Method) -> Result<Vetted, NetError> {
        self.policy.permits(method, target)?;
        let addresses = self.resolver.resolve(target.host(), target.port())?;
        self.ip.check(target.host(), &addresses)?;
        Ok(Vetted {
            target: target.clone(),
            addresses,
        })
    }

    /// Refuse a request whose body and headers are over the cap.
    fn check_request_size(&self, request: &Request) -> Result<(), NetError> {
        let mut size = request.body_bytes().map_or(0, |body| body.len() as u64);
        for (name, value) in request.headers().iter() {
            size = size.saturating_add(name.len() as u64 + value.len() as u64);
        }
        if size > self.policy.max_request_bytes() {
            return Err(NetError::RequestTooLarge {
                limit: self.policy.max_request_bytes(),
                size,
            });
        }
        Ok(())
    }

    /// Read the body, apply the filters, then write it to an artifact.
    ///
    /// The order is the property: the filters see the whole body before the
    /// file is created, so a body carrying a value one of them registered is
    /// refused with no file at all - not one for the bytes read before the
    /// match, and not a file that is deleted after the fact. A deletion is a
    /// second thing that can fail, and a body deleted after being written was
    /// still written.
    ///
    /// The cap is applied while the bytes arrive, as
    /// [`crate::replen_net::request`]'s module notes require: the loop stops as soon as a
    /// chunk takes the total past the cap. The bytes inside the cap are held in
    /// one buffer until the filters have looked for a registered value, and
    /// that buffer is bounded by the cap. The cap refusal keeps its partial
    /// file, because that file is the evidence of what the server sent; the
    /// credential refusal does not, because that file would be the leak. The
    /// one exception inside the cap path is a kept prefix that ends in the
    /// beginning of a registered value: the dropped chunk could hold the rest
    /// of it, so no partial file is written.
    fn finish(
        &self,
        target: &Target,
        method: Method,
        answer: crate::replen_net::transport::TransportResponse,
        extra: Option<&Redactor>,
    ) -> Result<Response, NetError> {
        let limit = self.policy.max_response_bytes();
        let (sequence, path) = self.artifacts.next();
        // A declared length over the cap is refused before a byte is read and
        // before a file is created: the claim is the server's, and reading it in
        // order to prove it is exactly the disk-full attack the cap exists to
        // stop. Creating the file first would leave a zero-byte artifact behind
        // for a body that was refused, named by an error about a body nobody
        // read.
        //
        // A `HEAD` declares the length a `GET` would send and carries no body,
        // so a claim nothing will arrive to honour is not a reason to refuse it.
        let declared = answer
            .headers
            .get("content-length")
            .and_then(|value| value.trim().parse::<u64>().ok());
        if method != Method::Head && declared.is_some_and(|declared| declared > limit) {
            return Err(NetError::ResponseTooLarge {
                host: target.host().to_owned(),
                limit,
                read: 0,
                path,
            });
        }
        let mut reader = answer.body;
        let mut buffer = [0u8; CHUNK];
        let mut collected: Vec<u8> = Vec::new();
        let mut read = 0u64;
        loop {
            let count = reader.read(&mut buffer).map_err(|error| {
                if body_read_timed_out(&error) {
                    NetError::Timeout {
                        host: target.host().to_owned(),
                        limit_ms: u64::try_from(self.policy.deadline().as_millis())
                            .unwrap_or(u64::MAX),
                    }
                } else {
                    NetError::Transport {
                        host: target.host().to_owned(),
                        message: format!("reading the response body: {error}"),
                    }
                }
            })?;
            if count == 0 {
                break;
            }
            let total = read.saturating_add(count as u64);
            if total > limit {
                // `collected` holds the complete chunks before this one: that is
                // the evidence the cap refusal keeps. Those bytes are filtered
                // for a registered value before they are written, and also for
                // the beginning of one: a server that pads the body can put
                // part of a registered value inside the cap and the rest after
                // it, and a prefix on disk is still part of the credential. In
                // either case the credential refusal wins and nothing is
                // written.
                if self.partial_body_may_carry_a_registered_credential(&collected, extra) {
                    return Err(NetError::BodyCarriesCredential {
                        host: target.host().to_owned(),
                    });
                }
                // The partial body is named, not deleted: it is evidence of what
                // the server sent, and a cleanup that could fail silently is
                // worse than a file that says how far it got.
                let path = self.artifacts.write_body(sequence, &collected)?;
                return Err(NetError::ResponseTooLarge {
                    host: target.host().to_owned(),
                    limit,
                    read: total,
                    path,
                });
            }
            read = total;
            collected.extend_from_slice(&buffer[..count]);
        }
        if self.body_carries_a_registered_credential(&collected, extra) {
            return Err(NetError::BodyCarriesCredential {
                host: target.host().to_owned(),
            });
        }
        let path = self.artifacts.write_body(sequence, &collected)?;
        Ok(Response::new(
            answer.status,
            answer.headers,
            Artifact::new(path, read),
        ))
    }

    /// Whether a value registered with one of this call's filters occurs in
    /// `body`.
    ///
    /// The predicate is registration, not pattern shape. A body is the payload:
    /// refusing it because a sentence resembles a header would destroy a
    /// legitimate answer - "Bearer authentication is required" is prose, and a
    /// client with nothing registered (which is how `replen-docs` calls
    /// [`Client::send`]) must write a page that shows an `Authorization` header.
    /// The patterns stay the conservative heuristics their module documents,
    /// with the gap that module documents; the value this process resolved is
    /// the strong half, and that is what a refusal is made of. A body no filter
    /// registered a value in is written byte for byte.
    ///
    /// The body is not UTF-8 in general. An invalid body is compared in its
    /// lossy form, because a mostly-binary body can still hold a credential as a
    /// run of valid UTF-8; only the invalid bytes are replaced, so such a run is
    /// matched exactly.
    fn body_carries_a_registered_credential(&self, body: &[u8], extra: Option<&Redactor>) -> bool {
        let text = body_as_text(body);
        self.filters(extra)
            .any(|redactor| redactor.contains_registered(&text))
    }

    /// Whether `kept` holds a registered value, or ends in the beginning of one
    /// the dropped chunk could complete.
    ///
    /// The second half is what the cap needs: the bytes after `kept` are not
    /// written, so a prefix of a registered value at the end of `kept` may or
    /// may not be the whole of what leaks. A server that pads the body controls
    /// where the cap falls, so a prefix is treated as a partial credential and
    /// the refusal wins over the evidence file.
    fn partial_body_may_carry_a_registered_credential(
        &self,
        kept: &[u8],
        extra: Option<&Redactor>,
    ) -> bool {
        let text = body_as_text(kept);
        self.filters(extra).any(|redactor| {
            redactor.contains_registered(&text) || redactor.ends_with_a_registered_prefix(kept)
        })
    }

    /// Every filter this call carries: the client's own and, when the surface
    /// lends one, the surface's.
    fn filters<'a>(
        &'a self,
        extra: Option<&'a Redactor>,
    ) -> impl Iterator<Item = &'a Redactor> + 'a {
        std::iter::once(self.redactor.as_ref()).chain(extra)
    }

    /// Build a streaming response over the final answer's body.
    fn finish_stream(
        &self,
        target: &Target,
        method: Method,
        answer: crate::replen_net::transport::TransportResponse,
    ) -> Result<StreamResponse, NetError> {
        let limit = self.policy.max_response_bytes();
        let (sequence, path) = self.artifacts.next();
        let declared = answer
            .headers
            .get("content-length")
            .and_then(|value| value.trim().parse::<u64>().ok());
        if method != Method::Head && declared.is_some_and(|declared| declared > limit) {
            return Err(NetError::ResponseTooLarge {
                host: target.host().to_owned(),
                limit,
                read: 0,
                path,
            });
        }
        let holdback = self.redactor.max_registered_len().saturating_sub(1);
        let body = StreamBody {
            reader: answer.body,
            artifacts: Arc::clone(&self.artifacts),
            sequence,
            path,
            host: target.host().to_owned(),
            limit,
            limit_ms: u64::try_from(self.policy.deadline().as_millis()).unwrap_or(u64::MAX),
            redactor: Arc::clone(&self.redactor),
            collected: Vec::new(),
            emitted: 0,
            holdback,
            received: 0,
            finished: false,
            failed: false,
        };
        Ok(StreamResponse::new(
            answer.status,
            answer.headers,
            Box::new(body),
        ))
    }

    /// One line per hop, redacted.
    fn describe(&self, method: Method, target: &Target, headers: &Headers) -> String {
        let line = format!(
            "{method} {target} headers=[{}]",
            headers.describe(&self.redactor)
        );
        self.redactor.redact(&line)
    }

    /// The route this client was built for.
    fn route(&self) -> Route {
        match &self.mode {
            NetworkMode::Off | NetworkMode::On => Route::Direct,
            NetworkMode::Proxy(endpoint) => Route::Proxy(endpoint.clone()),
        }
    }
}

/// The final answer an exchange reached, before `finish` or `finish_stream`.
struct Opened {
    target: Target,
    method: Method,
    answer: crate::replen_net::transport::TransportResponse,
}

/// A response body that yields bytes as they arrive, enforces the cap and the
/// registered-credential check, and writes the artifact at EOF.
///
/// Up to `holdback` bytes (the longest registered value minus one) stay
/// buffered until a later chunk has been checked, so a credential split across
/// reads is never emitted even in part. The body is still collected for the
/// artifact; the collected buffer is bounded by the policy response cap.
struct StreamBody {
    reader: Box<dyn Read + Send>,
    artifacts: Arc<Artifacts>,
    sequence: u64,
    path: PathBuf,
    host: String,
    limit: u64,
    limit_ms: u64,
    redactor: Arc<Redactor>,
    collected: Vec<u8>,
    emitted: usize,
    holdback: usize,
    received: u64,
    finished: bool,
    failed: bool,
}

impl StreamBody {
    const fn safe_end(&self) -> usize {
        if self.finished {
            self.collected.len()
        } else {
            self.collected.len().saturating_sub(self.holdback)
        }
    }

    fn fail(&mut self, error: NetError) -> std::io::Error {
        self.failed = true;
        let timed_out = matches!(error, NetError::Timeout { .. });
        let error = error.redacted(&self.redactor);
        let kind = if timed_out {
            std::io::ErrorKind::TimedOut
        } else {
            std::io::ErrorKind::Other
        };
        std::io::Error::new(kind, error)
    }

    fn complete(&mut self) -> Result<(), std::io::Error> {
        let text = body_as_text(&self.collected);
        if self.redactor.contains_registered(&text) {
            let host = self.host.clone();
            return Err(self.fail(NetError::BodyCarriesCredential { host }));
        }
        if let Err(error) = self.artifacts.write_body(self.sequence, &self.collected) {
            return Err(self.fail(error));
        }
        self.finished = true;
        Ok(())
    }
}

impl Read for StreamBody {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let end = self.safe_end();
            if self.emitted < end {
                let count = (end - self.emitted).min(buffer.len());
                buffer[..count]
                    .copy_from_slice(&self.collected[self.emitted..self.emitted + count]);
                self.emitted += count;
                return Ok(count);
            }
            if self.finished {
                return Ok(0);
            }
            if self.failed {
                return Err(std::io::Error::other("the response stream already failed"));
            }
            let mut chunk = [0u8; CHUNK];
            let count = match self.reader.read(&mut chunk) {
                Ok(0) => {
                    self.complete()?;
                    continue;
                }
                Ok(count) => count,
                Err(error) => {
                    let net = if body_read_timed_out(&error) {
                        NetError::Timeout {
                            host: self.host.clone(),
                            limit_ms: self.limit_ms,
                        }
                    } else {
                        NetError::Transport {
                            host: self.host.clone(),
                            message: format!("reading the response body: {error}"),
                        }
                    };
                    return Err(self.fail(net));
                }
            };
            let total = self.received.saturating_add(count as u64);
            if total > self.limit {
                let text = body_as_text(&self.collected);
                if self.redactor.contains_registered(&text)
                    || self.redactor.ends_with_a_registered_prefix(&self.collected)
                {
                    let host = self.host.clone();
                    return Err(self.fail(NetError::BodyCarriesCredential { host }));
                }
                if let Err(error) = self.artifacts.write_body(self.sequence, &self.collected) {
                    return Err(self.fail(error));
                }
                let error = NetError::ResponseTooLarge {
                    host: self.host.clone(),
                    limit: self.limit,
                    read: total,
                    path: self.path.clone(),
                };
                return Err(self.fail(error));
            }
            self.received = total;
            self.collected.extend_from_slice(&chunk[..count]);
            let text = body_as_text(&self.collected);
            if self.redactor.contains_registered(&text) {
                let host = self.host.clone();
                return Err(self.fail(NetError::BodyCarriesCredential { host }));
            }
        }
    }
}

impl Drop for StreamBody {
    fn drop(&mut self) {
        if self.finished || self.failed {
            return;
        }
        let text = body_as_text(&self.collected);
        if self.redactor.contains_registered(&text) {
            return;
        }
        let _ = self.artifacts.write_body(self.sequence, &self.collected);
    }
}

/// Whether a `Read` error from the response stream is the exchange deadline.
///
/// `reqwest`'s blocking reader wraps its timeout error in an `io::Error`;
/// checking the error kind alone misses the wrapped `reqwest::Error`, so the
/// inner error is inspected through `Error::is_timeout` as well.
fn body_read_timed_out(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::TimedOut {
        return true;
    }
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
        .is_some_and(reqwest::Error::is_timeout)
}

/// The body as text, for the registration query.
///
/// An invalid body is compared in its lossy form: only the invalid bytes are
/// replaced, so a registered value carried as a run of valid UTF-8 - which is
/// every value `Redactor::register` accepts - is matched exactly.
fn body_as_text(body: &[u8]) -> Cow<'_, str> {
    std::str::from_utf8(body).map_or_else(
        |_| Cow::Owned(String::from_utf8_lossy(body).into_owned()),
        Cow::Borrowed,
    )
}

/// A target that has passed the policy and the address check, with the
/// addresses it passed with.
struct Vetted {
    target: Target,
    addresses: Vec<std::net::SocketAddr>,
}

/// Whether `path` is exactly `/proc/self/fd/<digits>`.
///
/// A string prefix is not the rule: `/proc/self/fd/../etc` starts with the
/// same bytes and names `/proc/self/etc`, and `/proc/self/fd/5/http` names a
/// child of a descriptor, not the descriptor. The exemption covers one absolute
/// path of five components, the last all digits; every other path gets
/// `O_NOFOLLOW` like any plain name.
fn caller_pinned(path: &Path) -> bool {
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return false;
    }
    for expected in ["proc", "self", "fd"] {
        match components.next() {
            Some(Component::Normal(name)) if name.to_str() == Some(expected) => {}
            _ => return false,
        }
    }
    let numeric = matches!(
        components.next(),
        Some(Component::Normal(name))
            if name.to_str().is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
            })
    );
    numeric && components.next().is_none()
}

/// `name` under `directory`, as a path that re-enters the descriptor.
///
/// This spells `openat` without a second dependency: `/proc/self/fd/<fd>` is
/// the directory the descriptor names, so the create lands in the pinned inode
/// even if the cell has renamed or replaced the directory since. Linux-only,
/// like the rest of this crate's artifact handling.
fn anchored(directory: &File, name: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name)
}

#[cfg(test)]
mod tests {
    use super::caller_pinned;
    use std::path::Path;

    #[test]
    fn only_an_exact_numeric_proc_self_fd_path_is_a_reentry() {
        for pinned in ["/proc/self/fd/0", "/proc/self/fd/123"] {
            assert!(caller_pinned(Path::new(pinned)), "{pinned}");
        }
        for plain in [
            "/proc/self/fd/../etc",
            "/proc/self/fd/5/http",
            "/proc/self/fd/5x",
            "/proc/self/fd/",
            "/proc/self/fd",
            "/tmp/proc/self/fd/5",
            "/proc/self/fd/5/..",
        ] {
            assert!(!caller_pinned(Path::new(plain)), "{plain}");
        }
    }
}
