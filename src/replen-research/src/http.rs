//! Bounded HTTP GET for the three keyless sources.
//!
//! The transport is `replen-net`, the tree's one outbound HTTP client: it owns the
//! host allowlist, the SSRF check, the redirect loop, the response cap and the
//! redaction of its own refusals. This module owns none of that. What it owns is
//! the one thing a source needs - a URL and an `Accept` header in, a status and
//! a body out - and the mapping from the client's typed refusal to this crate's.
//!
//! # The body comes back from an artifact
//!
//! `replen-net` writes a response body to a file and names it, because a body
//! nobody bounded and a body nobody can find afterwards are the two failures a
//! daemon's HTTP client is written against. A source's body is an *input to a
//! parser*, not an answer to hand a model, so this module reads the artifact
//! back, parses it and removes it. The response cap still bounds the read: a
//! source that streams forever is stopped by the client before this runs.
//!
//! # The client is built on first use
//!
//! [`NetFetcher`] holds the policy, the mode, the workspace and the artifact
//! directory, and builds the [`Client`] the first time a request is made.
//! Construction therefore creates no directory and opens no socket, which is
//! what lets a table reader - the stub generator and its drift test - build a
//! [`Research`](crate::replen_research::Research) without writing into the checkout.
//!
//! The artifact directory is checked against the workspace before the client is
//! built, and on every request. `replen-net`'s `Client::new` starts with
//! `create_dir_all`, which follows a link in a mid-path component, so a link at
//! `<marker>/research` would make `<root>/<marker>/research/http` a directory outside the
//! workspace and a real body would land there. The store refuses that link on
//! its own paths; this is the same rule for the crate's other writer.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::replen_net::{Client, NetError, NetworkMode, Policy, Request};

use crate::replen_research::error::ResearchError;

/// One HTTP response, as far as a source cares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    /// The HTTP status code.
    pub status: u16,
    /// The decoded body.
    pub body: String,
}

impl Answer {
    /// The typed error for a status no source should answer with.
    #[must_use]
    pub fn unavailable(&self, source: &str) -> ResearchError {
        ResearchError::Unavailable {
            source: source.to_owned(),
            detail: format!("answered HTTP {}", self.status),
        }
    }
}

/// One-way transport: fetch a URL, return status and body.
pub trait Fetcher: Send + Sync {
    /// Fetches `url`, sending `accept` as the `Accept` header.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Unavailable`] when the request did not produce a
    /// response, [`ResearchError::Timeout`] when it ran past the client's
    /// deadline, and [`ResearchError::Internal`] when the body artifact cannot
    /// be read back.
    fn get(&self, url: &str, accept: &str) -> Result<Answer, ResearchError>;
}

/// The production transport: `replen-net`'s client over the three source hosts.
pub struct NetFetcher {
    client: OnceLock<Result<Client, String>>,
    policy: Policy,
    mode: NetworkMode,
    workspace: PathBuf,
    artifacts: PathBuf,
    user_agent: String,
}

impl NetFetcher {
    /// Builds the transport; the client itself is built on the first request.
    ///
    /// `artifacts` is the directory `replen-net` writes response bodies to. It is
    /// created on first use, not here, so constructing a fetcher is a pure
    /// value operation. `workspace` is the tree that directory must stay inside:
    /// it is checked before the client is built, because the client's first act
    /// is `create_dir_all` and that follows a link in a mid-path component.
    #[must_use]
    pub fn new(
        policy: Policy,
        mode: NetworkMode,
        workspace: impl Into<PathBuf>,
        artifacts: impl Into<PathBuf>,
    ) -> Self {
        Self {
            client: OnceLock::new(),
            policy,
            mode,
            workspace: workspace.into(),
            artifacts: artifacts.into(),
            user_agent: format!("replen-research/{}", env!("CARGO_PKG_VERSION")),
        }
    }

    /// Uses an already-built client instead of one this transport builds.
    ///
    /// The seam a test uses to script a transport and a resolver, and the same
    /// seam `crate::replen_tools::http::Http::new` is: the caller owns the policy, the
    /// mode and the artifact directory. The workspace check still runs, so a
    /// caller that scripts a client does not also give up the confinement rule.
    #[must_use]
    pub fn with_client(self, client: Client) -> Self {
        let _ = self.client.set(Ok(client));
        self
    }

    /// The client, built once.
    fn client(&self) -> Result<&Client, ResearchError> {
        let entry = self.client.get_or_init(|| {
            Client::new(self.policy.clone(), self.mode.clone(), &self.artifacts)
                .map_err(|error| error.to_string())
        });
        entry
            .as_ref()
            .map_err(|message| ResearchError::Unavailable {
                source: "http".to_owned(),
                detail: format!("the HTTP client cannot be built: {message}"),
            })
    }
}

impl Fetcher for NetFetcher {
    fn get(&self, url: &str, accept: &str) -> Result<Answer, ResearchError> {
        // The artifact directory is the crate's other writer into
        // `<marker>/research`, and it is handed to `replen-net`'s `Client::new`, whose
        // first act is `create_dir_all`. That follows a link in a mid-path
        // component, so a link at `<marker>/research` made
        // `<root>/<marker>/research/http` a directory in another tree and put a real
        // body at `<outside>/http/body-0.bin`. The store refuses that exact
        // link; the same resolution rule is applied here, before the client is
        // built and again on every request, because a link can be planted
        // between two of them.
        crate::replen_research::confine::confine(
            &self.workspace,
            &self.artifacts,
            "the HTTP body artifact directory",
        )?;
        let client = self.client()?;
        let request = Request::get(url)
            .header("Accept", accept)
            .header("User-Agent", &self.user_agent);
        let response = client
            .send(&request)
            .map_err(|error| failure(url, &error))?;
        let body = body(url, &response)?;
        Ok(Answer {
            status: response.status(),
            body,
        })
    }
}

/// The body artifact's contents, removed once read.
///
/// The removal happens on both paths: a body that is not UTF-8 fails to read,
/// and that failure must not be the reason the artifact stays behind - the one
/// answer that could not be parsed would otherwise be the one file left in the
/// run's directory. The unlink is best-effort because the answer is already in
/// hand and the directory belongs to the caller's run, which collects it; a
/// failed unlink costs one file per request, never the read.
fn body(url: &str, response: &crate::replen_net::Response) -> Result<String, ResearchError> {
    let path = response.body().path().to_path_buf();
    let read = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    let body = read.map_err(|error| ResearchError::Unavailable {
        source: url.to_owned(),
        detail: format!("the body is not readable UTF-8 text: {error}"),
    })?;
    Ok(body)
}

/// The client's typed refusal as this crate's.
fn failure(url: &str, error: &NetError) -> ResearchError {
    if let NetError::Timeout { limit_ms, .. } = error {
        return ResearchError::Timeout {
            operation: format!("GET {url}"),
            millis: *limit_ms,
        };
    }
    ResearchError::Unavailable {
        source: url.to_owned(),
        detail: error.to_string(),
    }
}

/// Percent-encodes a query component (RFC 3986 unreserved characters stay).
#[must_use]
pub fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Percent-encodes a path segment, keeping `/` so a DOI's slashes survive.
#[must_use]
pub fn encode_path(value: &str) -> String {
    value
        .split('/')
        .map(encode_component)
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_component_encodes_reserved_characters() {
        assert_eq!(encode_component("order independent"), "order%20independent");
        assert_eq!(encode_component("10.1145/2461912"), "10.1145%2F2461912");
    }

    #[test]
    fn a_path_keeps_its_slashes() {
        assert_eq!(encode_path("10.1145/2461912"), "10.1145/2461912");
    }

    #[test]
    fn a_non_2xx_answer_carries_the_status_it_answered_with() {
        let answer = Answer {
            status: 503,
            body: String::new(),
        };
        let error = answer.unavailable("crossref");
        assert_eq!(error.code(), "research-unavailable");
        assert!(error.to_string().contains("503"), "{error}");
    }
}
