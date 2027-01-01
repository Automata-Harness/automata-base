//! A request, and where its answer is put.
//!
//! A response body never becomes a `Vec<u8>` in this crate's answer. It becomes
//! a file, because the two things that go wrong with an HTTP client in a daemon
//! are a body nobody bounded and a body nobody can find afterwards. [`Response`]
//! names the file and its length; the caller reads it, indexes it or deletes it.
//!
//! The cap is applied while the bytes arrive: the read loop stops as soon as a
//! chunk takes the total past the cap, so a server that streams forever is
//! stopped at the cap rather than after it. The bytes inside the cap are held in
//! one buffer until the redaction filter has seen them, because a body must not
//! be written before the decision to write it; that buffer is bounded by the
//! same cap, so the bound is the cap and not the server's patience.

use core::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::replen_net::headers::Headers;
use crate::replen_net::policy::Method;

/// What to ask for.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    method: Method,
    url: String,
    headers: Headers,
    /// How many [`Request::header`] calls were refused.
    refused_headers: usize,
    body: Option<Vec<u8>>,
}

impl fmt::Debug for Request {
    /// Renders the request without its credentials.
    ///
    /// A derived `Debug` printed the header values and the body, so
    /// `format!("{:?}", request)` - one `{:?}` in a daemon's log - printed the
    /// `Authorization` header it was built with. The headers render through
    /// [`Headers`]' own redaction, the body is a length, and the URL goes
    /// through the pattern filter, because a token in a query is a credential
    /// too.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = crate::replen_secrets::redact(&self.url);
        let body = self
            .body
            .as_ref()
            .map(|body| format!("{} bytes", body.len()));
        formatter
            .debug_struct("Request")
            .field("method", &self.method)
            .field("url", &url)
            .field("headers", &self.headers)
            .field("refused_headers", &self.refused_headers)
            .field("body", &body)
            .finish()
    }
}

impl Request {
    /// A request with a method and an absolute URL.
    #[must_use]
    pub fn new(method: Method, url: &str) -> Self {
        Self {
            method,
            url: url.to_owned(),
            headers: Headers::new(),
            refused_headers: 0,
            body: None,
        }
    }

    /// A `GET`.
    #[must_use]
    pub fn get(url: &str) -> Self {
        Self::new(Method::Get, url)
    }

    /// Set a header.
    ///
    /// A name or value that is not a valid HTTP field is dropped and counted,
    /// not stored: [`Request::refused_headers`] reports how many, and
    /// [`crate::replen_net::Client`] logs the count at the first hop. A caller that needs a
    /// refusal rather than a drop validates the header before it builds the
    /// request.
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        if !self.headers.insert(name, value) {
            self.refused_headers += 1;
        }
        self
    }

    /// Set the body.
    #[must_use]
    pub fn body(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.body = Some(bytes.into());
        self
    }

    /// The method.
    #[must_use]
    pub const fn method(&self) -> Method {
        self.method
    }

    /// The URL as it was given, unparsed.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The headers.
    #[must_use]
    pub const fn headers(&self) -> &Headers {
        &self.headers
    }

    /// How many headers [`Request::header`] refused to store.
    ///
    /// A field name or value outside the HTTP grammar is dropped rather than
    /// rewritten. The count is the signal: [`crate::replen_net::Client`] logs it, and a
    /// caller can decide to fail the call instead.
    #[must_use]
    pub const fn refused_headers(&self) -> usize {
        self.refused_headers
    }

    /// The body, if there is one.
    #[must_use]
    pub fn body_bytes(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }
}

/// Where a response body was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    path: PathBuf,
    len: u64,
}

impl Artifact {
    /// The file the body is in.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// How many bytes were written.
    #[must_use]
    pub const fn len(&self) -> u64 {
        self.len
    }

    /// Whether the body was empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) const fn new(path: PathBuf, len: u64) -> Self {
        Self { path, len }
    }
}

/// A response whose body is still arriving.
///
/// [`Response`] names an artifact written after the whole body was filtered;
/// this is the same answer before its body has finished arriving. The reader
/// yields bytes while the typed cap and credential checks still apply, and
/// writes the artifact when the body reaches EOF.
pub struct StreamResponse {
    status: u16,
    headers: Headers,
    body: Box<dyn Read + Send>,
}

impl StreamResponse {
    /// Build a streaming response from its parts.
    #[must_use]
    pub fn new(status: u16, headers: Headers, body: Box<dyn Read + Send>) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// The status code.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// The response headers.
    #[must_use]
    pub const fn headers(&self) -> &Headers {
        &self.headers
    }

    /// Take the body reader.
    #[must_use]
    pub fn into_body(self) -> Box<dyn Read + Send> {
        self.body
    }
}

impl fmt::Debug for StreamResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// An answer: a status, the headers, and a body on disk.
///
/// `Debug` is derived, and that is sufficient rather than lazy: the only field
/// that can carry a credential is `headers`, and [`Headers`] renders itself
/// through its own redacting `Debug`. A hand-written impl here printed exactly
/// what the derive prints, so it added a place to drift and no property - the
/// guarantee is `Headers`', not this type's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    status: u16,
    headers: Headers,
    body: Artifact,
}

impl Response {
    /// The status code.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// The response headers.
    #[must_use]
    pub const fn headers(&self) -> &Headers {
        &self.headers
    }

    /// The body on disk.
    #[must_use]
    pub const fn body(&self) -> &Artifact {
        &self.body
    }

    /// Whether the status is 2xx.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub(crate) const fn new(status: u16, headers: Headers, body: Artifact) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Request;

    #[test]
    fn a_refused_header_is_counted_and_a_legal_tab_is_stored() {
        let request = Request::get("https://docs.example.com/x")
            .header("x-evil\nforged: yes", "value")
            .header("x-tab", "one\ttwo");
        assert_eq!(request.refused_headers(), 1);
        assert_eq!(request.headers().get("x-tab"), Some("one\ttwo"));
        assert!(!request.headers().contains("x-evil\nforged: yes"));
        assert_eq!(
            Request::get("https://docs.example.com/x")
                .header("accept", "text/html")
                .refused_headers(),
            0
        );
    }
}
