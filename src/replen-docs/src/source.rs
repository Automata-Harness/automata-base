//! Where a document comes from: the source trait, the docs.rs endpoint, and the
//! transport seam.
//!
//! # The one HTTP path
//!
//! This module contains no socket, no HTTP parser and no TLS. It builds the URL
//! docs.rs serves a crate version's rustdoc JSON at and hands it to a
//! [`DocsTransport`]. `replen-net` is the only HTTP client in this tree (R2.7), and
//! [`crate::replen_docs::NetTransport`] is the transport that carries the bytes over it; the
//! trait exists so the fetch can be driven by a scripted transport in a test
//! without a socket, and so no second client is invented to make this crate look
//! complete.
//!
//! # Why an unavailable document is not an error
//!
//! A crate may have no published rustdoc JSON: docs.rs fails to build some
//! crates, and an old release may predate the format. That is a fact about the
//! dependency, not a defect in the ingester, so it becomes a typed
//! [`SourceError::NoDocumentation`] and the ingester records `unavailable` with
//! the reason. A malformed answer and a dead network are kept distinct from it,
//! because the reader has to know which one to retry.
//!
//! # The body is a zstd frame
//!
//! The successful endpoint answers `content-type: application/zstd`, and the
//! bytes are a `.json.zst` document. This module does not decompress them: it
//! hands the body to [`Document::from_bytes`], which recognises the frame and
//! decodes it before the JSON reader. The version this source passes down is a
//! fallback only; the document's own `crate_version` wins, so the versioned row
//! reports what the body said rather than what the lockfile hoped.

use crate::replen_docs::document::Document;
use crate::replen_docs::error::SourceError;
use crate::replen_docs::lockfile::PackageId;

/// A documentation source for a pinned package.
pub trait DocumentSource {
    /// The document for exactly this package version.
    ///
    /// # Errors
    ///
    /// A typed [`SourceError`]: no document published, the source unreachable,
    /// the identity not safe to put in a URL, or an answer that is not rustdoc
    /// JSON.
    fn document(&self, package: &PackageId) -> Result<Document, SourceError>;
}

/// The bytes behind a URL, supplied by whatever HTTP client the caller trusts.
///
/// The trait is deliberately the smallest thing that can fetch: one GET, bytes
/// or a typed failure. It knows nothing about retries, redirects or policy,
/// because those are the client's rules and this crate must not hold a second
/// copy of them.
pub trait DocsTransport {
    /// Fetch `url`, returning the body on success.
    ///
    /// # Errors
    ///
    /// [`TransportError`] carrying the status when there was one, and the
    /// client's reason otherwise.
    fn get(&self, url: &str) -> Result<Vec<u8>, TransportError>;
}

/// Why a transport could not return a body.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TransportError {
    /// The URL the transport was asked for.
    pub url: String,
    /// The HTTP status, when the transport got one.
    pub status: Option<u16>,
    /// The client's reason, or a description of the failure.
    pub reason: String,
}

impl TransportError {
    /// A failed exchange with an HTTP status.
    #[must_use]
    pub fn status(url: impl Into<String>, status: u16) -> Self {
        Self {
            url: url.into(),
            status: Some(status),
            reason: format!("HTTP {status}"),
        }
    }

    /// A failed exchange with no HTTP status: DNS, TLS, timeout, refusal.
    #[must_use]
    pub fn failed(url: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            status: None,
            reason: reason.into(),
        }
    }
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.url, self.reason)
    }
}

impl std::error::Error for TransportError {}

/// The docs.rs source, over an injected transport.
#[derive(Clone, Debug)]
pub struct DocsRs<T> {
    transport: T,
}

impl<T> DocsRs<T> {
    /// A source that fetches through `transport`.
    pub const fn new(transport: T) -> Self {
        Self { transport }
    }

    /// The transport, for a caller that wants it back.
    #[must_use]
    pub const fn transport(&self) -> &T {
        &self.transport
    }
}

/// The docs.rs URL that serves `package`'s rustdoc JSON.
///
/// docs.rs publishes the rustdoc JSON download at
/// `https://docs.rs/crate/<name>/<version>/json`. The endpoint is built here and
/// nowhere else, so a change to it is one edit rather than a second fetch path.
///
/// # Errors
///
/// [`SourceError::InvalidPackage`] when a segment is empty, `.`/`..`, or holds a
/// character that would change the URL's path.
pub fn docs_rs_endpoint(package: &PackageId) -> Result<String, SourceError> {
    let name = safe_segment(&package.name, is_name_character, "package name", package)?;
    let version = safe_segment(
        &package.version,
        is_version_character,
        "package version",
        package,
    )?;
    Ok(format!("https://docs.rs/crate/{name}/{version}/json"))
}

fn safe_segment(
    text: &str,
    allowed: fn(char) -> bool,
    field: &str,
    package: &PackageId,
) -> Result<String, SourceError> {
    let valid = !text.is_empty() && text != "." && text != ".." && text.chars().all(allowed);
    if !valid {
        return Err(SourceError::InvalidPackage {
            package: package.to_string(),
            reason: format!("{field} {text:?} cannot be a URL path segment"),
        });
    }
    Ok(text.to_owned())
}

const fn is_name_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
}

const fn is_version_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '+' | '_')
}

impl<T: DocsTransport> DocumentSource for DocsRs<T> {
    fn document(&self, package: &PackageId) -> Result<Document, SourceError> {
        let url = docs_rs_endpoint(package)?;
        let bytes = self
            .transport
            .get(&url)
            .map_err(|error| match error.status {
                Some(404) => SourceError::NoDocumentation {
                    package: package.to_string(),
                    reason: format!("docs.rs returned 404 for {url}"),
                },
                _ => SourceError::Unreachable {
                    package: package.to_string(),
                    reason: error.to_string(),
                },
            })?;
        Document::from_bytes(&package.version, &bytes).map_err(|error| SourceError::Malformed {
            package: package.to_string(),
            reason: error.to_string(),
        })
    }
}
