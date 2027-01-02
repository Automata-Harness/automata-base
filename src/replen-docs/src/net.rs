//! The one transport: `replen-net`'s client, read back from its artifact.
//!
//! R2.7 built one HTTP surface for this tree - host policy, SSRF protection,
//! redirect re-checks, response caps and redaction - and this is its first
//! consumer. There is no second client here: [`NetTransport`] holds a
//! [`crate::replen_net::Client`] the caller configured (policy, network mode and artifact
//! directory) and turns one `send` into the bytes a [`crate::replen_docs::DocumentSource`]
//! expects.
//!
//! The client writes a response body to an artifact rather than into memory, so
//! the last step is reading that file. That is the client's design and not
//! something this crate overrides: a body in memory is the failure `replen-net` was
//! written against.
//!
//! # What this module does not decide
//!
//! It does not choose the host allowlist, the network mode or the deadline. The
//! caller builds the client, because those are permission-model decisions and
//! this crate is an ingester. The URL is docs.rs's and is built in
//! [`crate::replen_docs::source`]; a client whose policy does not allow docs.rs refuses the
//! request before this module sees an answer, which is the correct order.

use crate::replen_net::{Client, Request};

use crate::replen_docs::source::{DocsTransport, TransportError};

/// A transport over `replen-net`'s one client.
pub struct NetTransport {
    client: Client,
}

impl NetTransport {
    /// Wrap a client the caller configured.
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self { client }
    }

    /// The client, for a caller that wants to inspect its mode or policy.
    #[must_use]
    pub const fn client(&self) -> &Client {
        &self.client
    }
}

impl DocsTransport for NetTransport {
    fn get(&self, url: &str) -> Result<Vec<u8>, TransportError> {
        let response = self
            .client
            .send(&Request::get(url))
            .map_err(|error| TransportError::failed(url, error.to_string()))?;
        if !response.is_success() {
            // A 404 becomes `NoDocumentation` in the source; every other status
            // becomes an unreachable source. The status is carried either way,
            // because the reader has to know which one to retry.
            return Err(TransportError::status(url, response.status()));
        }
        std::fs::read(response.body().path()).map_err(|error| {
            TransportError::failed(
                url,
                format!(
                    "the response artifact {} cannot be read: {error}",
                    response.body().path().display()
                ),
            )
        })
    }
}
