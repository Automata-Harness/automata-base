//! The one thing the adapter needs from the network, and nothing more.
//!
//! The adapter does not own an HTTP client. What it needs is exactly two
//! things - send these bytes, give me a stream of bytes back - and that is
//! [`Transport`]. The live implementation is [`crate::replen_provider::NetTransport`], which
//! sends through `crate::replen_net::Client`; the daemon owns the network mode and the
//! artifact directory, and the client owns host policy, redirects, proxies,
//! deadlines and the redaction filter. The adapter sees none of that, which is
//! why a second adapter is a second *protocol* rather than a second client.
//!
//! # Why the response is a reader
//!
//! A streaming completion is a stream: the first token arrives long before the
//! last one, and a transport that buffered the whole body would turn a
//! sixty-second answer into a sixty-second silence. [`Response::into_body`] is a
//! `Read` so the adapter can hand it to the parser in whatever pieces the
//! transport produces, and [`crate::replen_provider::testing::ScriptedTransport`] proves the
//! parser survives the worst pieces a real one could produce.
//!
//! The live transport uses `crate::replen_net::Client::send_streaming`, so its
//! pieces arrive while the HTTP body is still being read. The same body is
//! collected for the artifact and checked for the cap and registered
//! credentials before it is released to the parser.
//!
//! # Why the request redacts itself
//!
//! `SPEC.md` section 7.2: a key never appears in a log, in an artifact, or in an
//! error message. A transport error that quotes the request it failed on is the
//! obvious way for one to escape, so [`HttpRequest`]'s `Debug` prints header
//! *names* and never values, and there is no `Display` at all.

use core::fmt;
use std::io::Read;

use crate::replen_provider::error::Error;

/// The HTTP method a provider request uses.
///
/// The adapter builds `POST` requests for completions; discovery reads
/// `GET /models`. The transport keeps the method on the request so the
/// endpoint policy can allow both without a second transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    /// Read a representation.
    Get,
    /// Send a body.
    Post,
}

impl HttpMethod {
    /// The method as it is written on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// A request to send, in the only shape the adapter needs.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    method: HttpMethod,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpRequest {
    /// A `POST` with a body and headers.
    pub fn post(url: impl Into<String>, headers: Vec<(String, String)>, body: Vec<u8>) -> Self {
        Self {
            method: HttpMethod::Post,
            url: url.into(),
            headers,
            body,
        }
    }

    /// A `GET` with headers and no body.
    pub fn get(url: impl Into<String>, headers: Vec<(String, String)>) -> Self {
        Self {
            method: HttpMethod::Get,
            url: url.into(),
            headers,
            body: Vec::new(),
        }
    }

    /// The HTTP method.
    #[must_use]
    pub const fn method(&self) -> HttpMethod {
        self.method
    }

    /// Where it goes.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The headers, in order.
    #[must_use]
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The value of a header, when it is set.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The body as JSON, for a test or a log that wants to read it.
    #[must_use]
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

impl fmt::Debug for HttpRequest {
    /// Names and sizes, never values: a header value is where the key is.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        formatter
            .debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// How an adapter spells its credential in a request header.
///
/// The protocols differ in one detail a request has to carry: the `OI` shape and
/// its compatible servers send `Authorization: Bearer <key>`, while the messages
/// API sends `x-api-key: <key>` and no scheme. The fact belongs to the adapter,
/// so [`crate::replen_provider::AdapterKind::auth`] declares one of these and the transport only
/// writes what it was handed.
///
/// It holds the name and the scheme, never a value. [`Auth::format`] takes a
/// secret and returns the header line the request carries; `Debug` prints the
/// name and the scheme and nothing else, so an `Auth` can be logged.
#[derive(Clone, PartialEq, Eq)]
pub struct Auth {
    name: String,
    scheme: Option<String>,
}

impl Auth {
    /// `Authorization: Bearer <secret>`, the `OI` shape.
    #[must_use]
    pub fn bearer() -> Self {
        Self {
            name: String::from("authorization"),
            scheme: Some(String::from("Bearer")),
        }
    }

    /// `<name>: <secret>`, for a protocol that carries the key in its own
    /// header and uses no scheme.
    #[must_use]
    pub fn header(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            scheme: None,
        }
    }

    /// `<name>: <scheme> <secret>`, for configurable enterprise gateways.
    ///
    /// An empty scheme means raw value (same as [`Auth::header`]).
    #[must_use]
    pub fn with_scheme(name: impl Into<String>, scheme: Option<&str>) -> Self {
        let scheme = scheme.map(str::trim).filter(|value| !value.is_empty());
        Self {
            name: name.into(),
            scheme: scheme.map(str::to_owned),
        }
    }

    /// The header name the credential travels under.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The header value for `secret`.
    ///
    /// The one place a credential becomes a header line. The returned `String`
    /// belongs to the request, not to this type: the client redacts the header
    /// by name and by registered value on every path it controls.
    #[must_use]
    pub fn format(&self, secret: &str) -> String {
        self.scheme
            .as_ref()
            .map_or_else(|| secret.to_owned(), |scheme| format!("{scheme} {secret}"))
    }
}

impl fmt::Debug for Auth {
    /// The name and the scheme. An `Auth` holds no value to print.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Auth")
            .field("name", &self.name)
            .field("scheme", &self.scheme)
            .finish()
    }
}

/// A response, with its body unread.
pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Box<dyn Read + Send>,
}

impl Response {
    /// A response from its parts.
    #[must_use]
    pub fn new(status: u16, headers: Vec<(String, String)>, body: Box<dyn Read + Send>) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// A `200` whose body is `bytes`.
    #[must_use]
    pub fn ok(bytes: Vec<u8>) -> Self {
        Self::new(200, Vec::new(), Box::new(std::io::Cursor::new(bytes)))
    }

    /// The status.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// The headers, in order.
    #[must_use]
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The value of a header, when it is set.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Whether the status is a success.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Take the body.
    #[must_use]
    pub fn into_body(self) -> Box<dyn Read + Send> {
        self.body
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Response")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// Send a request and hand back the bytes that answer it.
///
/// Implemented by [`crate::replen_provider::NetTransport`] over `crate::replen_net::Client`, and by
/// [`crate::replen_provider::testing::ScriptedTransport`] in tests. The live one is the only
/// implementation in this crate that opens a socket, and it opens it through the
/// one approved HTTP surface: the address check, the redirect policy, the caps
/// and the redaction are `replen-net`'s, not this crate's.
pub trait Transport {
    /// Send `request`.
    ///
    /// # Errors
    ///
    /// [`Error::Net`] carries the client's own typed refusal when the live
    /// transport could not send, and [`Error::Transport`] when the bytes arrived
    /// but the body could not be read. A status the provider returned is not an
    /// error here: the adapter decides what a status means, because it is the
    /// adapter that knows which statuses its protocol uses.
    fn send(&self, request: HttpRequest) -> Result<Response, Error>;
}

#[cfg(test)]
mod tests {
    use super::{Auth, HttpRequest};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_auth_header_is_the_scheme_and_the_name_and_no_value() -> Fallible {
        // The protocol's own spelling, declared once and written by the
        // transport: a bearer token for the [OI] shape, a bare key for the
        // messages API.
        let bearer = Auth::bearer();
        assert_eq!(bearer.name(), "authorization");
        assert_eq!(bearer.format("sk-value"), "Bearer sk-value");
        let key = Auth::header("x-api-key");
        assert_eq!(key.name(), "x-api-key");
        assert_eq!(key.format("sk-value"), "sk-value");

        // An `Auth` holds no value, so printing one cannot leak one. The
        // formatted line is the caller's, not this type's.
        let printed = format!("{bearer:?} {key:?}");
        assert!(!printed.contains("sk-value"), "{printed}");
        assert!(printed.contains("authorization"), "{printed}");
        Ok(())
    }

    #[test]
    fn a_request_prints_header_names_and_never_values() -> Fallible {
        let request = HttpRequest::post(
            "https://example/v1/chat/completions",
            vec![(
                String::from("Authorization"),
                String::from("Bearer sk-not-in-this-string"),
            )],
            b"{}".to_vec(),
        );
        let printed = format!("{request:?}");
        assert!(printed.contains("Authorization"), "{printed}");
        assert!(
            !printed.contains("sk-not-in-this-string"),
            "the header value leaked: {printed}"
        );
        Ok(())
    }

    #[test]
    fn a_header_lookup_ignores_case() -> Fallible {
        let request = HttpRequest::post(
            "https://example",
            vec![(
                String::from("Content-Type"),
                String::from("application/json"),
            )],
            Vec::new(),
        );
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.header("x-absent"), None);
        Ok(())
    }

    #[test]
    fn a_body_reads_back_as_json() -> Fallible {
        let request =
            HttpRequest::post("https://example", Vec::new(), br#"{"model":"m"}"#.to_vec());
        assert_eq!(
            request.json().and_then(|value| value.get("model").cloned()),
            Some(serde_json::Value::String(String::from("m")))
        );
        assert_eq!(request.url(), "https://example");
        Ok(())
    }
}
