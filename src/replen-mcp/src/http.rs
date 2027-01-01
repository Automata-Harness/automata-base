//! Streamable HTTP: one POST per message, a JSON or SSE reply, and the credential
//! rules R2.19 established.
//!
//! MCP's streamable HTTP transport is deliberately boring: the client POSTs one
//! JSON-RPC message to one endpoint, and the endpoint answers either
//! `application/json` with one message or `text/event-stream` with the messages
//! as SSE events. The server may answer with an `Mcp-Session-Id` header on the
//! first response, and every later request echoes it. That is the whole protocol
//! this module implements, and it is one `POST` - not a second framing of MCP.
//!
//! # The socket is not here
//!
//! This crate holds no HTTP client and opens no socket. The exchange is an
//! [`Exchange`], and the only implementation that reaches the network is
//! `replen-net::Client`, which owns the network policy (the scheme and host
//! allowlist, the method set, the request and response caps, the deadline), the
//! SSRF check on the resolver's answer, the pin that closes the window between
//! the check and the dial, and the redaction of its own request lines and
//! refusals. `SPEC.md` and `docs/permissions.md` say the boundary is the broker
//! plus the transport's own policy; a second HTTP implementation here would be a
//! second answer to "may this request leave", which is exactly the drift
//! `replen-net`'s own documentation warns against.
//!
//! Why a trait rather than a field: the exchange is the one thing this crate
//! cannot do itself, and a test answers it with a script. The shipped answer is
//! one `impl Exchange for crate::replen_net::Client` - no wrapper type, because the trait
//! is this crate's and the mapping needs no state.
//!
//! # The credential rules, and the three refusals that hold them
//!
//! 1. A configuration carries a [`Credential`] - a broker key - and never a
//!    token. The transport resolves it **per request**, so a rotated token is
//!    picked up without a restart and no value is ever stored on the transport.
//! 2. A server that declares a credential and cannot resolve it is
//!    [`McpError::SecretMissing`] naming the key. It is not an unauthenticated
//!    request: a 401 in a log is indistinguishable from a wrong token.
//! 3. A credential is never sent over cleartext to a host that is not loopback.
//!    A token on the wire is a token in every proxy between here and there, and
//!    the fix is one character in a URL rather than a policy discussion.
//!
//! A [`crate::replen_mcp::Secret`] value appears in exactly one place in this module: the
//! `authorization` header that `HttpTransport::authorization` builds for
//! [`HttpTransport::send`]. It is not in the [`ExchangeRequest`]'s `Debug`, which
//! prints every header's name and masks **every** value, so a caller that logs
//! the request it is about to make logs markers rather than tokens - including a
//! header some later caller added, which a closed list of names would have
//! printed.
//!
//! Nor does **this crate** create a plain `String` copy of it. The
//! `format!("Bearer {..}")` is moved into a [`HeaderValue`], every header of a
//! request is one, and the buffer is overwritten when the last clone drops -
//! including the clone a recording exchange keeps. The copy that is a plain
//! `String` is `replen_net`'s: its header table is `Vec<(String, String)>`, and the
//! adapter below hands it the value when it builds the client's request. That
//! copy is redaction-safe - `replen-net` prints no header value - and not
//! zeroization-safe: nothing overwrites it. Closing it is a zeroizing header
//! type inside `replen-net`, a change to that crate and not to this one.
//!
//! [`ExchangeResponse`] is the other direction and the one a server controls, so
//! its `Debug` prints no header value and no body either.

use std::collections::VecDeque;

use crate::replen_errors::ErrorCode;
use zeroize::Zeroizing;

use crate::replen_mcp::error::McpError;
use crate::replen_mcp::message::{Message, PROTOCOL_VERSION, ParseError};
use crate::replen_mcp::secret::{Credential, SecretBroker};
use crate::replen_mcp::transport::Transport;

/// One header value: a string that is overwritten when it is dropped.
///
/// Every value in an [`ExchangeRequest`] is one of these, not a `String`, because
/// one of them is the credential's: the `authorization` header this crate builds
/// from a [`crate::replen_mcp::Secret`] is a value no log, no event and no artifact may hold,
/// and a `String` that outlives its use is a copy nobody overwrites. Wrapping
/// every value rather than the one that needs it is deliberate - the type does not
/// know which header carries a credential, and a caller can add `x-api-key` to a
/// request that also carries a bearer token.
///
/// It is `Clone`, because a recorded request is a copy; a clone is a second
/// buffer that zeroizes on its own drop. It has no `Display` and no `Serialize`,
/// and its `Debug` prints a marker rather than the value, so a caller who formats
/// a header gets nothing useful and no secret.
#[derive(Clone)]
pub struct HeaderValue(Zeroizing<String>);

impl HeaderValue {
    /// Wrap one value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The value, for the one place that writes it to a wire.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl AsRef<str> for HeaderValue {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl zeroize::Zeroize for HeaderValue {
    /// Overwrite the value now, rather than waiting for the drop.
    fn zeroize(&mut self) {
        crate::replen_mcp::secret::zeroize_buffer(&mut self.0);
    }
}

impl std::fmt::Debug for HeaderValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// One request the transport hands to the exchange.
#[derive(Clone)]
pub struct ExchangeRequest {
    url: String,
    headers: Vec<(String, HeaderValue)>,
    body: String,
}

impl ExchangeRequest {
    /// A request: the URL, the headers in order, and the JSON body.
    #[must_use]
    pub fn new(url: impl Into<String>, headers: Vec<(String, HeaderValue)>, body: String) -> Self {
        Self {
            url: url.into(),
            headers,
            body,
        }
    }

    /// The endpoint.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The headers, in the order they were added.
    #[must_use]
    pub fn headers(&self) -> &[(String, HeaderValue)] {
        &self.headers
    }

    /// One header's value, by case-insensitive name.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    /// The JSON body.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }
}

impl std::fmt::Debug for ExchangeRequest {
    /// Every header is printed by name, and no value is printed at all.
    ///
    /// A closed list of sensitive names would be a promise this type cannot
    /// keep: a caller can add `x-api-key`, `x-auth-token` or a name nobody
    /// anticipated, and the list would print it. The type does not know which
    /// value a credential, so it prints none of them. A header's *name* is not
    /// sensitive and is the part a reader needs; the URL and the body length
    /// carry the rest of the diagnostic.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: Vec<String> = self
            .headers
            .iter()
            .map(|(name, _value)| format!("{name}: <redacted>"))
            .collect();
        f.debug_struct("ExchangeRequest")
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// What the endpoint answered.
///
/// `Debug` is hand-written for the reason [`ExchangeRequest`]'s is, and the
/// direction is the one a caller does not control: a server sets these headers
/// and this body, so a derived `Debug` would print whatever it sent - a session
/// token in a header, a tool's answer in the body - the moment a daemon logged
/// the response it was about to parse. That is R2.16's two-answers problem one
/// file away from where it was fixed.
///
/// So the status and the body's length print, and no header value and no body
/// does. A reader who needs a value has [`ExchangeResponse::header`] and
/// [`ExchangeResponse::body`], which are named and deliberate.
#[derive(Clone)]
pub struct ExchangeResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl std::fmt::Debug for ExchangeResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: Vec<String> = self
            .headers
            .iter()
            .map(|(name, _value)| format!("{name}: <redacted>"))
            .collect();
        f.debug_struct("ExchangeResponse")
            .field("status", &self.status)
            .field("headers", &headers)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

impl ExchangeResponse {
    /// An answer.
    #[must_use]
    pub fn new(status: u16, headers: Vec<(String, String)>, body: impl Into<String>) -> Self {
        Self {
            status,
            headers,
            body: body.into(),
        }
    }

    /// The status code.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// One header's value, by case-insensitive name.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    /// The body, as bytes the endpoint sent.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }
}

/// Why the exchange refused a request.
///
/// The code is the exchange's own, from `docs/errors.md`: `net.blocked` for a
/// host the policy does not allow, `net.timeout` for a deadline, `net.dns_failed`
/// for a name that did not resolve, `net.body_refused` for a body carrying a
/// registered credential.
#[derive(Debug)]
pub struct ExchangeError {
    code: ErrorCode,
    reason: String,
}

impl ExchangeError {
    /// A refusal with the code the exchange chose.
    #[must_use]
    pub fn new(code: ErrorCode, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }

    /// The code.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        self.code
    }

    /// The reason, which the exchange has already redacted.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

/// The HTTP exchange, as this crate asks it.
pub trait Exchange: Send {
    /// Perform one POST.
    ///
    /// # Errors
    ///
    /// Returns [`ExchangeError`] when the request did not complete: a policy
    /// refusal, a resolution failure, a deadline, or a transport failure.
    fn post(&mut self, request: &ExchangeRequest) -> Result<ExchangeResponse, ExchangeError>;
}

/// The real exchange: `crate::replen_net::Client` owns the policy and the socket, and this
/// `impl` is the whole of the seam.
///
/// There is no wrapper type, and none is needed: [`Exchange`] is declared here,
/// so the orphan rule permits the `impl` on the foreign client, and the mapping
/// carries no state a caller would have to supply. A caller that has the client
/// has the exchange.
///
/// It is no policy of its own: the request is copied into an
/// [`crate::replen_net::Request`] with every header in order, the client sends it, and the
/// answer's headers and body come back as this crate's
/// [`ExchangeResponse`]. Everything that decides *whether* a request may leave -
/// the scheme and host allowlist, the method set, the caps, the deadline, the
/// SSRF check, the pin, the redaction of its own refusals - stays the client's,
/// because a second answer to that question is the drift `replen-net`'s own
/// documentation warns against.
///
/// # The body is an artifact, and this reads it
///
/// `replen_net` writes a response body to a file and hands back its path, because a
/// client that buffered would have to be trusted to have buffered a bounded
/// amount. An MCP reply is one JSON message or one SSE stream, and this crate's
/// transport parses a `&str`, so the adapter reads the artifact the cap already
/// bounded. A body that is not UTF-8 is converted lossily: the replacement
/// character reaches [`crate::replen_mcp::Message::parse`], which refuses it as a malformed
/// frame, and that is the typed refusal at the layer that reads the bytes.
///
/// # The credential, once more
///
/// The `authorization` value is copied into the client's [`crate::replen_net::Headers`],
/// which is a plain `String`. That copy is the boundary's wire form and it is
/// `replen-net`'s, exactly as `replen-provider` states for its own header: the
/// `Secret` this crate built it from zeroizes, and the transient line the client
/// sends does not. Closing that would mean a zeroizing header type inside
/// `replen-net`, which is a change to that crate and not to this one.
impl Exchange for crate::replen_net::Client {
    fn post(&mut self, request: &ExchangeRequest) -> Result<ExchangeResponse, ExchangeError> {
        let mut outgoing =
            crate::replen_net::Request::new(crate::replen_net::Method::Post, request.url());
        for (name, value) in request.headers() {
            outgoing = outgoing.header(name, value.as_str());
        }
        outgoing = outgoing.body(request.body().as_bytes().to_vec());
        let response = self
            .send(&outgoing)
            .map_err(|error| ExchangeError::new(code_of(&error), error.to_string()))?;
        let bytes = std::fs::read(response.body().path()).map_err(|error| {
            ExchangeError::new(
                crate::replen_errors::ErrorCode::InternalUnexpected,
                format!(
                    "the response body artifact {} could not be read: {error}",
                    response.body().path().display()
                ),
            )
        })?;
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        Ok(ExchangeResponse::new(
            response.status(),
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }
}

/// The closed-set code for an `replen-net` refusal.
///
/// [`crate::replen_net::NetError::code`] answers the spelling `docs/errors.md` gives
/// (`net.blocked`, `net.timeout`, `net.dns_failed`, `net.body_refused`,
/// `internal.unexpected`), and [`crate::replen_errors::ErrorCode`] is the same closed set.
/// The fallback is [`crate::replen_errors::ErrorCode::NetBlocked`] rather than
/// `internal.unexpected`: a code this crate cannot read is a refusal to send,
/// and calling it a bug would tell a model to retry it.
fn code_of(error: &crate::replen_net::NetError) -> crate::replen_errors::ErrorCode {
    crate::replen_errors::ErrorCode::parse(error.code())
        .unwrap_or(crate::replen_errors::ErrorCode::NetBlocked)
}

/// A server reached over streamable HTTP.
pub struct HttpTransport {
    server: String,
    url: String,
    exchange: Box<dyn Exchange>,
    broker: Option<Box<dyn SecretBroker>>,
    credential: Option<Credential>,
    session: Option<String>,
    queue: VecDeque<Message>,
}

impl HttpTransport {
    /// A transport for one endpoint.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the URL is not `http://` or `https://`
    /// with a host, because an MCP endpoint is a URL and a transport that
    /// guessed at a bare host would be a transport with a second parser.
    pub fn new(
        server: impl Into<String>,
        url: impl Into<String>,
        exchange: Box<dyn Exchange>,
    ) -> Result<Self, McpError> {
        let server = server.into();
        let url = url.into();
        let (scheme, rest) = url.split_once("://").ok_or_else(|| McpError::Config {
            subject: server.clone(),
            reason: format!("`{url}` is not a URL with a scheme"),
        })?;
        if !matches!(scheme, "http" | "https") || rest.is_empty() {
            return Err(McpError::Config {
                subject: server,
                reason: format!("`{url}` is not an `http` or `https` URL"),
            });
        }
        Ok(Self {
            server,
            url,
            exchange,
            broker: None,
            credential: None,
            session: None,
            queue: VecDeque::new(),
        })
    }

    /// The credential this endpoint requires, named by its broker key.
    #[must_use]
    pub fn with_credential(mut self, credential: Credential) -> Self {
        self.credential = Some(credential);
        self
    }

    /// The broker the credential is resolved from.
    #[must_use]
    pub fn with_broker(mut self, broker: Box<dyn SecretBroker>) -> Self {
        self.broker = Some(broker);
        self
    }

    /// The endpoint.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The session id the server assigned, if any.
    #[must_use]
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// Refuse a credential on a cleartext endpoint that is not loopback.
    fn guard_cleartext(&self) -> Result<(), McpError> {
        let Some(credential) = &self.credential else {
            return Ok(());
        };
        let cleartext = self.url.starts_with("http://");
        if cleartext && !is_loopback(&self.url) {
            return Err(McpError::Config {
                subject: self.server.clone(),
                reason: format!(
                    "the credential `{}` would be sent over cleartext to `{}`; a token on \
                     the wire is a token in every proxy between here and there",
                    credential.key(),
                    self.url
                ),
            });
        }
        Ok(())
    }

    fn authorization(&self) -> Result<Option<HeaderValue>, McpError> {
        let Some(credential) = &self.credential else {
            return Ok(None);
        };
        let Some(broker) = self.broker.as_ref() else {
            return Err(McpError::SecretMissing {
                server: self.server.clone(),
                key: credential.key().to_owned(),
            });
        };
        let secret =
            broker
                .resolve(credential.key())
                .map_err(|_refusal| McpError::SecretMissing {
                    server: self.server.clone(),
                    key: credential.key().to_owned(),
                })?;
        // The `format!` result is *moved* into the zeroizing buffer, not copied:
        // the allocation the `format!` made is the one that is overwritten.
        Ok(Some(HeaderValue::new(format!(
            "Bearer {}",
            secret.expose()
        ))))
    }

    fn request_headers(&self) -> Result<Vec<(String, HeaderValue)>, McpError> {
        let mut headers = vec![
            (
                "content-type".to_owned(),
                HeaderValue::new("application/json"),
            ),
            (
                "accept".to_owned(),
                HeaderValue::new("application/json, text/event-stream"),
            ),
            (
                "mcp-protocol-version".to_owned(),
                HeaderValue::new(PROTOCOL_VERSION),
            ),
        ];
        if let Some(session) = &self.session {
            headers.push((
                "mcp-session-id".to_owned(),
                HeaderValue::new(session.as_str()),
            ));
        }
        if let Some(value) = self.authorization()? {
            headers.push(("authorization".to_owned(), value));
        }
        Ok(headers)
    }

    fn parse_body(&self, response: &ExchangeResponse) -> Result<Vec<Message>, McpError> {
        let content_type = response.header("content-type").unwrap_or_default();
        let parsed = if content_type.starts_with("text/event-stream") {
            parse_sse(response.body())
        } else {
            parse_json(response.body())
        };
        parsed.map_err(|error| McpError::Frame {
            server: self.server.clone(),
            reason: error.to_string(),
        })
    }
}

impl Transport for HttpTransport {
    fn server(&self) -> &str {
        &self.server
    }

    fn send(&mut self, message: &Message) -> Result<(), McpError> {
        self.guard_cleartext()?;
        let headers = self.request_headers()?;
        let body = message.to_value().to_string();
        let request = ExchangeRequest::new(self.url.clone(), headers, body);
        let response = self
            .exchange
            .post(&request)
            .map_err(|error| McpError::Exchange {
                server: self.server.clone(),
                code: error.code(),
                reason: error.reason().to_owned(),
            })?;
        if !(200..300).contains(&response.status()) {
            return Err(McpError::Http {
                server: self.server.clone(),
                status: response.status(),
            });
        }
        if let Some(session) = response.header("mcp-session-id") {
            self.session = Some(session.to_owned());
        }
        let messages = self.parse_body(&response)?;
        self.queue.extend(messages);
        Ok(())
    }

    fn next(&mut self) -> Result<Message, McpError> {
        self.queue.pop_front().ok_or_else(|| McpError::NoReply {
            server: self.server.clone(),
        })
    }

    fn close(&mut self) -> Result<(), McpError> {
        // Nothing is held open: an HTTP exchange is one request. Clearing the
        // queue is the whole close, so a later `next` cannot answer a call that
        // was never made.
        self.queue.clear();
        self.session = None;
        Ok(())
    }
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport")
            .field("server", &self.server)
            .field("url", &self.url)
            .field("session", &self.session)
            .field("credential", &self.credential)
            .finish_non_exhaustive()
    }
}

/// One header's value, by case-insensitive name.
///
/// Generic over the value type because a request's values are [`HeaderValue`]
/// and a response's are plain `String`s: the response's are the server's and are
/// redacted by [`ExchangeResponse`]'s `Debug` instead, and a zeroizing buffer
/// there would protect a value this crate never owns.
fn header<'a, V: AsRef<str>>(headers: &'a [(String, V)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _value)| key.eq_ignore_ascii_case(name))
        .map(|(_key, value)| value.as_ref())
}

/// Whether a URL's host is loopback, by spelling.
///
/// `127.0.0.0/8`, `::1` and `localhost` are the three spellings a local server
/// uses. A name that resolves to loopback is not recognised as one: the check is
/// lexical on purpose, because it must hold before any resolver runs, and a
/// resolver that lies about `notes.example` is the case this is not for.
///
/// `0.0.0.0` is **not** loopback and is not accepted. It is the wildcard
/// address: as a destination it usually reaches the local host, but "usually"
/// is a routing decision made by the kernel on the host that resolves it, not a
/// property of the URL, and a credential must not be released on it.
fn is_loopback(url: &str) -> bool {
    let Some(rest) = url.split_once("://").map(|(_scheme, rest)| rest) else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_user, host)| host);
    let host = if host.starts_with('[') {
        host.split(']')
            .next()
            .unwrap_or_default()
            .trim_start_matches('[')
    } else {
        host.split(':').next().unwrap_or_default()
    };
    matches!(host, "localhost" | "::1" | "127.0.0.1")
        || host
            .strip_prefix("127.")
            .is_some_and(|rest| rest.split('.').count() == 3)
}

/// One JSON body: a single message, or an array of them.
fn parse_json(body: &str) -> Result<Vec<Message>, ParseError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).map_err(ParseError::Json)?;
    match value {
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| Message::parse(&item.to_string()))
            .collect(),
        other => Message::parse(&other.to_string()).map(|message| vec![message]),
    }
}

/// One SSE body: `data:` lines, an event per blank line.
///
/// `event:`, `id:` and `retry:` are not payload, and MCP uses `event: message`
/// for every message it sends. A `data:` value that is not a message is a
/// protocol failure rather than a skipped event: a client that skipped it would
/// wait forever for a reply that arrived.
fn parse_sse(body: &str) -> Result<Vec<Message>, ParseError> {
    let mut messages = Vec::new();
    let mut data: Option<String> = None;
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            if let Some(payload) = data.take() {
                messages.push(Message::parse(&payload)?);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            match data.as_mut() {
                Some(buffer) => {
                    buffer.push('\n');
                    buffer.push_str(rest);
                }
                None => data = Some(rest.to_owned()),
            }
        }
    }
    if let Some(payload) = data.take() {
        messages.push(Message::parse(&payload)?);
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::{ExchangeRequest, ExchangeResponse, HeaderValue, is_loopback};

    #[test]
    fn only_loopback_spellings_are_loopback() {
        for url in [
            "http://127.0.0.1:8765/mcp",
            "http://127.4.5.6/mcp",
            "http://localhost/mcp",
            "http://[::1]:8765/mcp",
        ] {
            assert!(is_loopback(url), "{url} is loopback");
        }
        // `0.0.0.0` is the wildcard address, not loopback: as a destination it
        // usually reaches the local host, and "usually" is a routing decision,
        // not a property of the URL.
        for url in [
            "http://0.0.0.0:8765/mcp",
            "http://notes.example/mcp",
            "http://127.0.0.1.evil.example/mcp",
            "http://localhost.evil.example/mcp",
        ] {
            assert!(!is_loopback(url), "{url} is not loopback");
        }
    }

    /// No header value prints, whatever the header is called.
    ///
    /// A closed list of sensitive names was the earlier answer, and it printed
    /// `x-api-key`: the list is a promise this type cannot keep, because the
    /// caller adds the header. So the value is not in the `Debug` at all.
    #[test]
    fn a_request_debug_prints_header_names_and_no_values() {
        let request = ExchangeRequest::new(
            "https://notes.example/mcp",
            vec![
                (
                    "content-type".to_owned(),
                    HeaderValue::new("application/json"),
                ),
                ("x-api-key".to_owned(), HeaderValue::new("sk-canary-value")),
                (
                    "authorization".to_owned(),
                    HeaderValue::new("Bearer tok-canary"),
                ),
            ],
            "{}".to_owned(),
        );
        let printed = format!("{request:?}");
        assert!(printed.contains("x-api-key"), "{printed}");
        assert!(printed.contains("authorization"), "{printed}");
        assert!(printed.contains("<redacted>"), "{printed}");
        assert!(!printed.contains("sk-canary-value"), "{printed}");
        assert!(!printed.contains("tok-canary"), "{printed}");
        assert!(!printed.contains("application/json"), "{printed}");

        // And the value itself prints as a marker, so a caller who formats a
        // header rather than the request still gets nothing.
        let value = HeaderValue::new("sk-canary-value");
        assert_eq!(format!("{value:?}"), "<redacted>");
    }

    /// A response's `Debug` prints no header value and no body.
    ///
    /// The direction a server controls: it sets the headers and the body, so a
    /// derived `Debug` would print a session token and a tool's answer the moment
    /// a daemon logged the reply it was about to parse. The status and the body's
    /// length are the diagnostics a reader needs and neither is the server's text.
    #[test]
    fn a_response_debug_prints_no_header_value_and_no_body() {
        let response = ExchangeResponse::new(
            200,
            vec![
                ("content-type".to_owned(), "application/json".to_owned()),
                ("mcp-session-id".to_owned(), "sess-canary-1".to_owned()),
                ("set-cookie".to_owned(), "sid=canary-2".to_owned()),
            ],
            r#"{"result":"canary-3"}"#,
        );
        let printed = format!("{response:?}");
        assert!(printed.contains("ExchangeResponse"), "{printed}");
        assert!(printed.contains("mcp-session-id"), "{printed}");
        assert!(printed.contains("set-cookie"), "{printed}");
        assert!(printed.contains("<redacted>"), "{printed}");
        for canary in ["sess-canary-1", "canary-2", "canary-3", "application/json"] {
            assert!(!printed.contains(canary), "{canary} printed: {printed}");
        }
        // The length is the diagnostic that survives, and it is not the body.
        assert!(printed.contains("body_bytes"), "{printed}");
        assert_eq!(response.body(), r#"{"result":"canary-3"}"#);
    }
}
