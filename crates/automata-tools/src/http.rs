//! `ai.http`: outbound HTTP as a capability, and the first consumer of `automata-net`.
//!
//! `automata-net` owns the whole boundary: the method set, the scheme and host
//! allowlist, the request and response caps, the redirect loop, the address
//! check on the resolver's answer, the pin that closes the window between the
//! check and the dial, the redaction of its own request lines and refusals, and
//! the artifact writer. This module owns none of that, and a second copy of any
//! of it here would be a second thing to keep right. What it owns is the two
//! things a capability adds:
//!
//! 1. **The permission question, asked before the request leaves.** A request
//!    asks the broker for `net.http` with the parsed target -
//!    `scheme://host:port/path` - and an `ask` with nobody to answer it is a
//!    denial. `docs/permissions.md` states the resource. `automata-net`'s
//!    [`Target::parse`](automata_net::Target::parse) is the one parse of the URL, and
//!    its [`Target::resource`](automata_net::Target::resource) is that resource
//!    already query-free; this module hands it to the broker unchanged. The
//!    query is not part of the resource: a grant is a host (and its port) plus a
//!    path prefix, and a token in a query must not become a pattern or an audit
//!    line. The client still sends the query, because it is the request.
//! 2. **The artifact the model reads.** A response body never becomes a value in
//!    the result. `automata-net` writes it to a file and names the file; the answer
//!    carries `status`, `success`, the response headers and the artifact's path
//!    and length. A header value is rendered only by [`Answer::to_value`], and
//!    it passes two filters there: `automata-net`'s closed sensitive-name list, and
//!    this surface's [`Redactor`], which catches a value it registered under a
//!    name nobody anticipated and an `sk`-shaped key with no registration at
//!    all. A header **name** is filtered by the same redactor, because a server
//!    can echo a token as `X-<token>` and names are keys: a name that the filter
//!    would change becomes [`MARKER`]. [`Answer`]'s `Debug` delegates to
//!    `automata-net`'s [`Headers`], which prints neither a name nor a value - a
//!    formatter has no `Redactor` to consult, so it cannot clear a name for
//!    printing either.
//!
//!    The body is the payload, so it is not masked - masking it would corrupt
//!    the response - and it is not written when it carries a credential either.
//!    This surface hands its own filter to the client
//!    ([`Client::send_with`]), and the writer refuses a body carrying a value
//!    that filter registered, with `automata_net::NetError::BodyCarriesCredential`,
//!    before a file is created. A value registered here, or with the client, is
//!    therefore refused whether it would appear in a header or in the body; a
//!    body that merely *looks* like a credential - `Bearer authentication is
//!    required`, a documented `Authorization` header - is written, because the
//!    pattern heuristics are not strong enough to destroy a payload over. The
//!    refusal quotes neither the value nor the body around it. The cap keeps
//!    its two behaviours: a declared length over it creates no artifact, and a
//!    body that passes it mid-stream keeps the partial file, because that file
//!    is evidence of what the server sent - unless those bytes carry, or end in
//!    the beginning of, a registered value, in which case that refusal wins and
//!    nothing is written. The partial file can be empty when the first read
//!    already overshoots the cap, since the cap is checked before the chunk that
//!    overshot it is written.
//!
//! # The order is the property
//!
//! ```text
//! method, url, headers, body          the capability arguments
//!   -> Method::parse                  automata-net's closed set
//!   -> Target::parse                  automata-net's one URL parse
//!   -> broker.decide(net.http)        the surface's question
//!   -> Client::send                   automata-net's policy, address check and artifact
//!   -> Answer                         status, headers, body reference
//! ```
//!
//! The broker is consulted after the parse and before the client, so a refusal
//! costs no socket and no file. `automata-net` then checks the target again against
//! its own allowlist, resolves the name once, checks every address, pins the
//! checked addresses into the transport and re-runs the whole list on every
//! redirect. That second check is not duplication: the broker answers whether
//! the caller may make the request at all, and the client answers what the
//! request may reach once it is made. A redirect is the case that makes the
//! split necessary - it is a new request inside one exchange, and only the
//! client is in the loop to police it.
//!
//! # What the answer means
//!
//! A non-2xx status is not a refusal. The exchange completed, the status and the
//! body are the server's answer, and `success` is `true` only for 2xx. That
//! matters for a proxy: a proxy-framed refusal arrives as an ordinary response
//! with the proxy's status, and a caller that did not check `success` would read
//! the proxy's error page as the resource it asked for. The same rule applies to
//! a redirect the policy refuses: that one *is* a refusal, with the client's
//! typed error.
//!
//! # The request body is text
//!
//! `body` is a string, sent as its UTF-8 bytes. A binary request body is not
//! representable in the schema today, and the honest answer is to say so rather
//! than to pretend a JSON string carries arbitrary bytes.
//!
//! # Determinism
//!
//! Every capability here is `Nondeterministic`. The network is world state: a
//! second GET may return different bytes, and the registry's memo would make the
//! first answer permanent. The artifact path also advances with each call, so
//! even the "same" answer names a different file.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock, RwLockReadGuard};

use crate::fs::Workspace;
use automata_bridge::{
    Bridge, CapabilitySchema, DeclareError, ErrorCode, ErrorEnvelope, NativeHandler, SchemaError,
    ValueKind,
};
use automata_core::WORKSPACE_MARKER;
use automata_kernel::capability::{CallContext, Determinism};
use automata_net::headers::{MARKER, is_sensitive};
use automata_net::{
    AllowRule, Artifact, Client, Headers, IpPolicy, Method, NetworkMode, Policy as NetPolicy,
    Request as NetRequest, Response as NetResponse, Target,
};
use automata_permissions::{
    Action, Broker, Consumed, Decision, PermissionAsker, PermissionOutcome, Policy,
    Request as PermissionRequest, Resource,
};
use automata_secrets::{Redactor, Secret};
use serde_json::{Map, Value, json};

use crate::fs::Refusal;

/// The one capability this namespace declares.
pub const REQUEST: &str = "http.request";

/// An outbound HTTP surface: the broker that permits it and the client that
/// performs it.
///
/// The client is shared behind an [`Arc`] because a declared capability's
/// handler is a closure that outlives the value it was built from, and the
/// client's artifact counter is one counter for every request the surface makes.
/// A clone of this type is another handle to the same client and the same
/// counter, not a second client.
#[derive(Clone)]
pub struct Http {
    broker: Broker,
    client: Arc<Client>,
    /// The filter response headers and response bodies pass through, shared by
    /// every clone. A read-write lock because `Redactor` is not `Clone` and
    /// cloning a secret is what `automata-secrets` refuses by design: a clone of this
    /// surface must keep registering into the same filter, not a copy of it. A
    /// send holds the read side for the length of the exchange, so concurrent
    /// sends share the filter and only a registration waits.
    redactor: Arc<RwLock<Redactor>>,
    at_ms: u64,
    consumed: Consumed,
    has_client: bool,
    permission_asker: Option<Arc<dyn PermissionAsker>>,
}

impl Http {
    /// A surface over an already-built client and broker.
    ///
    /// This is the seam a test or a daemon with its own transport uses. Build
    /// the [`Client`] with the policy, mode and artifact directory it needs;
    /// this type will not override any of them.
    #[must_use]
    pub fn new(broker: Broker, client: Client) -> Self {
        Self {
            broker,
            client: Arc::new(client),
            redactor: Arc::new(RwLock::new(Redactor::new())),
            at_ms: 0,
            consumed: Consumed::none(),
            has_client: false,
            permission_asker: None,
        }
    }

    /// A surface rooted at `root`, with a client built from `policy` and `mode`.
    ///
    /// The broker's root is the workspace root even though a network resource
    /// is not a path: a broker resolves its root once, at construction, and
    /// every request it answers is compared with that value. The artifact
    /// directory is created by the client.
    ///
    /// # Errors
    ///
    /// [`HttpError::Permission`] when `root` cannot be a broker root (relative,
    /// missing, not a directory), and [`HttpError::Net`] when the client cannot
    /// be built (an artifact directory that cannot be created, or a mode the
    /// transport refuses).
    pub fn open(
        root: impl Into<PathBuf>,
        policy: NetPolicy,
        mode: NetworkMode,
        artifacts: impl Into<PathBuf>,
    ) -> Result<Self, HttpError> {
        let broker = Broker::new(root)
            .map_err(|error| HttpError::Permission(Refusal::from_permission(&error)))?;
        let client = Client::new(policy, mode, artifacts)
            .map_err(|error| HttpError::Net { host: None, error })?;
        Ok(Self::new(broker, client))
    }

    /// Put a scope's policy in force, in the same way [`Workspace`] does.
    ///
    /// [`Workspace`]: crate::fs::Workspace
    #[must_use]
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.broker = self.broker.clone().with_policy(policy);
        self
    }

    /// Say at which instant decisions are made.
    #[must_use]
    pub fn with_instant(mut self, at_ms: u64) -> Self {
        self.at_ms = at_ms;
        self
    }

    /// Say which grants have already been spent.
    #[must_use]
    pub fn with_consumed(mut self, consumed: Consumed) -> Self {
        self.consumed = consumed;
        self
    }

    /// Say whether a client is connected to answer an `ask`.
    ///
    /// The default is no, because a capability cannot wait for a human: an
    /// `ask` with nobody to answer it is a denial, and a timeout is never a yes.
    #[must_use]
    pub fn with_client(mut self, has_client: bool) -> Self {
        self.has_client = has_client;
        self
    }

    /// Install the host's interactive permission asker.
    #[must_use]
    pub fn with_permission_asker(mut self, asker: Arc<dyn PermissionAsker>) -> Self {
        self.permission_asker = Some(asker);
        self
    }

    /// Register a credential for the redaction of the answer's headers and the
    /// refusal of a body that carries it.
    ///
    /// The same seam [`Client::with_credential`] is, for the part of the
    /// exchange the client does not render: its filter covers a refusal and a
    /// request line, while a response header arrives as an ordinary answer. A
    /// value registered here is rendered as [`MARKER`] in [`Answer::to_value`]
    /// even under a name neither the sensitive list nor the pattern filter
    /// knows. Every clone of the surface registers into the same filter.
    ///
    /// The surface's filter is handed to [`Client::send_with`], which consults
    /// it - together with the client's own - before the body is written. A body
    /// carrying a value registered with the filter is therefore refused and no
    /// artifact is created, so one registration guards the answer's headers, the
    /// answer's refusal and the writer. A credential registered only with
    /// [`Client::with_credential`] still reaches those two client-side seams and
    /// the writer, but not the header rendering, which has no access to the
    /// client's filter.
    #[must_use]
    pub fn with_credential(self, secret: &Secret) -> Self {
        self.redactor
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .register(secret);
        self
    }

    /// The broker every request asks.
    #[must_use]
    pub fn broker(&self) -> &Broker {
        &self.broker
    }

    /// The filter every response-header value passes through, and the one
    /// [`Http::send`] lends to the client for the writer.
    ///
    /// Exposed because [`Answer::to_value`] takes it: a caller rendering an
    /// answer it holds needs the same filter the surface sent with. The lock is
    /// a read lock, and it is uncontended in practice - a builder registers a
    /// credential before the surface is shared, and rendering only reads - and a
    /// poisoned lock is recovered rather than propagated, because refusing to
    /// render an answer is worse than rendering it with the values already
    /// registered.
    pub fn redactor(&self) -> RwLockReadGuard<'_, Redactor> {
        self.redactor
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Send one request, after asking the broker, and name the artifact the body
    /// was written to.
    ///
    /// The URL is parsed by [`Target::parse`], which is `automata-net`'s parse: a
    /// scheme other than `http` or `https`, userinfo in the URL, an IPv6
    /// literal and a malformed target are all refused there, before this
    /// surface asks anything. The broker is then asked for `net.http` with the
    /// parsed target, and only an allowed decision reaches the client.
    ///
    /// # Errors
    ///
    /// [`HttpError::Permission`] when the broker denies the request, and
    /// [`HttpError::Net`] for every refusal the client produces. The client's
    /// refusal is returned as its own [`NetError`](automata_net::NetError), so a
    /// caller can match the variant; the envelope a capability returns carries
    /// its code and sentence. A body that carries a value registered with this
    /// surface or its client is one of those refusals
    /// ([`BodyCarriesCredential`](automata_net::NetError::BodyCarriesCredential)),
    /// and it leaves no artifact.
    pub fn send(&self, request: &NetRequest) -> Result<Answer, HttpError> {
        // The surface's filter goes to the client with the request, so the
        // values registered here guard the writer as well as the answer's
        // headers. It also reaches the parse refusal: `Target::parse` drops a
        // query and a fragment from a malformed target already, and a
        // registered value that remains in the path is redacted here rather
        // than only by the pattern filter. The read guard is held for the
        // exchange: a registration waits, and concurrent sends share it.
        let redactor = self.redactor();
        let target = Target::parse(request.url()).map_err(|error| HttpError::Net {
            host: None,
            error: error.redacted(&redactor),
        })?;
        self.authorize(&target)?;
        let response =
            self.client
                .send_with(request, &redactor)
                .map_err(|error| HttpError::Net {
                    host: Some(target.host().to_owned()),
                    error,
                })?;
        drop(redactor);
        Ok(Answer::from(response))
    }

    /// Ask the broker for `net.http` on the parsed target.
    fn authorize(&self, target: &Target) -> Result<(), HttpError> {
        let resource = target.resource().clone();
        let request = PermissionRequest::new(Action::NetHttp, Resource::Network(resource))
            .map_err(|error| HttpError::Permission(Refusal::from_permission(&error)))?;
        let explanation = self.broker.decide(&request, self.at_ms, &self.consumed);
        if explanation.decision() == Decision::Ask
            && let Some(asker) = &self.permission_asker
        {
            return match asker.ask(Action::NetHttp.as_str(), explanation.spec(), &request) {
                PermissionOutcome::Once | PermissionOutcome::Session => Ok(()),
                PermissionOutcome::Deny => Err(HttpError::Permission(Refusal::denied(
                    Action::NetHttp.as_str(),
                    explanation.spec(),
                    "the operator denied the permission request",
                ))),
                PermissionOutcome::Timeout => Err(HttpError::Permission(Refusal::ask_timeout(
                    Action::NetHttp.as_str(),
                    explanation.spec(),
                ))),
            };
        }
        match explanation.settled(self.has_client) {
            Decision::Allow => Ok(()),
            Decision::Ask => Err(HttpError::Permission(Refusal::denied(
                Action::NetHttp.as_str(),
                explanation.spec(),
                "the decision is ask and a capability cannot wait for a human; a grant must \
                 release it before the call",
            ))),
            Decision::Deny => {
                if explanation.decision() == Decision::Ask {
                    return Err(HttpError::Permission(Refusal::ask_timeout(
                        Action::NetHttp.as_str(),
                        explanation.spec(),
                    )));
                }
                let scope = explanation.winner().map_or("class default", |candidate| {
                    candidate.rule().scope().as_str()
                });
                let why = explanation
                    .refusal()
                    .map_or_else(|| format!("denied by {scope}"), str::to_owned);
                Err(HttpError::Permission(Refusal::denied(
                    Action::NetHttp.as_str(),
                    explanation.spec(),
                    &why,
                )))
            }
        }
    }
}

/// An answer whose body is on disk.
///
/// `Debug` derives, and that is sufficient because [`Headers`] renders neither
/// a name nor a value: an answer is what a capability returns, so a panic
/// message, a log line or a transcript that formats one would otherwise be a
/// path a credential takes. The rendering that shows an ordinary value is
/// [`Answer::to_value`], which has the surface's [`Redactor`]; a formatter does
/// not, so it shows nothing from the headers at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    status: u16,
    headers: Headers,
    body: Artifact,
}

impl Answer {
    /// The status code.
    #[must_use]
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Whether the status is 2xx.
    ///
    /// A redirect status is not returned from [`Http::send`]: the client follows
    /// the five it treats as redirects (301, 302, 303, 307, 308) when the policy
    /// permits the hop, and a hop it does not permit is a refusal. The other 3xx
    /// statuses - 300, 304, 305, 306 - are not redirects to the client and come
    /// back as ordinary answers, so this returns `false` for them. A proxy's own
    /// refusal is an ordinary response too, so this is the field a caller checks
    /// before treating the body as the resource.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The response headers, as the server sent them.
    ///
    /// Raw, not redacted: this is the parsed response, and [`Answer::to_value`]
    /// is the rendering that leaves the process. A caller that puts this value
    /// into a log or a result has to render it through the surface's
    /// [`Redactor`] itself; the capability never does.
    #[must_use]
    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// The body on disk.
    #[must_use]
    pub fn body(&self) -> &Artifact {
        &self.body
    }

    /// The value the capability returns.
    ///
    /// The body is a reference, never its bytes: `path` is where the client
    /// wrote it and `bytes` is how long it is.
    ///
    /// Every header **value** is rendered through `render_header`, which
    /// combines `automata-net`'s closed sensitive-name list with `redactor`. The name
    /// list is not enough on its own: a transport or a server can return a
    /// credential under a name nobody listed, and the value is what leaks. The
    /// value is rendered as the whole [`MARKER`], not as the filter's partial
    /// rewrite, because `sk-[REDACTED]` still says what kind of credential it
    /// was and a header value has no surrounding prose to keep.
    ///
    /// Every header **name** is filtered by the same redactor, because a name is
    /// a key and a key was printed verbatim: a server that answers
    /// `X-<token>: 1` would otherwise hand the token to the model. A name the
    /// filter would change becomes [`MARKER`] as a whole, for the same reason a
    /// value does. [`Headers::describe`] applies both filters to a whole header
    /// line, for a log; a result is a map of names to values, so the filters run
    /// per name and per value here instead.
    #[must_use]
    pub fn to_value(&self, redactor: &Redactor) -> Value {
        let mut headers = Map::new();
        for (name, value) in self.headers.iter() {
            headers.insert(
                render_header_name(redactor, name),
                Value::String(render_header(redactor, name, value)),
            );
        }
        json!({
            "status": self.status,
            "success": self.is_success(),
            "headers": headers,
            "body": {
                "path": self.body.path().display().to_string(),
                "bytes": self.body.len(),
                "empty": self.body.is_empty(),
            },
        })
    }
}

/// One response-header value as it may leave the process.
///
/// This is the one place the two filters are combined, and every header goes
/// through it. A name on `automata-net`'s closed list is [`MARKER`] whatever its
/// value. Any other value goes through `redactor`, and if the filter would
/// change it at all the whole value becomes [`MARKER`]: a partial rewrite keeps
/// the shape that identified the credential, and a JSON value is not prose that
/// needs its surrounding words. The check is "did anything match", not "does
/// this look like a secret", so a value the surface registered and a value that
/// only matches a pattern are caught by the same branch.
fn render_header(redactor: &Redactor, name: &str, value: &str) -> String {
    if is_sensitive(name) {
        return MARKER.to_owned();
    }
    redact_whole(redactor, value)
}

/// A response-header name as it may leave the process.
///
/// A header name is untrusted text as well as a key. `X-<token>` is a legal
/// header name, so a hostile or careless server can echo a credential there and
/// have it printed as a map key. The rule is the value rule: if the filter would
/// change the name at all it becomes the whole [`MARKER`]. There is no
/// printable-and-short test, because a short printable name can be a credential
/// and no shape separates the two; the registration is the strong half and the
/// pattern filter is what catches a known shape.
fn render_header_name(redactor: &Redactor, name: &str) -> String {
    redact_whole(redactor, name)
}

/// `text` as the whole [`MARKER`] when the filter would change it, unchanged
/// otherwise.
///
/// The whole marker rather than the filter's partial rewrite: a partial rewrite
/// keeps the shape that identified the credential, and a map key or a header
/// value has no surrounding prose that needs its words.
fn redact_whole(redactor: &Redactor, text: &str) -> String {
    if redactor.redact(text) == text {
        text.to_owned()
    } else {
        MARKER.to_owned()
    }
}

impl From<NetResponse> for Answer {
    fn from(response: NetResponse) -> Self {
        Self {
            status: response.status(),
            headers: response.headers().clone(),
            body: response.body().clone(),
        }
    }
}

/// Why an `ai.http` call did not produce an answer.
#[derive(Debug)]
pub enum HttpError {
    /// The permission broker refused the request before it left.
    Permission(Refusal),
    /// `automata-net` refused the request.
    Net {
        /// The host the request named, when the URL parsed far enough to name
        /// one. A malformed URL has none.
        host: Option<String>,
        /// The client's own refusal, unmodified.
        error: automata_net::NetError,
    },
}

impl HttpError {
    /// The envelope a capability returns.
    ///
    /// The class comes from the code's row in `docs/errors.md`, through
    /// [`ErrorCode`], so `retryable` is derived and never set here. The host is
    /// in the details as well as in the sentence, so a caller can route on it
    /// without parsing English.
    ///
    /// The correlation id is empty on purpose: a capability cannot see the
    /// `call` frame it is answering, and `Kernel::answer` writes the id from
    /// that frame. A parameter here would be a second source for it.
    #[must_use]
    pub fn envelope(&self) -> ErrorEnvelope {
        match self {
            Self::Permission(refusal) => refusal.envelope(),
            Self::Net { host, error } => {
                let details = host.as_ref().map_or_else(
                    || json!({"code": error.code()}),
                    |host| json!({"code": error.code(), "host": host}),
                );
                ErrorEnvelope::new(error_code(error), error.to_string(), details, "")
            }
        }
    }
}

impl From<Refusal> for HttpError {
    fn from(refusal: Refusal) -> Self {
        Self::Permission(refusal)
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Permission(refusal) => refusal.fmt(formatter),
            Self::Net { error, .. } => error.fmt(formatter),
        }
    }
}

impl std::error::Error for HttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Permission(refusal) => Some(refusal),
            Self::Net { error, .. } => Some(error),
        }
    }
}

/// The closed-set code for a client refusal.
///
/// Read from the client's own `code()` and constants rather than a second
/// `match` on its variants: a variant added to `automata-net` lands on
/// `net.blocked` by default, which is the safe direction, and the four codes
/// that are not `net.blocked` are named once. `net.body_refused` is one of
/// them: the socket opened and a response arrived, so calling it
/// "refused before the socket opens" would be false.
fn error_code(error: &automata_net::NetError) -> ErrorCode {
    let code = error.code();
    if code == automata_net::error::CODE_DNS_FAILED {
        ErrorCode::NetDnsFailed
    } else if code == automata_net::error::CODE_TIMEOUT {
        ErrorCode::NetTimeout
    } else if code == automata_net::error::CODE_BODY_REFUSED {
        ErrorCode::NetBodyRefused
    } else if code == automata_net::error::CODE_UNEXPECTED {
        ErrorCode::InternalUnexpected
    } else {
        ErrorCode::NetBlocked
    }
}

/// The hand-written prompt for the `ai.http` namespace.
const MODULE_PROMPT: &str = r#"### ai.http
Namespace: ai.http
Available tools: request (http.request)

Purpose:
  Send one outbound HTTP(S) request; the body is written to an artifact file,
  not returned inline.

When to use / when not to use:
  Use request to fetch or submit data over an allowed HTTP(S) endpoint and read
  the response artifact. Do not use it for local files (use ai.fs.read),
  non-http(s) schemes, URLs with userinfo/IPv6 literals, or targets outside
  [network] allow rules and net.http permission.

How to use:
  Call ai.http.request with keyword arguments: method (required;
  GET/HEAD/POST/PUT/PATCH/DELETE), url (required; absolute http/https URL),
  headers (optional name-to-string object), body (optional UTF-8 text).
  Result: {status, success, headers, body: {path, bytes, empty}}.
  Example:
    a = ai.http.request(method="GET", url="https://api.example.test/items")
    if a["success"]: text = ai.fs.read(path=a["body"]["path"])

Good practices:
- Check success (true only for 2xx); non-2xx is the server's answer, not a
  refusal.
- Read body.path with ai.fs.read; use body.bytes or body.empty to size or skip
  the read.
- Retry only retryable codes (net.dns_failed, net.timeout).

Bad practices:
- Do not expect body bytes in the result or send binary data in body (text
  only).
- Do not retry net.blocked, permission.denied or net.body_refused unchanged.

Limits and refusals:
- Broker checks net.http on scheme://host:port/path (query-free); denial or
  unanswered ask refuses; timeout is not consent.
- Client limits: allowlist (https default; http/loopback only if allowed), SSRF
  address check, 5 redirects re-checked per hop, 8 MiB request/response caps,
  30 s deadline; no argument relaxes them.
- Refusals: policy/URL/limit -> net.blocked; permission ->
  permission.denied/ask_timeout; DNS -> net.dns_failed; timeout -> net.timeout;
  registered credential in body -> net.body_refused (no artifact); bad
  arguments -> tool.invalid_argument. Credential headers render [REDACTED].
  Non-2xx is an answer; redirects follow only if permitted."#;

/// The `http` schema: one request.
///
/// # Errors
///
/// [`SchemaError`] when the capability's name or parameter declaration is not a
/// shape the bridge accepts: see [`request_schema`].
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![request_schema()?])
}

/// `http.request`: one outbound request.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn request_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        REQUEST,
        Determinism::Nondeterministic,
        "Send one HTTP request and put the response body in an artifact.",
    )?
    .described(
        "Sends one request through the host's HTTP client and returns the status, the \
         response headers and a reference to the body, which is written to a file. The \
         request is checked against the permission action `net.http` before it leaves; the \
         resource is the parsed target's host, port and path, never the raw URL, and the \
         query string is not part of it.\n\
         \n\
         The client owns the policy: the method set, the scheme and host allowlist, the \
         request and response size caps, the redirect limit, the SSRF address check and the \
         redaction of its own request line and refusals. This capability does not relax or \
         repeat any of them, and it has no arguments for them. A method the client refuses \
         is `net.blocked`, not a local error.\n\
         \n\
         `body` is text, sent as its UTF-8 bytes; a binary request body is not \
         representable. `headers` is one object of name to string value.\n\
         \n\
         A response is not refused because its status is not 2xx: `success` is true only \
         for 2xx, and a proxy-framed refusal arrives with the proxy's status, so check \
         `success` before reading the body as the resource. The body itself never enters \
         the result: read `body.path` (an artifact file) and `body.bytes`. A header whose \
         name or value carries a credential is `[REDACTED]` in the answer. A body that \
         carries a value registered with this surface or its client is refused instead of \
         written: the call fails with `net.body_refused`, no artifact is created, and the \
         message quotes neither the value nor the body, because masking a payload would \
         corrupt it and an artifact may not hold a key. A body with no registered value is \
         written byte for byte, including one that merely looks like a credential.\n\
         \n\
         The result is `{status, success, headers, body: {path, bytes, empty}}`.",
    )
    .parameter(
        "method",
        ValueKind::String,
        "GET, HEAD, POST, PUT, PATCH or DELETE.",
    )?
    .parameter("url", ValueKind::String, "An absolute http or https URL.")?
    .optional_parameter(
        "headers",
        ValueKind::Object,
        "Request headers, one object of name to string value.",
    )?
    .optional_parameter(
        "body",
        ValueKind::String,
        "The request body as text, sent as UTF-8 bytes.",
    )?
    .returns(
        "dict",
        "`status`, `success`, `headers`, and `body` with `path`, `bytes` and `empty`.",
    ))
}

/// Declare the `http` capability on `bridge`, answered by `http`.
///
/// The same seam `fs::declare` and `search::declare` are: one schema, one
/// handler, and the determinism declaration is then the registry's to enforce.
///
/// # Errors
///
/// [`DeclareError::Schema`] when the schema is not a capability declaration or
/// the capability has a schema and no handler, and
/// [`DeclareError::Descriptor`] when the bridge already holds `http.request`.
pub fn declare(bridge: &mut Bridge, http: &Http) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, http.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("http", MODULE_PROMPT)?;
    Ok(())
}

/// One parsed `[network] allow` entry.
struct NetworkEntry {
    rule: AllowRule,
    plain_http: bool,
    loopback: bool,
}

/// Parse one `[network] allow` entry.
///
/// The syntax is a host authority with an optional scheme and path prefix:
/// `example.test`, `127.0.0.1:8080`, `https://example.test/api` or
/// `http://127.0.0.1:8080/data`. It mirrors the browser's small authority
/// grammar; a path ends in `/**` or `/*` to mean a prefix, and no other
/// wildcard is accepted.
fn parse_network_entry(entry: &str) -> Result<NetworkEntry, String> {
    let text = entry.trim();
    if text.is_empty() {
        return Err(String::from("an allow entry is empty"));
    }
    if text
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(format!(
            "`{entry}` contains a control character or whitespace"
        ));
    }
    if text.contains('@') {
        return Err(format!(
            "`{entry}` carries userinfo; the host before `@` is not the host connected to"
        ));
    }
    let (rest, plain_http) = match text.split_once("://") {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "http" => (rest, true),
            "https" => (rest, false),
            other => {
                return Err(format!(
                    "`{entry}` names scheme `{other}`; only http and https are allowed"
                ));
            }
        },
        None => (text, false),
    };
    let (authority, path) = rest
        .find('/')
        .map_or((rest, ""), |index| (&rest[..index], &rest[index..]));
    if authority.is_empty() {
        return Err(format!("`{entry}` names no host"));
    }
    if authority.starts_with('[') || authority.contains('[') || authority.contains(']') {
        return Err(format!(
            "`{entry}` names an IPv6 literal, which this allowlist does not support"
        ));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() => {
            let port: u16 = port
                .parse()
                .map_err(|_| format!("`{entry}` has a malformed port `{port}`"))?;
            if port == 0 {
                return Err(format!("`{entry}` names port 0"));
            }
            (host, Some(port))
        }
        Some(_) => return Err(format!("`{entry}` has a malformed host:port")),
        None => (authority, None),
    };
    if host.contains(':') {
        return Err(format!("`{entry}` is not a host authority"));
    }
    let mut rule = AllowRule::host(host).map_err(|error| format!("`{entry}`: {error}"))?;
    if let Some(port) = port {
        rule = rule.port(port);
    }
    if !path.is_empty() && path != "/" {
        let prefix = path
            .strip_suffix("/**")
            .or_else(|| path.strip_suffix("/*"))
            .unwrap_or(path);
        if prefix.contains('*') {
            return Err(format!(
                "`{entry}` has a wildcard outside a trailing `/**` or `/*`"
            ));
        }
        if !prefix.is_empty() {
            rule = rule.path_prefix(prefix);
        }
    }
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    Ok(NetworkEntry {
        rule,
        plain_http,
        loopback,
    })
}

/// The network client policy for a workspace's `[network] allow` entries.
fn workspace_net_policy(workspace: &Workspace) -> Result<(NetPolicy, bool), String> {
    let mut policy = NetPolicy::deny_all()
        .allow_method(Method::Post)
        .allow_method(Method::Put)
        .allow_method(Method::Patch)
        .allow_method(Method::Delete);
    let mut plain_http = false;
    let mut loopback = false;
    for entry in workspace.network_allow() {
        let parsed = parse_network_entry(entry)?;
        plain_http |= parsed.plain_http;
        loopback |= parsed.loopback;
        policy = policy.allow(parsed.rule);
    }
    if plain_http {
        policy = policy.allow_http();
    }
    Ok((policy, loopback))
}

/// Declare `ai.http` over `workspace`.
///
/// The broker is the workspace's own (policies and grants), the permission
/// asker is the workspace's when attached, the client allowlist comes from
/// `[network] allow`, and response bodies live under `<workspace>/.automata/http`
/// so a cell can read the artifact through `ai.fs.read`.
///
/// # Errors
///
/// Returns a message when a `[network] allow` entry is malformed, when the
/// client or its artifact directory cannot be built, or when the bridge refuses
/// the declaration.
pub fn declare_workspace(bridge: &mut Bridge, workspace: &Workspace) -> Result<(), String> {
    let (net_policy, loopback) = workspace_net_policy(workspace)?;
    let artifacts = workspace.root().join(WORKSPACE_MARKER).join("http");
    let client = Client::new(net_policy, NetworkMode::On, artifacts)
        .map_err(|error| format!("`ai.http`: {error}"))?;
    let client = if loopback {
        client.with_ip_policy(IpPolicy::with_loopback())
    } else {
        client
    };
    let mut http = Http::new(workspace.broker().clone(), client)
        .with_instant(workspace.at_ms())
        .with_consumed(workspace.consumed().clone())
        .with_client(workspace.has_client());
    if let Some(asker) = workspace.permission_asker() {
        http = http.with_permission_asker(asker);
    }
    declare(bridge, &http).map_err(|error| format!("`ai.http`: {error}"))
}

/// The handler that answers one capability name.
fn handler(name: &str, http: Http) -> Option<NativeHandler> {
    Some(match name {
        REQUEST => Box::new(move |arguments: &Value, context: &CallContext| {
            request(arguments, context, &http).map_err(|error| error.envelope())
        }),
        _ => return None,
    })
}

/// Turn one argument object into one checked request.
fn request(arguments: &Value, context: &CallContext, http: &Http) -> Result<Value, HttpError> {
    if context.expired() {
        return Err(HttpError::Permission(Refusal::timeout(REQUEST)));
    }
    let method = Method::parse(crate::fs::text(arguments, "method")?).ok_or_else(|| {
        Refusal::argument(
            "method",
            "it is not an HTTP method; the choices are GET, HEAD, POST, PUT, PATCH, DELETE",
        )
    })?;
    let url = crate::fs::text(arguments, "url")?;
    let headers = request_headers(arguments)?;
    let body = crate::fs::text_opt(arguments, "body").map(str::as_bytes);
    let mut request = NetRequest::new(method, url);
    for (name, value) in headers.iter() {
        request = request.header(name, value);
    }
    if let Some(body) = body {
        request = request.body(body);
    }
    http.send(&request)
        .map(|answer| answer.to_value(&http.redactor()))
}

/// The `headers` argument: one object of name to string value.
fn request_headers(arguments: &Value) -> Result<Headers, Refusal> {
    let mut headers = Headers::new();
    match arguments.get("headers") {
        None | Some(Value::Null) => {}
        Some(Value::Object(entries)) => {
            for (name, value) in entries {
                // The name is not quoted: this check runs before the name has
                // been validated, and a newline or a credential echoed as a key
                // would reach the model in this sentence. The invalid-name path
                // below names nothing either, so the refusal is the one place
                // neither a caller's name nor its value can leak.
                let value = value.as_str().ok_or_else(|| {
                    Refusal::argument("headers", "a header value is not a string")
                })?;
                // The drop is a refusal at this surface, not a silent no-op,
                // because the caller named the header.
                if !headers.insert(name, value) {
                    return Err(Refusal::argument(
                        "headers",
                        "a header name or value is not a valid HTTP field",
                    ));
                }
            }
        }
        Some(_) => {
            return Err(Refusal::argument(
                "headers",
                "it must be an object of header name to string value",
            ));
        }
    }
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Cursor, Read, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use crate::fs::Workspace;
    use automata_bridge::Bridge;
    use automata_kernel::capability::{CallCancels, CallContext};
    use automata_kernel::deadline::Deadline;
    use automata_kernel::protocol::{CallEvent, CallId, CellId};
    use automata_net::resolve::Resolver;
    use automata_net::transport::{Transport, TransportResponse, WireRequest};
    use automata_net::{AllowRule, IpPolicy, NetError};
    use automata_permissions::{Decision, Grant, NetworkTarget, Pattern, Rule, Scope};
    use automata_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A context and an empty call event; the test fills in the arguments.
    fn setup() -> Result<(CallEvent, CallContext), Box<dyn std::error::Error>> {
        let context = CallContext::new(
            CellId::new("cell-http")?,
            Deadline::after(Duration::from_secs(5)),
            Arc::new(CallCancels::new()),
        );
        let event = CallEvent {
            id: CellId::new("cell-http")?,
            call: CallId::new("call-http")?,
            capability: REQUEST.to_owned(),
            arguments: json!({}),
            background: false,
        };
        Ok((event, context))
    }

    /// A broker that allows `net.http` for `pattern`, declared through the same
    /// builder a daemon uses.
    fn allow_net(
        root: &TempDir,
        client: Client,
        pattern: Pattern,
    ) -> Result<Http, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::NetHttp,
                pattern,
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        Ok(Http::new(Broker::new(root.path())?, client).with_policy(policy))
    }

    /// A resolver with a fixed public answer, so no test asks the system.
    struct FixedResolver(Vec<IpAddr>);

    impl Resolver for FixedResolver {
        fn resolve(&self, _host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError> {
            Ok(self
                .0
                .iter()
                .map(|address| SocketAddr::new(*address, port))
                .collect())
        }
    }

    fn public_resolver() -> Arc<FixedResolver> {
        Arc::new(FixedResolver(vec![IpAddr::V4(Ipv4Addr::new(
            93, 184, 216, 34,
        ))]))
    }

    /// A transport that counts calls and records the path each one asked for.
    struct RecordingTransport {
        calls: Arc<AtomicUsize>,
        paths: Arc<Mutex<Vec<String>>>,
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl RecordingTransport {
        fn new(
            calls: Arc<AtomicUsize>,
            paths: Arc<Mutex<Vec<String>>>,
            status: u16,
            headers: Vec<(String, String)>,
            body: &[u8],
        ) -> Arc<Self> {
            Arc::new(Self {
                calls,
                paths,
                status,
                headers,
                body: body.to_vec(),
            })
        }
    }

    impl Transport for RecordingTransport {
        fn send(&self, request: &WireRequest) -> Result<TransportResponse, NetError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.paths
                .lock()
                .map_err(|_| NetError::Transport {
                    host: request.target.host().to_owned(),
                    message: "the test's path recorder was poisoned".to_owned(),
                })?
                .push(request.target.path().to_owned());
            let mut headers = Headers::new();
            for (name, value) in &self.headers {
                assert!(
                    headers.insert(name, value),
                    "the test's own header is a valid field: {name}"
                );
            }
            Ok(TransportResponse {
                status: self.status,
                headers,
                body: Box::new(Cursor::new(self.body.clone())),
            })
        }
    }

    /// A transport that refuses with one canned client error.
    struct FailingTransport(NetError);

    impl Transport for FailingTransport {
        fn send(&self, _request: &WireRequest) -> Result<TransportResponse, NetError> {
            Err(self.0.clone())
        }
    }

    /// A client for `host` that never dials and never resolves the system.
    fn scripted_client(
        dir: &TempDir,
        host: &str,
        transport: Arc<RecordingTransport>,
    ) -> Result<Client, Box<dyn std::error::Error>> {
        let policy = NetPolicy::deny_all()
            .allow(AllowRule::host(host)?)
            .allow_http()
            .allow_method(Method::Get);
        Ok(Client::new(policy, NetworkMode::On, dir.path())?
            .with_resolver(public_resolver())
            .with_transport(transport))
    }

    /// One served connection: the port it listened on, and the thread that
    /// accepted and answered the request.
    type Served = (u16, std::thread::JoinHandle<std::io::Result<()>>);

    /// One connection, one canned answer, and the request head is read first.
    fn serve_once(body: String) -> std::io::Result<Served> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let handle = std::thread::spawn(move || -> std::io::Result<()> {
            let (mut socket, _) = listener.accept()?;
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: \
                 session=canary-1f2e3d4c\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes())?;
            socket.flush()?;
            Ok(())
        });
        Ok((port, handle))
    }

    #[test]
    fn http_declare_workspace_uses_network_allow_and_policies() -> TestResult {
        let root = TempDir::new("http-workspace")?;
        let payload = "{\"workspace\":true}";
        let (port, server) = serve_once(payload.to_owned())?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::NetHttp,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(root.path())?
            .with_policy(policy)
            .with_network_allow([format!("http://127.0.0.1:{port}/api")]);
        let mut bridge = Bridge::new()?;
        declare_workspace(&mut bridge, &workspace)?;
        let names: Vec<&str> = bridge
            .schemas()
            .map(|schema| schema.name.as_str())
            .collect();
        assert!(names.contains(&"http.request"), "{names:?}");

        let (mut event, context) = setup()?;
        event.arguments = json!({
            "method": "GET",
            "url": format!("http://127.0.0.1:{port}/api/item"),
        });
        let answer = bridge.call(&event, &context)?;
        assert_eq!(answer["status"], 200);
        assert_eq!(answer["success"], true);
        let path = answer["body"]["path"]
            .as_str()
            .ok_or("the answer names an artifact path")?;
        assert!(
            std::path::Path::new(path).starts_with(root.path().join(WORKSPACE_MARKER).join("http")),
            "the artifact lives under the workspace marker; got {path}"
        );
        server
            .join()
            .map_err(|_| "the test server thread panicked")??;

        let bad = Workspace::open(root.path())?.with_network_allow(["http://user@host/"]);
        let mut bridge = Bridge::new()?;
        let error = declare_workspace(&mut bridge, &bad)
            .err()
            .ok_or("userinfo was accepted")?;
        assert!(error.contains("userinfo"), "{error}");
        Ok(())
    }

    #[test]
    fn http_request_through_the_bridge_answers_with_status_and_an_artifact() -> TestResult {
        let root = TempDir::new("http-request")?;
        let artifacts = TempDir::new("http-request-artifacts")?;
        let payload = "{\"hello\":\"world\"}";
        let (port, server) = serve_once(payload.to_owned())?;

        let policy = NetPolicy::deny_all()
            .allow(AllowRule::host("127.0.0.1")?.port(port))
            .allow_http()
            .allow_method(Method::Get);
        let client = Client::new(policy, NetworkMode::On, artifacts.path())?
            .with_ip_policy(IpPolicy::with_loopback());
        let http = allow_net(
            &root,
            client,
            Pattern::exact(&format!("http://127.0.0.1:{port}/api")),
        )?;

        let builtins = Bridge::new()?.schemas().count();
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &http)?;
        assert_eq!(
            bridge.schemas().count(),
            builtins + 1,
            "http.request joined the built-ins and changed nothing else"
        );

        let (mut event, context) = setup()?;
        event.arguments = json!({
            "method": "GET",
            "url": format!("http://127.0.0.1:{port}/api?q=1"),
            "headers": {"accept": "application/json"},
        });
        let answer = bridge.call(&event, &context)?;

        assert_eq!(answer["status"], 200);
        assert_eq!(answer["success"], true);
        assert_eq!(answer["headers"]["content-type"], "application/json");
        assert_eq!(
            answer["headers"]["set-cookie"], MARKER,
            "a credential header in the answer is redacted by the client's own list"
        );
        let path = answer["body"]["path"]
            .as_str()
            .ok_or("the answer must name its artifact")?;
        assert_eq!(answer["body"]["bytes"], payload.len());
        assert_eq!(answer["body"]["empty"], false);
        assert_eq!(std::fs::read_to_string(path)?, payload);

        server
            .join()
            .map_err(|_| "the listener thread panicked")??;
        Ok(())
    }

    /// Answer one `GET http://example.com/api` through the bridge, with a
    /// scripted transport that returns `headers`.
    ///
    /// Both renderings are returned: the library [`Answer`], so a test can
    /// assert what its `Debug` prints, and the [`Value`] the capability hands
    /// back. They are two exchanges against the same scripted transport, so they
    /// carry the same status and headers.
    fn bridge_answer(
        root: &TempDir,
        artifacts: &TempDir,
        headers: Vec<(String, String)>,
        register: Option<&str>,
    ) -> Result<(Answer, Value), Box<dyn std::error::Error>> {
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls, paths, 200, headers, b"ok");
        let client = scripted_client(artifacts, "example.com", transport)?;
        let mut http = allow_net(root, client, Pattern::any())?;
        if let Some(canary) = register {
            http = http.with_credential(&Secret::new(canary));
        }
        let answer = http.send(&NetRequest::get("http://example.com/api"))?;
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &http)?;
        let (mut event, context) = setup()?;
        event.arguments = json!({"method": "GET", "url": "http://example.com/api"});
        let value = bridge.call(&event, &context)?;
        Ok((answer, value))
    }

    #[test]
    fn http_an_unlisted_header_carrying_a_credential_is_redacted() -> TestResult {
        let root = TempDir::new("http-header-sk")?;
        let artifacts = TempDir::new("http-header-sk-artifacts")?;
        let leaked = "sk-live-0123456789abcdef";
        let (_, answer) = bridge_answer(
            &root,
            &artifacts,
            vec![
                ("content-type".to_owned(), "application/json".to_owned()),
                ("x-debug-token".to_owned(), leaked.to_owned()),
            ],
            None,
        )?;

        assert_eq!(
            answer["headers"]["x-debug-token"], MARKER,
            "an sk-shaped value under an unlisted name is redacted: {answer}"
        );
        assert!(
            !answer.to_string().contains(leaked),
            "the credential does not survive anywhere in the answer: {answer}"
        );
        assert_eq!(
            answer["headers"]["content-type"], "application/json",
            "an ordinary header is not redacted with it"
        );
        Ok(())
    }

    #[test]
    fn http_a_registered_credential_is_redacted_under_an_unlisted_name() -> TestResult {
        let root = TempDir::new("http-header-canary")?;
        // A value with no recognizable shape: no pattern in `automata-secrets` sees
        // it, so the control below returns it verbatim and only a registration
        // can catch it.
        let canary = "canary-7d6e5f4a3b2c1d0e";
        let headers = vec![("x-trace-id".to_owned(), canary.to_owned())];

        let artifacts = TempDir::new("http-header-canary-control")?;
        let (_, control) = bridge_answer(&root, &artifacts, headers.clone(), None)?;
        assert_eq!(
            control["headers"]["x-trace-id"], canary,
            "without a registration the pattern filter alone returns the value: {control}"
        );

        let artifacts = TempDir::new("http-header-canary-registered")?;
        let (rendered, answer) = bridge_answer(&root, &artifacts, headers, Some(canary))?;
        assert_eq!(
            answer["headers"]["x-trace-id"], MARKER,
            "a registered value is redacted under a name neither list knows: {answer}"
        );
        assert!(
            !answer.to_string().contains(canary),
            "the registered credential does not survive anywhere in the answer: {answer}"
        );

        // The value is one rendering; `Debug` is the other, and it has no
        // `Redactor`, so it must print no header name or value at all. A
        // derived `Debug` printed this canary verbatim; a names-only rendering
        // printed a credential echoed as a name.
        let debug = format!("{rendered:?}");
        for text in [canary, "x-trace-id"] {
            assert!(
                !debug.contains(text),
                "the Debug rendering prints no header text, so the registered \
                 credential cannot survive it: {debug}"
            );
        }
        assert!(
            debug.contains("len: 1"),
            "the Debug rendering still says how many headers arrived: {debug}"
        );
        Ok(())
    }

    #[test]
    fn http_a_credential_echoed_as_a_header_name_never_reaches_the_model() -> TestResult {
        let root = TempDir::new("http-header-name-canary")?;
        let artifacts = TempDir::new("http-header-name-canary-artifacts")?;
        // A canary with a shape no pattern knows: only the registration sees it.
        let canary = "canary-7d6e5f4a3b2c1d0e";
        let name = format!("x-{canary}");
        let headers = vec![
            (name.clone(), "1".to_owned()),
            ("content-type".to_owned(), "text/plain".to_owned()),
        ];
        let (rendered, answer) = bridge_answer(&root, &artifacts, headers, Some(canary))?;

        assert_eq!(
            answer["headers"][MARKER], "1",
            "a name carrying a registered credential becomes the marker, not a key: {answer}"
        );
        assert_eq!(
            answer["headers"]["content-type"], "text/plain",
            "an ordinary header name is unchanged"
        );
        for text in [canary, name.as_str()] {
            assert!(
                !answer.to_string().contains(text),
                "the credential does not survive as a header name: {answer}"
            );
        }
        let debug = format!("{rendered:?}");
        for text in [canary, name.as_str()] {
            assert!(
                !debug.contains(text),
                "the Debug rendering prints no header text: {debug}"
            );
        }
        assert!(
            !format!("{:?}", rendered.headers()).contains(canary),
            "the headers' own Debug prints no name: {:?}",
            rendered.headers()
        );
        Ok(())
    }

    #[test]
    fn http_a_header_with_a_control_character_is_refused() -> TestResult {
        let valid = request_headers(&json!({
            "headers": {"x-tab": "one\ttwo"}
        }))?;
        assert_eq!(
            valid.get("x-tab"),
            Some("one\ttwo"),
            "a tab is a legal field value"
        );

        let refused = request_headers(&json!({
            "headers": {"x-test": "line-one\nforged: yes"}
        }))
        .err()
        .ok_or("a value carrying a newline was accepted")?;
        assert_eq!(
            refused.code(),
            ErrorCode::ToolInvalidArgument,
            "{}",
            refused.message()
        );
        assert!(
            refused.message().contains("valid HTTP field"),
            "the refusal says what the header broke: {}",
            refused.message()
        );
        assert!(
            !refused.message().contains("forged"),
            "the refusal does not quote the value: {}",
            refused.message()
        );
        Ok(())
    }

    #[test]
    fn http_a_non_string_header_value_does_not_quote_its_name() -> TestResult {
        for name in ["x-evil\nforged: yes", "x-canary-7d6e5f4a3b2c1d0e"] {
            let mut entries = Map::new();
            entries.insert(name.to_owned(), Value::from(7));
            let refused = request_headers(&json!({"headers": entries}))
                .err()
                .ok_or("a non-string header value was accepted")?;
            assert_eq!(
                refused.code(),
                ErrorCode::ToolInvalidArgument,
                "{}",
                refused.message()
            );
            let sentence = refused.message();
            assert!(
                !sentence.contains(name),
                "the refusal does not quote the caller's name: {sentence:?}"
            );
            assert!(
                !sentence.contains("forged"),
                "a newline in the name cannot forge a line: {sentence:?}"
            );
            assert!(
                !sentence.contains("canary-7d6e5f4a3b2c1d0e"),
                "a name-shaped credential is not echoed: {sentence:?}"
            );
            assert!(
                !sentence.contains('\n'),
                "the refusal is one line: {sentence:?}"
            );
            assert!(
                sentence.contains("not a string"),
                "the refusal names the type it wanted: {sentence}"
            );
        }
        Ok(())
    }

    /// A body carrying a registered credential is refused, and no artifact is
    /// created.
    ///
    /// A body is the payload, so masking it would corrupt the answer: the client
    /// refuses instead, before it creates the file. The surface lends its filter
    /// to the client on the same call, which is what makes a registration made
    /// here reach the writer.
    #[test]
    fn http_a_body_carrying_a_registered_credential_is_refused() -> TestResult {
        let root = TempDir::new("http-body-canary")?;
        let artifacts = TempDir::new("http-body-canary-artifacts")?;
        let canary = "canary-7d6e5f4a3b2c1d0e";
        let body = format!("the server says: {canary}");

        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(
            Arc::clone(&calls),
            paths,
            200,
            vec![
                ("content-type".to_owned(), "text/plain".to_owned()),
                ("x-trace-id".to_owned(), canary.to_owned()),
            ],
            body.as_bytes(),
        );
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let http = allow_net(&root, client, Pattern::any())?.with_credential(&Secret::new(canary));

        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &http)?;
        let (mut event, context) = setup()?;
        event.arguments = json!({"method": "GET", "url": "http://example.com/api"});
        let refusal = bridge
            .call(&event, &context)
            .err()
            .ok_or("a body carrying a registered credential was accepted")?;

        assert_eq!(refusal.code.as_str(), "net.body_refused");
        assert_eq!(refusal.details["host"], "example.com");
        assert!(
            !refusal.message.contains(canary),
            "the refusal quotes the credential: {}",
            refusal.message
        );
        assert!(
            !refusal.message.contains("the server says"),
            "the refusal quotes the body: {}",
            refusal.message
        );
        assert!(
            refusal.message.contains("credential") && refusal.message.contains("not written"),
            "the refusal says what happened to the body: {}",
            refusal.message
        );
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "the request left; it is the body that was refused"
        );
        assert_eq!(
            std::fs::read_dir(artifacts.path())?.count(),
            0,
            "a refused body creates no artifact, not even an empty one"
        );
        Ok(())
    }

    /// The control: the same body with no registration is written as it arrived.
    ///
    /// Without this, the refusal above would pass for a surface that refuses
    /// every body.
    #[test]
    fn http_a_body_with_no_registered_credential_is_written_byte_for_byte() -> TestResult {
        let root = TempDir::new("http-body-control")?;
        let artifacts = TempDir::new("http-body-control-artifacts")?;
        let canary = "canary-7d6e5f4a3b2c1d0e";
        let body = format!("the server says: {canary}");

        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(
            calls,
            paths,
            200,
            vec![("content-type".to_owned(), "text/plain".to_owned())],
            body.as_bytes(),
        );
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let http = allow_net(&root, client, Pattern::any())?;

        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &http)?;
        let (mut event, context) = setup()?;
        event.arguments = json!({"method": "GET", "url": "http://example.com/api"});
        let answer = bridge.call(&event, &context)?;

        assert_eq!(answer["status"], 200);
        let path = answer["body"]["path"]
            .as_str()
            .ok_or("the answer must name its artifact")?;
        assert_eq!(answer["body"]["bytes"], body.len());
        assert_eq!(
            std::fs::read(path)?,
            body.as_bytes(),
            "the artifact is the server's bytes, not a rewrite"
        );
        Ok(())
    }

    /// A body that only *looks* like a credential is written: a surface with
    /// nothing registered for it must not turn a documented header into a
    /// refusal.
    ///
    /// This is the case that keeps the predicate registration-only. `automata-docs`
    /// calls the client with a filter that knows no values, and a page showing
    /// an `Authorization` header is an answer, not a leak. The surface here
    /// registers an unrelated value, so a non-empty filter is not the reason
    /// the body passes either.
    #[test]
    fn http_a_pattern_shaped_body_with_nothing_registered_is_written() -> TestResult {
        let root = TempDir::new("http-body-pattern")?;
        let artifacts = TempDir::new("http-body-pattern-artifacts")?;
        let body = "the docs say: Authorization: Bearer abcdefghijklmnop is required";
        let registered = "canary-9f3c2a1b0d8e7f60";
        assert!(
            !body.contains(registered),
            "the body must not carry the registered value"
        );

        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(
            calls,
            paths,
            200,
            vec![("content-type".to_owned(), "text/plain".to_owned())],
            body.as_bytes(),
        );
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let http =
            allow_net(&root, client, Pattern::any())?.with_credential(&Secret::new(registered));

        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &http)?;
        let (mut event, context) = setup()?;
        event.arguments = json!({"method": "GET", "url": "http://example.com/api"});
        let answer = bridge.call(&event, &context)?;

        assert_eq!(answer["status"], 200);
        let path = answer["body"]["path"]
            .as_str()
            .ok_or("the answer must name its artifact")?;
        assert_eq!(answer["body"]["bytes"], body.len());
        assert_eq!(
            std::fs::read(path)?,
            body.as_bytes(),
            "a pattern-shaped body is not a registered credential"
        );
        Ok(())
    }

    /// The proof over a real socket: a listener's body carrying the registered
    /// canary is refused with no artifact, and the same body without a
    /// registration is written byte for byte.
    ///
    /// The scripted transports prove the writer alone; this proves the whole
    /// path, `reqwest` included, because the proof the item asks for is a
    /// listener.
    #[test]
    fn http_a_listeners_body_carrying_a_registered_credential_is_refused() -> TestResult {
        let root = TempDir::new("http-listener-canary")?;
        let canary = "canary-7d6e5f4a3b2c1d0e";
        let body = format!("the server says: {canary}");

        // The refusal: the canary is registered with the surface.
        let artifacts = TempDir::new("http-listener-canary-refused")?;
        let (port, server) = serve_once(body.clone())?;
        let policy = NetPolicy::deny_all()
            .allow(AllowRule::host("127.0.0.1")?.port(port))
            .allow_http()
            .allow_method(Method::Get);
        let client = Client::new(policy, NetworkMode::On, artifacts.path())?
            .with_ip_policy(IpPolicy::with_loopback());
        let http = allow_net(
            &root,
            client,
            Pattern::exact(&format!("http://127.0.0.1:{port}/api")),
        )?
        .with_credential(&Secret::new(canary));

        let url = format!("http://127.0.0.1:{port}/api");
        let refused = http
            .send(&NetRequest::get(&url))
            .err()
            .ok_or("a listener's body carrying a registered credential was written")?;
        match &refused {
            HttpError::Net {
                error: NetError::BodyCarriesCredential { host },
                ..
            } => assert_eq!(host.as_str(), "127.0.0.1"),
            other => {
                return Err(format!("expected the client's body refusal, got {other:?}").into());
            }
        }
        let rendered = refused.to_string();
        assert!(
            !rendered.contains(canary),
            "the refusal quotes the canary: {rendered}"
        );
        assert!(
            !rendered.contains("the server says"),
            "the refusal quotes the body: {rendered}"
        );
        assert!(
            rendered.contains("credential") && rendered.contains("not written"),
            "the refusal says what happened to the body: {rendered}"
        );
        assert_eq!(
            std::fs::read_dir(artifacts.path())?.count(),
            0,
            "a refused body leaves no artifact"
        );
        server
            .join()
            .map_err(|_| "the listener thread panicked")??;

        // The control: the same bytes, and nothing registered.
        let artifacts = TempDir::new("http-listener-canary-control")?;
        let (port, server) = serve_once(body.clone())?;
        let policy = NetPolicy::deny_all()
            .allow(AllowRule::host("127.0.0.1")?.port(port))
            .allow_http()
            .allow_method(Method::Get);
        let client = Client::new(policy, NetworkMode::On, artifacts.path())?
            .with_ip_policy(IpPolicy::with_loopback());
        let http = allow_net(
            &root,
            client,
            Pattern::exact(&format!("http://127.0.0.1:{port}/api")),
        )?;
        let url = format!("http://127.0.0.1:{port}/api");
        let answer = http.send(&NetRequest::get(&url))?;
        assert_eq!(answer.body().len(), body.len() as u64);
        assert_eq!(
            std::fs::read(answer.body().path())?,
            body.as_bytes(),
            "the same body with no registration is written byte for byte"
        );
        server
            .join()
            .map_err(|_| "the listener thread panicked")??;
        Ok(())
    }

    #[test]
    fn http_a_private_address_is_refused_through_the_tool_by_the_client() -> TestResult {
        let root = TempDir::new("http-private")?;
        let artifacts = TempDir::new("http-private-artifacts")?;
        let policy = NetPolicy::deny_all()
            .allow(AllowRule::host("10.0.0.1")?.port(80))
            .allow_http()
            .allow_method(Method::Get);
        let client = Client::new(policy, NetworkMode::On, artifacts.path())?;
        let http = allow_net(&root, client, Pattern::any())?;

        // The library call keeps the client's typed refusal, so a caller can
        // match the variant rather than reading a sentence.
        let refused = http
            .send(&NetRequest::get("http://10.0.0.1/"))
            .err()
            .ok_or("a private address was fetched")?;
        match refused {
            HttpError::Net {
                host: Some(host),
                error: NetError::AddressDenied { host: refused, .. },
            } => {
                assert_eq!(host, "10.0.0.1");
                assert_eq!(refused, "10.0.0.1");
            }
            other => {
                return Err(format!("expected the client's address refusal, got {other:?}").into());
            }
        }

        // Through the tool it is the same refusal, carrying the client's code
        // and the host the model named.
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &http)?;
        let (mut event, context) = setup()?;
        event.arguments = json!({"method": "GET", "url": "http://10.0.0.1/"});
        let refusal = bridge
            .call(&event, &context)
            .err()
            .ok_or("a private address was fetched through the tool")?;
        assert_eq!(refusal.code.as_str(), "net.blocked");
        assert_eq!(refusal.details["host"], "10.0.0.1");
        assert_eq!(refusal.details["code"], "net.blocked");
        assert!(
            refusal.message.contains("10.0.0.1"),
            "the refusal names the host: {}",
            refusal.message
        );
        assert!(
            refusal.message.contains("private"),
            "the refusal names the address class: {}",
            refusal.message
        );
        assert_eq!(
            std::fs::read_dir(artifacts.path())?.count(),
            0,
            "a refusal leaves no artifact behind"
        );
        Ok(())
    }

    #[test]
    fn http_the_broker_is_asked_before_the_request_leaves() -> TestResult {
        let root = TempDir::new("http-broker")?;
        let artifacts = TempDir::new("http-broker-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        let client = scripted_client(&artifacts, "example.com", transport)?;
        // No policy at all: the network class defaults to deny.
        let http = Http::new(Broker::new(root.path())?, client);

        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &http)?;
        let (mut event, context) = setup()?;
        event.arguments = json!({"method": "GET", "url": "http://example.com/api"});
        let refusal = bridge
            .call(&event, &context)
            .err()
            .ok_or("an unpermitted request was sent")?;

        assert_eq!(refusal.code.as_str(), "permission.denied");
        assert_eq!(refusal.details["action"], "net.http");
        assert_eq!(
            refusal.details["resource"], "http://example.com:80/api",
            "the resource is the parsed target, not the raw URL"
        );
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "the broker is asked before the client is called"
        );
        assert_eq!(
            std::fs::read_dir(artifacts.path())?.count(),
            0,
            "a broker refusal writes no artifact"
        );
        Ok(())
    }

    #[test]
    fn http_the_resource_is_the_host_and_path_and_never_the_raw_url() -> TestResult {
        let root = TempDir::new("http-resource")?;
        let artifacts = TempDir::new("http-resource-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(
            calls.clone(),
            paths.clone(),
            200,
            vec![("content-type".to_owned(), "text/plain".to_owned())],
            b"ok",
        );
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let http = allow_net(&root, client, Pattern::prefix("http://example.com:80/api"))?;

        // The query is not part of the resource, so the prefix grant releases
        // it while the request still carries it to the wire.
        let answer = http.send(&NetRequest::get(
            "http://example.com/api/v1?token=canary-9f8e7d6c",
        ))?;
        assert_eq!(answer.status(), 200);
        assert!(answer.is_success());
        assert_eq!(answer.headers().get("content-type"), Some("text/plain"));
        assert_eq!(answer.body().len(), 2);
        let recorded = paths
            .lock()
            .map_err(|_| "the test's path recorder was poisoned")?
            .clone();
        assert_eq!(recorded, vec!["/api/v1?token=canary-9f8e7d6c"]);

        // A path outside the prefix is refused with the resource, and the
        // token in the query reaches neither the message nor the details.
        let refused = http
            .send(&NetRequest::get(
                "http://example.com/other?token=canary-9f8e7d6c",
            ))
            .err()
            .ok_or("a path outside the granted prefix was sent")?;
        match refused {
            HttpError::Permission(refusal) => {
                assert_eq!(refusal.code().as_str(), "permission.denied");
                assert_eq!(refusal.details()["resource"], "http://example.com:80/other");
                assert!(
                    !refusal.message().contains("canary-9f8e7d6c"),
                    "the raw query is not in the refusal: {}",
                    refusal.message()
                );
            }
            other @ HttpError::Net { .. } => {
                return Err(format!("expected a permission refusal, got {other:?}").into());
            }
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "only the allowed request reached the transport"
        );
        Ok(())
    }

    #[test]
    fn http_the_clients_path_refusal_never_carries_the_query() -> TestResult {
        let root = TempDir::new("http-client-path")?;
        let artifacts = TempDir::new("http-client-path-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        // The broker allows everything, so the refusal below is the client's
        // own allowlist: the surface must not print the query it carries.
        let policy = NetPolicy::deny_all()
            .allow(AllowRule::host("example.com")?.path_prefix("/api"))
            .allow_http()
            .allow_method(Method::Get);
        let client = Client::new(policy, NetworkMode::On, artifacts.path())?
            .with_resolver(public_resolver())
            .with_transport(transport);
        let http = allow_net(&root, client, Pattern::any())?;

        let canary = "canary-7d6e5f4a3b2c1d0e";
        let refused = http
            .send(&NetRequest::get(&format!(
                "http://example.com/other?token={canary}"
            )))
            .err()
            .ok_or("a path outside the client's prefix was sent")?;
        match refused {
            HttpError::Net {
                error: NetError::PathDenied { path, prefix, .. },
                ..
            } => {
                assert_eq!(path, "/other", "the client's path check is query-free");
                assert_eq!(prefix, "/api");
            }
            other => {
                return Err(format!("expected the client's path refusal, got {other:?}").into());
            }
        }
        let rendered = match http.send(&NetRequest::get(&format!(
            "http://example.com/other?token={canary}"
        ))) {
            Err(error) => error.to_string(),
            Ok(_) => return Err("the second attempt was sent".into()),
        };
        assert!(
            !rendered.contains(canary),
            "the refusal carries no query token: {rendered}"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[test]
    fn http_a_malformed_url_refusal_carries_no_query_token() -> TestResult {
        let root = TempDir::new("http-malformed-url")?;
        let artifacts = TempDir::new("http-malformed-url-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let canary = "canary-7d6e5f4a3b2c1d0e";
        let http = allow_net(&root, client, Pattern::any())?.with_credential(&Secret::new(canary));

        // The port is invalid, so `Target::parse` refuses before the broker.
        // The canary is in the path as well as the query, so the assertion
        // proves both halves: the query is gone from the target, and the
        // surface's filter redacts the value that remains.
        let url = format!("https://example.com:bad/x/{canary}?q={canary}");
        let refused = http
            .send(&NetRequest::get(&url))
            .err()
            .ok_or("a malformed URL was sent")?;
        match &refused {
            HttpError::Net {
                host,
                error: NetError::Malformed { target, .. },
            } => {
                assert!(host.is_none(), "a malformed URL names no host");
                assert!(
                    !target.contains("?q="),
                    "the refusal does not quote the query: {target}"
                );
                assert!(
                    !target.contains(canary),
                    "the registered value in the path is redacted: {target}"
                );
                assert!(
                    target.contains(MARKER),
                    "the redaction is the whole marker: {target}"
                );
            }
            other => {
                return Err(format!("expected a malformed refusal, got {other:?}").into());
            }
        }
        let rendered = refused.to_string();
        assert!(
            !rendered.contains(canary),
            "the refusal carries no canary: {rendered}"
        );
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "a parse refusal never reaches the transport"
        );
        Ok(())
    }

    #[test]
    fn http_a_method_the_client_policy_denies_is_the_clients_refusal() -> TestResult {
        let root = TempDir::new("http-method")?;
        let artifacts = TempDir::new("http-method-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        // The scripted client allows GET only.
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let http = allow_net(&root, client, Pattern::any())?;

        let refused = http
            .send(&NetRequest::new(Method::Post, "http://example.com/api"))
            .err()
            .ok_or("a method the client policy denies was sent")?;
        match refused {
            HttpError::Net {
                error: NetError::MethodDenied { method },
                ..
            } => assert_eq!(method, "POST"),
            other => {
                return Err(format!("expected the client's method refusal, got {other:?}").into());
            }
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "the surface does not re-check the method; the client refuses it"
        );
        Ok(())
    }

    #[test]
    fn http_an_ask_is_denied_and_no_capability_waits_for_a_human() -> TestResult {
        let root = TempDir::new("http-ask")?;
        let artifacts = TempDir::new("http-ask-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::NetHttp,
                Pattern::any(),
                Decision::Ask,
                Scope::Workspace,
            )],
        )?;
        let http = Http::new(Broker::new(root.path())?.with_policy(policy), client);

        // No client: an ask with nobody to answer it is a timeout, not a
        // prompt into the void.
        let refused = http
            .send(&NetRequest::get("http://example.com/api"))
            .err()
            .ok_or("an ask was sent")?;
        match refused {
            HttpError::Permission(refusal) => {
                assert_eq!(refusal.code().as_str(), "permission.ask_timeout");
            }
            other @ HttpError::Net { .. } => {
                return Err(format!("expected an ask timeout, got {other:?}").into());
            }
        }

        // A connected client still cannot be waited on: the capability is
        // synchronous, so the ask is a denial that says why.
        let refused = http
            .with_client(true)
            .send(&NetRequest::get("http://example.com/api"))
            .err()
            .ok_or("an ask was sent with a client connected")?;
        match refused {
            HttpError::Permission(refusal) => {
                assert_eq!(refusal.code().as_str(), "permission.denied");
                assert!(
                    refusal.message().contains("cannot wait for a human"),
                    "{}",
                    refusal.message()
                );
            }
            other @ HttpError::Net { .. } => {
                return Err(format!("expected a denial, not an ask, got {other:?}").into());
            }
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "an ask never reaches the client"
        );
        Ok(())
    }

    #[derive(Debug)]
    struct ScriptedAsker {
        calls: Arc<AtomicUsize>,
        outcome: PermissionOutcome,
    }

    impl PermissionAsker for ScriptedAsker {
        fn ask(
            &self,
            _action: &str,
            _resource: &str,
            _request: &PermissionRequest,
        ) -> PermissionOutcome {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.outcome
        }
    }

    #[test]
    fn http_an_interactive_asker_can_allow_or_time_out_an_ask() -> TestResult {
        let root = TempDir::new("http-asker")?;
        let artifacts = TempDir::new("http-asker-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::NetHttp,
                Pattern::any(),
                Decision::Ask,
                Scope::Workspace,
            )],
        )?;
        let asker_calls = Arc::new(AtomicUsize::new(0));
        let http = Http::new(
            Broker::new(root.path())?.with_policy(policy.clone()),
            client,
        )
        .with_permission_asker(Arc::new(ScriptedAsker {
            calls: asker_calls.clone(),
            outcome: PermissionOutcome::Once,
        }));
        let answer = http.send(&NetRequest::get("http://example.com/api"))?;
        assert_eq!(answer.status(), 200);
        assert_eq!(asker_calls.load(Ordering::Relaxed), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let asker_calls = Arc::new(AtomicUsize::new(0));
        let denied = Http::new(Broker::new(root.path())?.with_policy(policy), client)
            .with_permission_asker(Arc::new(ScriptedAsker {
                calls: asker_calls.clone(),
                outcome: PermissionOutcome::Timeout,
            }))
            .send(&NetRequest::get("http://example.com/api"))
            .err()
            .ok_or("a timed-out ask was sent")?;
        match denied {
            HttpError::Permission(refusal) => {
                assert_eq!(refusal.code().as_str(), "permission.ask_timeout");
            }
            other @ HttpError::Net { .. } => {
                return Err(format!("expected ask timeout, got {other:?}").into());
            }
        }
        assert_eq!(asker_calls.load(Ordering::Relaxed), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[test]
    fn http_a_once_grant_releases_an_ask_and_a_spent_grant_does_not() -> TestResult {
        let root = TempDir::new("http-grant")?;
        let artifacts = TempDir::new("http-grant-artifacts")?;
        let calls = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::NetHttp,
                Pattern::any(),
                Decision::Ask,
                Scope::Workspace,
            )],
        )?;
        let resource = Resource::Network(NetworkTarget::parse("http://example.com:80/api")?);
        let grant = Grant::once(Action::NetHttp, &resource, 1_000, 60_000);
        let broker = Broker::new(root.path())?
            .with_policy(policy)
            .with_grant(grant.clone());

        // The grant is valid at the instant the surface decides at, so it
        // releases the ask and the request reaches the transport.
        let transport =
            RecordingTransport::new(calls.clone(), paths.clone(), 200, Vec::new(), b"ok");
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let answer = Http::new(broker.clone(), client)
            .with_instant(1_000)
            .send(&NetRequest::get("http://example.com/api"))?;
        assert_eq!(answer.status(), 200);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "the grant released the ask"
        );

        // The same grant, recorded as spent, no longer applies.
        let transport = RecordingTransport::new(calls.clone(), paths, 200, Vec::new(), b"ok");
        let client = scripted_client(&artifacts, "example.com", transport)?;
        let refused = Http::new(broker, client)
            .with_instant(1_000)
            .with_consumed(Consumed::of([grant.id()]))
            .send(&NetRequest::get("http://example.com/api"))
            .err()
            .ok_or("a spent grant released an ask")?;
        match refused {
            HttpError::Permission(refusal) => {
                assert_eq!(refusal.code().as_str(), "permission.ask_timeout");
            }
            other @ HttpError::Net { .. } => {
                return Err(format!("expected an ask timeout, got {other:?}").into());
            }
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "the spent grant did not reach the transport"
        );
        Ok(())
    }

    #[test]
    fn http_open_builds_the_client_and_its_artifact_directory() -> TestResult {
        let root = TempDir::new("http-open")?;
        let artifacts = root.join("artifacts");
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::NetHttp,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let http = Http::open(
            root.path(),
            NetPolicy::deny_all(),
            NetworkMode::Off,
            &artifacts,
        )?
        .with_policy(policy);
        assert_eq!(
            http.broker().root(),
            root.path().canonicalize()?.as_path(),
            "the broker is rooted where the surface said it would be"
        );
        assert!(
            artifacts.is_dir(),
            "the client creates its artifact directory"
        );

        // The broker allows it, so the refusal is the client's mode: off means
        // no request at all.
        let refused = http
            .send(&NetRequest::get("https://example.com/"))
            .err()
            .ok_or("off mode sent a request")?;
        match refused {
            HttpError::Net {
                error: NetError::NetworkOff,
                ..
            } => {}
            other => return Err(format!("expected a network-off refusal, got {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn http_the_clients_other_codes_keep_the_documents_class() -> TestResult {
        let root = TempDir::new("http-codes")?;
        let artifacts = TempDir::new("http-codes-artifacts")?;
        let cases = [
            (
                NetError::DnsFailed {
                    host: "example.com".to_owned(),
                    message: "it resolved to no address".to_owned(),
                },
                "net.dns_failed",
                true,
            ),
            (
                NetError::Timeout {
                    host: "example.com".to_owned(),
                    limit_ms: 30_000,
                },
                "net.timeout",
                true,
            ),
            (
                NetError::Transport {
                    host: "example.com".to_owned(),
                    message: "the connection was reset".to_owned(),
                },
                "internal.unexpected",
                false,
            ),
        ];
        for (error, code, retryable) in cases {
            let policy = NetPolicy::deny_all()
                .allow(AllowRule::host("example.com")?)
                .allow_http()
                .allow_method(Method::Get);
            let client = Client::new(policy, NetworkMode::On, artifacts.path())?
                .with_resolver(public_resolver())
                .with_transport(Arc::new(FailingTransport(error)));
            let http = allow_net(&root, client, Pattern::any())?;
            let refused = http
                .send(&NetRequest::get("http://example.com/api"))
                .err()
                .ok_or("a failing transport answered")?;
            let envelope = refused.envelope();
            assert_eq!(envelope.code.as_str(), code, "{}", envelope.message);
            assert_eq!(
                envelope.retryable(),
                retryable,
                "`{code}` derives retryable from its class"
            );
        }
        Ok(())
    }

    #[test]
    fn http_declares_one_nondeterministic_capability() -> TestResult {
        let schemas = schemas()?;
        assert_eq!(schemas.len(), 1, "one request capability");
        let schema = &schemas[0];
        assert_eq!(schema.name, REQUEST);
        assert_eq!(schema.determinism, Determinism::Nondeterministic);
        assert_eq!(schema.accepted(), "method, url, headers, body");
        assert!(
            schema.docstring.len() > schema.summary.len(),
            "the long help says more than the catalog line"
        );
        assert_ne!(schema.returns_doc, "");
        Ok(())
    }
}
